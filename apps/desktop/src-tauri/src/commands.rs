use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use tokio_util::sync::CancellationToken;
use uare_engine::memory_extractor::{extract_ops, should_extract};
use uare_engine::prompt::{build_system_prompt, completes_onboarding};
use uare_engine::tools::ToolSession;
use uare_engine::{
    estimate_history_entry_tokens, estimate_text_tokens, resolve_window_anchor, WindowEntry,
};
use uare_engine::{
    stream_chat, ApprovalDecision, ChatMessage, ChatRequest, EngineEvent, ErrorAction,
    ErrorGraceful, MessageAttachment, ToolBridge, ToolCallRequest, ToolExecution,
    ToolExecutionResult, ToolExecutor,
};
use uare_storage::agents::{
    instantiate_preset, list_agents, read_active_agent, read_agent,
    switch_agent as storage_switch_agent,
};
use uare_storage::attachments::{self, StagedAttachment};
use uare_storage::db::{
    ChatDb, Conversation, FileAuditLog, MemoryRevision, Message, MessageToolCall,
};
use uare_storage::memory::{self, MemoryDoc, MEMORY_SOFT_LIMIT};
use uare_storage::policy::{
    load_policy, reset_agent_policy_defaults as storage_reset_policy_defaults, set_enabled_skills,
    set_policy_scope, PermissionScope,
};
use uare_storage::skills::{self, SkillMeta};
use uare_storage::soul_templates::{self, SoulTemplate};
use uare_storage::workspace::{display_path, ensure_workspace};
use uare_storage::{
    bootstrap_app, load_config, test_and_save_provider as storage_test_and_save,
    update_auto_remember as storage_update_auto_remember, update_config,
    update_last_upload_dir as storage_update_last_upload_dir,
    update_preferences as storage_update_preferences, vault, AgentMeta, AppPaths, Config,
    NotificationsConfig, ProviderConfig, ProviderInput, ReasoningEffort, StorageError,
};

use crate::runtime::{
    await_approval, now_ms, ApprovalRegistry, CompletionNotice, GenerationPhase,
    PendingApprovalView, ReserveError, RuntimeSnapshot, StreamEvent, ToolEvent, UiPresenceState,
    APPROVAL_TIMEOUT,
};
use crate::tray;

const STREAM_EVENT: &str = "uare://stream";
const UNREAD_CLEARED_EVENT: &str = "uare://unread_cleared";
const NOTIFY_SOUND_EVENT: &str = "uare://notify_sound";
const MEMORY_UPDATED_EVENT: &str = "uare://memory_updated";
const DEEP_THINKING_DELAY: Duration = Duration::from_secs(10);

fn msg(err: StorageError) -> String {
    match err {
        StorageError::TomlDe(_) => "配置文件格式有误，请检查后再试。".to_string(),
        StorageError::Io(_) => "读写本地文件时出了点问题，请稍后再试。".to_string(),
        StorageError::Keyring(_) => "保存访问密钥时出了点问题，请稍后再试。".to_string(),
        StorageError::PathDenied(detail) => detail,
        other => other.to_string(),
    }
}

fn graceful(err: StorageError) -> ErrorGraceful {
    ErrorGraceful {
        message: msg(err),
        action: ErrorAction::Retry,
        code: None,
    }
}

fn busy() -> ErrorGraceful {
    ErrorGraceful {
        message: "上一条还在回复中，先点停止或稍等一会儿。".to_string(),
        action: ErrorAction::Retry,
        code: None,
    }
}

fn too_many() -> ErrorGraceful {
    ErrorGraceful {
        message: "同时进行的对话有点多，等一条完成再发吧".to_string(),
        action: ErrorAction::Retry,
        code: None,
    }
}

fn missing_conversation() -> ErrorGraceful {
    ErrorGraceful {
        message: "找不到这个对话，可能已经被删除了。".to_string(),
        action: ErrorAction::Retry,
        code: None,
    }
}

#[derive(Serialize)]
pub struct BootstrapState {
    initialized: bool,
    has_api_key: bool,
    data_dir: String,
    is_portable: bool,
    active_agent_id: String,
    provider: ProviderConfig,
    notifications: NotificationsConfig,
}

#[derive(Serialize)]
pub struct AgentAndPresets {
    active: AgentMeta,
    presets: Vec<AgentMeta>,
}

#[derive(Clone, Serialize)]
pub struct SendAck {
    conversation_id: String,
    generation_id: u64,
    conversation: Option<Conversation>,
    user_message: Option<Message>,
}

#[derive(Clone, Serialize)]
pub struct UnreadClearedPayload {
    pub conversation_id: String,
    pub total_unread: i64,
}

#[derive(Clone, Serialize)]
struct NotifySoundPayload {
    conversation_id: String,
}

#[derive(Clone, Serialize)]
pub struct MemoryUpdatedPayload {
    pub conversation_id: String,
    pub revision: MemoryRevision,
}

#[derive(Serialize)]
pub struct MemoryStateView {
    agent_id: String,
    markdown: String,
    about: Vec<String>,
    preference: Vec<String>,
    recent: Vec<String>,
    used_chars: usize,
    limit: usize,
    percent: usize,
    auto_remember: bool,
}

struct PreparedGeneration {
    conversation_id: String,
    generation_id: u64,
    request: ChatRequest,
    flash_enabled: bool,
    sound_enabled: bool,
    trigger_memory: bool,
    user_message: Option<Message>,
}

pub(crate) fn emit_stream(app: &AppHandle, event: StreamEvent) {
    let _ = app.emit(STREAM_EVENT, event);
}

fn emit_unread_cleared(app: &AppHandle, conversation_id: &str, total_unread: i64) {
    let _ = app.emit(
        UNREAD_CLEARED_EVENT,
        UnreadClearedPayload {
            conversation_id: conversation_id.to_string(),
            total_unread,
        },
    );
}

#[tauri::command]
pub async fn stage_attachment_file(path: String) -> Result<StagedAttachment, String> {
    let paths = AppPaths::resolve();
    tokio::task::spawn_blocking(move || {
        attachments::stage_file(&paths.data_dir, Path::new(&path)).map_err(msg)
    })
    .await
    .map_err(|_| "附件处理意外中断，请重试。".to_string())?
}

#[tauri::command]
pub async fn stage_pasted_image(data_url: String) -> Result<StagedAttachment, String> {
    let paths = AppPaths::resolve();
    tokio::task::spawn_blocking(move || {
        attachments::stage_data_url(&paths.data_dir, &data_url).map_err(msg)
    })
    .await
    .map_err(|_| "图片处理意外中断，请重试。".to_string())?
}

#[derive(Serialize)]
pub struct PickAttachmentsResult {
    staged: Vec<StagedAttachment>,
    errors: Vec<String>,
    cancelled: bool,
}

fn dialog_filter(filter: &str) -> (&'static str, Vec<&'static str>) {
    match filter {
        "image" => ("图片", attachments::IMAGE_EXTENSIONS.to_vec()),
        "pdf" => ("PDF 文档", vec!["pdf"]),
        "text" => ("文本与代码", attachments::TEXT_EXTENSIONS.to_vec()),
        _ => {
            let mut all = Vec::new();
            all.extend_from_slice(attachments::IMAGE_EXTENSIONS);
            all.push("pdf");
            all.extend_from_slice(attachments::TEXT_EXTENSIONS);
            ("支持的文件", all)
        }
    }
}

#[tauri::command]
pub async fn pick_and_stage_attachments(
    app: AppHandle,
    filter: String,
) -> Result<PickAttachmentsResult, String> {
    let paths = AppPaths::resolve();
    let data_dir = paths.data_dir.clone();
    let cfg = load_config(&data_dir).map_err(msg)?;
    let initial_dir = cfg
        .ui
        .last_upload_dir
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir());
    let (label, extensions) = dialog_filter(&filter);
    let mut builder = app.dialog().file().add_filter(label, &extensions);
    if let Some(dir) = initial_dir {
        builder = builder.set_directory(dir);
    }
    if let Some(window) = app.get_webview_window("main") {
        builder = builder.set_parent(&window);
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    builder.pick_files(move |choice| {
        let _ = tx.send(choice);
    });
    let selected = rx
        .await
        .map_err(|_| "文件选择窗口意外关闭了，请再试一次。".to_string())?;
    let Some(files) = selected else {
        return Ok(PickAttachmentsResult {
            staged: Vec::new(),
            errors: Vec::new(),
            cancelled: true,
        });
    };
    let chosen: Vec<PathBuf> = files
        .into_iter()
        .filter_map(|item| item.into_path().ok())
        .collect();
    if chosen.is_empty() {
        return Ok(PickAttachmentsResult {
            staged: Vec::new(),
            errors: Vec::new(),
            cancelled: true,
        });
    }
    if let Some(dir) = chosen[0].parent().and_then(|p| p.to_str()) {
        let _ = storage_update_last_upload_dir(&data_dir, dir);
    }
    let mut staged = Vec::new();
    let mut errors = Vec::new();
    for (idx, path) in chosen.iter().enumerate() {
        if idx >= attachments::MAX_ATTACHMENTS {
            errors.push(format!(
                "一条消息最多带 {} 个附件，后面选中的先没加进来。",
                attachments::MAX_ATTACHMENTS
            ));
            break;
        }
        match attachments::stage_file(&data_dir, path) {
            Ok(item) => staged.push(item),
            Err(err) => {
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("这个文件");
                errors.push(format!("{name}：{}", msg(err)));
            }
        }
    }
    Ok(PickAttachmentsResult {
        staged,
        errors,
        cancelled: false,
    })
}

#[tauri::command]
pub async fn read_attachment_preview(
    state: State<'_, crate::AppState>,
    attachment_id: String,
) -> Result<String, String> {
    let paths = AppPaths::resolve();
    let item = state
        .db
        .get_attachment(&attachment_id)
        .map_err(msg)?
        .ok_or_else(|| "这张图片已经找不到了。".to_string())?;
    tokio::task::spawn_blocking(move || {
        attachments::read_attachment_data_url(&paths.data_dir, &item).map_err(msg)
    })
    .await
    .map_err(|_| "预览读取意外中断，请重试。".to_string())?
}

fn memory_state(data_dir: &Path, agent_id: &str) -> Result<MemoryStateView, String> {
    let doc = memory::load_doc(data_dir, agent_id).map_err(msg)?;
    let markdown = doc.render();
    let used_chars = markdown.chars().count();
    let percent = (used_chars * 100 / MEMORY_SOFT_LIMIT).min(100);
    let cfg = load_config(data_dir).map_err(msg)?;
    Ok(MemoryStateView {
        agent_id: agent_id.to_string(),
        markdown,
        about: doc.about,
        preference: doc.preference,
        recent: doc.recent,
        used_chars,
        limit: MEMORY_SOFT_LIMIT,
        percent,
        auto_remember: cfg.memory.auto_remember,
    })
}

#[tauri::command]
pub fn get_memory(agent_id: String) -> Result<MemoryStateView, String> {
    let paths = AppPaths::resolve();
    memory_state(&paths.data_dir, &agent_id)
}

#[tauri::command]
pub fn save_memory(
    agent_id: String,
    about: Vec<String>,
    preference: Vec<String>,
    recent: Vec<String>,
) -> Result<MemoryStateView, String> {
    let paths = AppPaths::resolve();
    let doc = MemoryDoc {
        about,
        preference,
        recent,
    };
    memory::save_manual(&paths.data_dir, &agent_id, &doc).map_err(msg)?;
    memory_state(&paths.data_dir, &agent_id)
}

#[tauri::command]
pub fn set_auto_remember(enabled: bool) -> Result<bool, String> {
    let paths = AppPaths::resolve();
    storage_update_auto_remember(&paths.data_dir, enabled).map_err(msg)?;
    Ok(enabled)
}

#[tauri::command]
pub fn get_memory_revisions(
    state: State<'_, crate::AppState>,
    conversation_id: String,
) -> Result<Vec<MemoryRevision>, String> {
    state
        .db
        .conversation_revisions(&conversation_id)
        .map_err(msg)
}

#[tauri::command]
pub fn undo_memory_revision(
    app: AppHandle,
    state: State<'_, crate::AppState>,
    revision_id: String,
) -> Result<MemoryRevision, String> {
    let paths = AppPaths::resolve();
    let revision = memory::undo_revision(&paths.data_dir, &state.db, &revision_id).map_err(msg)?;
    let _ = app.emit(
        MEMORY_UPDATED_EVENT,
        MemoryUpdatedPayload {
            conversation_id: revision.conversation_id.clone(),
            revision: revision.clone(),
        },
    );
    Ok(revision)
}

#[tauri::command]
pub fn get_bootstrap_state() -> Result<BootstrapState, String> {
    let (paths, _report, cfg) = bootstrap_app().map_err(msg)?;
    let initialized =
        paths.config_file().is_file() && paths.data_dir.join("agents/default/agent.toml").is_file();
    Ok(BootstrapState {
        initialized,
        has_api_key: vault::has_api_key(),
        data_dir: paths.data_dir.display().to_string(),
        is_portable: paths.is_portable,
        active_agent_id: cfg.active.agent_id.clone(),
        provider: cfg.provider,
        notifications: cfg.notifications,
    })
}

#[tauri::command]
pub async fn test_and_save_provider(input: ProviderInput) -> Result<ProviderConfig, String> {
    let paths = AppPaths::resolve();
    storage_test_and_save(&paths.data_dir, input)
        .await
        .map_err(msg)
}

#[tauri::command]
pub fn update_preferences(
    reasoning_effort: ReasoningEffort,
    notifications: NotificationsConfig,
) -> Result<Config, String> {
    let paths = AppPaths::resolve();
    storage_update_preferences(&paths.data_dir, reasoning_effort, notifications).map_err(msg)
}

#[tauri::command]
pub fn get_active_agent_and_presets() -> Result<AgentAndPresets, String> {
    let paths = AppPaths::resolve();
    let cfg = load_config(&paths.data_dir).map_err(msg)?;
    let active = read_active_agent(&paths.data_dir, &cfg.active.agent_id).map_err(msg)?;
    let presets = list_agents(&paths.data_dir).map_err(msg)?;
    Ok(AgentAndPresets { active, presets })
}

#[tauri::command]
pub fn list_soul_templates() -> Vec<SoulTemplate> {
    soul_templates::list_soul_templates()
}

#[tauri::command]
pub fn read_agent_soul(agent_id: String) -> Result<String, String> {
    let paths = AppPaths::resolve();
    soul_templates::read_soul(&paths.data_dir, &agent_id).map_err(msg)
}

#[tauri::command]
pub fn apply_soul_template(agent_id: String, template_id: String) -> Result<(), String> {
    let paths = AppPaths::resolve();
    soul_templates::apply_soul_template(&paths.data_dir, &agent_id, &template_id).map_err(msg)
}

#[tauri::command]
pub fn switch_agent(agent_id: String) -> Result<AgentMeta, String> {
    let paths = AppPaths::resolve();
    storage_switch_agent(&paths.data_dir, &agent_id).map_err(msg)
}

fn spawn_open_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let spawn = Command::new("explorer").arg(dir).spawn();
    #[cfg(target_os = "macos")]
    let spawn = Command::new("open").arg(dir).spawn();
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let spawn = Command::new("xdg-open").arg(dir).spawn();

    spawn.map(|_| ())
}

#[tauri::command]
pub fn open_data_dir() -> Result<String, String> {
    let paths = AppPaths::resolve();
    paths.ensure_data_dir().map_err(msg)?;
    let dir = paths.data_dir.clone();
    spawn_open_dir(&dir).map_err(|_| "没能打开数据文件夹，请稍后再试。".to_string())?;
    Ok(dir.display().to_string())
}

#[tauri::command]
pub fn open_agent_workspace(agent_id: String) -> Result<String, String> {
    let paths = AppPaths::resolve();
    let dir = ensure_workspace(&paths.data_dir, &agent_id).map_err(msg)?;
    spawn_open_dir(&dir).map_err(|_| "没能打开专属空间，请稍后再试。".to_string())?;
    Ok(dir.display().to_string())
}

#[derive(Serialize)]
pub struct AgentPolicyView {
    scope: PermissionScope,
    workspace_path: String,
    enabled_skills: Vec<String>,
    has_custom_approvals: bool,
}

fn policy_view(data_dir: &Path, agent_id: &str) -> Result<AgentPolicyView, String> {
    let workspace = ensure_workspace(data_dir, agent_id).map_err(msg)?;
    let policy = load_policy(data_dir, agent_id).map_err(msg)?;
    let resolved = std::fs::canonicalize(&workspace).unwrap_or(workspace);
    Ok(AgentPolicyView {
        scope: policy.scope,
        workspace_path: display_path(&resolved),
        enabled_skills: policy.enabled_skills,
        has_custom_approvals: policy.global_policy.has_custom_approvals(),
    })
}

#[tauri::command]
pub fn get_agent_policy(agent_id: String) -> Result<AgentPolicyView, String> {
    let paths = AppPaths::resolve();
    policy_view(&paths.data_dir, &agent_id)
}

#[tauri::command]
pub fn set_agent_scope(
    agent_id: String,
    scope: PermissionScope,
) -> Result<AgentPolicyView, String> {
    let paths = AppPaths::resolve();
    set_policy_scope(&paths.data_dir, &agent_id, scope).map_err(msg)?;
    policy_view(&paths.data_dir, &agent_id)
}

#[tauri::command]
pub fn reset_agent_policy_defaults(agent_id: String) -> Result<AgentPolicyView, String> {
    let paths = AppPaths::resolve();
    storage_reset_policy_defaults(&paths.data_dir, &agent_id).map_err(msg)?;
    policy_view(&paths.data_dir, &agent_id)
}

#[tauri::command]
pub fn list_available_skills() -> Result<Vec<SkillMeta>, String> {
    let paths = AppPaths::resolve();
    Ok(skills::list_skills(&paths.data_dir))
}

#[tauri::command]
pub fn set_agent_skills(
    agent_id: String,
    enabled_skills: Vec<String>,
) -> Result<AgentPolicyView, String> {
    let paths = AppPaths::resolve();
    set_enabled_skills(&paths.data_dir, &agent_id, &enabled_skills).map_err(msg)?;
    policy_view(&paths.data_dir, &agent_id)
}

#[tauri::command]
pub fn open_skills_dir() -> Result<String, String> {
    let paths = AppPaths::resolve();
    let dir = skills::ensure_skills_dir(&paths.data_dir).map_err(msg)?;
    spawn_open_dir(&dir).map_err(|_| "没能打开技能目录，请稍后再试。".to_string())?;
    Ok(dir.display().to_string())
}

#[tauri::command]
pub fn get_pending_approvals(state: State<'_, crate::AppState>) -> Vec<PendingApprovalView> {
    state.approvals.pending()
}

#[tauri::command]
pub fn resolve_tool_approval(
    app: AppHandle,
    state: State<'_, crate::AppState>,
    approval_id: String,
    decision: ApprovalDecision,
) -> Result<bool, String> {
    let resolved = state.approvals.resolve(&approval_id, decision);
    if resolved {
        let total_unread = state.db.total_unread_count().map_err(msg)?;
        tray::refresh_tray(&app, total_unread);
    }
    Ok(resolved)
}

#[tauri::command]
pub fn get_tool_calls(
    state: State<'_, crate::AppState>,
    conversation_id: String,
) -> Result<Vec<MessageToolCall>, String> {
    state.db.tool_calls(&conversation_id).map_err(msg)
}

#[tauri::command]
pub fn list_conversations(state: State<'_, crate::AppState>) -> Result<Vec<Conversation>, String> {
    state.db.list_conversations().map_err(msg)
}

#[tauri::command]
pub fn create_conversation(
    state: State<'_, crate::AppState>,
    agent_id: Option<String>,
) -> Result<Conversation, String> {
    let paths = AppPaths::resolve();
    let cfg = load_config(&paths.data_dir).map_err(msg)?;
    let target = agent_id.unwrap_or_else(|| cfg.active.agent_id.clone());
    instantiate_preset(&paths.data_dir, &target).map_err(msg)?;
    let agent = read_agent(&paths.data_dir, &target).map_err(msg)?;
    let conversation = state
        .db
        .create_conversation(&agent.id, &agent.name, &agent.greeting)
        .map_err(msg)?;
    if cfg.active.agent_id != agent.id {
        let _ = update_config(&paths.data_dir, |next| {
            next.active.agent_id = agent.id.clone();
        });
    }
    Ok(conversation)
}

#[tauri::command]
pub fn get_messages(
    state: State<'_, crate::AppState>,
    conversation_id: String,
) -> Result<Vec<Message>, String> {
    state.db.messages(&conversation_id).map_err(msg)
}

#[tauri::command]
pub fn rename_conversation(
    state: State<'_, crate::AppState>,
    conversation_id: String,
    title: String,
) -> Result<Conversation, String> {
    state
        .db
        .rename_conversation(&conversation_id, &title)
        .map_err(msg)
}

#[tauri::command]
pub fn set_conversation_pinned(
    state: State<'_, crate::AppState>,
    conversation_id: String,
    pinned: bool,
) -> Result<Conversation, String> {
    state.db.set_pinned(&conversation_id, pinned).map_err(msg)
}

#[tauri::command]
pub async fn fork_conversation(
    state: State<'_, crate::AppState>,
    conversation_id: String,
    message_id: i64,
) -> Result<Conversation, String> {
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        db.fork_conversation(&conversation_id, message_id)
            .map_err(msg)
    })
    .await
    .map_err(|_| "分支创建意外中断，请重试。".to_string())?
}

#[tauri::command]
pub fn delete_conversation(
    app: AppHandle,
    state: State<'_, crate::AppState>,
    conversation_id: String,
) -> Result<bool, String> {
    state.registry.mark_deleting(&conversation_id);
    state.approvals.deny_conversation(&conversation_id);
    state
        .window_anchors
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(&conversation_id);
    let removed = state
        .db
        .delete_conversation(&conversation_id)
        .map_err(msg)?;
    let total_unread = state.db.total_unread_count().map_err(msg)?;
    tray::refresh_tray(&app, total_unread);
    emit_unread_cleared(&app, &conversation_id, total_unread);
    Ok(removed)
}

#[tauri::command]
pub fn search_conversations(
    state: State<'_, crate::AppState>,
    query: String,
) -> Result<Vec<String>, String> {
    state.db.search_conversations(&query).map_err(msg)
}

#[tauri::command]
pub fn stop_generation(
    state: State<'_, crate::AppState>,
    conversation_id: String,
) -> Result<(), String> {
    state.registry.stop(&conversation_id);
    Ok(())
}

#[tauri::command]
pub fn set_viewing_conversation(
    app: AppHandle,
    state: State<'_, crate::AppState>,
    conversation_id: Option<String>,
) -> Result<i64, String> {
    let actively_viewing = {
        let mut presence = state.presence.lock().unwrap_or_else(|err| err.into_inner());
        presence.viewing_conversation_id = conversation_id.clone();
        match (
            &conversation_id,
            presence.window_visible,
            presence.window_focused,
        ) {
            (Some(id), true, true) => Some(id.clone()),
            _ => None,
        }
    };
    if let Some(id) = actively_viewing {
        return clear_unread_for(&app, &state.db, &id);
    }
    state.db.total_unread_count().map_err(msg)
}

#[tauri::command]
pub fn get_runtime_snapshots(state: State<'_, crate::AppState>) -> Vec<RuntimeSnapshot> {
    state.registry.snapshots()
}

#[tauri::command]
pub fn hide_to_tray(app: AppHandle) -> Result<(), String> {
    tray::hide_main_window(&app);
    Ok(())
}

#[tauri::command]
pub async fn set_sidebar_collapsed(window: WebviewWindow, collapsed: bool) -> Result<(), String> {
    let target = if collapsed { 420.0 } else { 630.0 };
    let scale = window.scale_factor().unwrap_or(1.0);
    let current_height = window
        .inner_size()
        .map(|size| size.height as f64 / scale)
        .unwrap_or(640.0);
    let height = if current_height.is_finite() {
        current_height.max(520.0)
    } else {
        640.0
    };
    window
        .set_size(tauri::Size::Logical(tauri::LogicalSize::new(
            target, height,
        )))
        .map_err(|_| "调整窗口大小失败，请稍后再试。".to_string())?;
    Ok(())
}

pub(crate) fn clear_unread_for(
    app: &AppHandle,
    db: &ChatDb,
    conversation_id: &str,
) -> Result<i64, String> {
    let total_unread = db.clear_unread(conversation_id).map_err(msg)?;
    tray::refresh_tray(app, total_unread);
    emit_unread_cleared(app, conversation_id, total_unread);
    Ok(total_unread)
}

pub(crate) fn clear_viewing_on_focus(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<crate::AppState>();
    let viewing = {
        let mut presence = state.presence.lock().unwrap_or_else(|err| err.into_inner());
        presence.window_focused = true;
        if presence.window_visible {
            presence.viewing_conversation_id.clone()
        } else {
            None
        }
    };
    if let Some(id) = viewing {
        clear_unread_for(app, &state.db, &id)?;
    }
    Ok(())
}

pub(crate) fn agent_for_conversation(
    data_dir: &std::path::Path,
    conversation: &Conversation,
) -> Result<AgentMeta, ErrorGraceful> {
    read_agent(data_dir, &conversation.agent_id).map_err(graceful)
}

fn running_summary(tool_name: &str, target_path: &str) -> String {
    let action = match tool_name {
        "list_dir" => "正在查看",
        "read_file" => "正在读取",
        "search_text" => "正在查找",
        "write_file" => "正在修改",
        "delete_file" => "正在删除",
        "run_shell" => "正在执行命令",
        "fetch_url" => "正在查看网页",
        "read_skill" => "正在查阅技能",
        _ => "正在处理",
    };
    if target_path.is_empty() {
        format!("{action}…")
    } else {
        format!("{action} {target_path}…")
    }
}

fn recent_edit_warning(log: &FileAuditLog, now: i64) -> String {
    let elapsed = (now - log.created_at).max(0);
    if elapsed < 60_000 {
        format!("提醒：刚刚由「{}」修改过", log.agent_name)
    } else {
        format!(
            "提醒：{} 分钟前由「{}」修改过",
            elapsed / 60_000,
            log.agent_name
        )
    }
}

fn denied_text(tool_name: &str) -> String {
    if tool_name == "delete_file" {
        "用户没有同意这次删除，文件保持原样。请不要再执行删除，可以问问用户接下来怎么办。"
            .to_string()
    } else if tool_name == "run_shell" {
        "用户没有同意这次命令执行，命令没有运行。请不要再尝试执行，可以问问用户接下来怎么办。"
            .to_string()
    } else {
        "用户没有同意这次修改，文件保持原样。请不要再执行修改，可以问问用户想怎么调整。".to_string()
    }
}

struct ToolRuntimeContext {
    app: AppHandle,
    data_dir: PathBuf,
    db: ChatDb,
    approvals: Arc<ApprovalRegistry>,
    presence: Arc<Mutex<UiPresenceState>>,
    conversation_id: String,
    generation_id: u64,
    agent_id: String,
    agent_name: String,
    session: ToolSession,
    cancel: CancellationToken,
    session_write_allowed: Arc<AtomicBool>,
    flash_enabled: bool,
    sound_enabled: bool,
}

impl ToolRuntimeContext {
    fn emit_tool(&self, event: StreamEvent) {
        emit_stream(&self.app, event);
    }

    fn notify_pending_approval(&self) {
        let notice = self
            .presence
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .completion_notice(
                &self.conversation_id,
                self.flash_enabled,
                self.sound_enabled,
            );
        if !notice.increment_unread {
            return;
        }
        let total_unread = self.db.total_unread_count().unwrap_or(0);
        apply_completion_notice(
            &self.app,
            &self.conversation_id,
            total_unread.max(1),
            notice,
        );
    }

    async fn run(&self, call: ToolCallRequest) -> ToolExecutionResult {
        let args: Value = serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
        let plan = self.session.plan(&call.name, &args);
        let running_text = running_summary(&call.name, &plan.target_path);
        let call_id = match self.db.add_tool_call(
            &self.conversation_id,
            &call.name,
            &plan.target_path,
            "running",
            &running_text,
            None,
        ) {
            Ok(record) => record.id,
            Err(_) => String::new(),
        };
        self.emit_tool(StreamEvent::tool_started(
            &self.conversation_id,
            self.generation_id,
            ToolEvent {
                call_id: call_id.clone(),
                approval_id: None,
                tool_name: call.name.clone(),
                target_path: plan.target_path.clone(),
                status: "running".to_string(),
                summary: running_text,
                detail_text: None,
                diff_preview: plan.diff_preview.clone(),
                warning: None,
            },
        ));

        let mut denial: Option<String> = None;
        let mut always_tool: Option<String> = None;
        let mut approval_id: Option<String> = None;
        if plan.blocked.is_none() && plan.needs_approval {
            let allowed_for_session =
                call.name == "write_file" && self.session_write_allowed.load(Ordering::SeqCst);
            if !allowed_for_session {
                let warning = if call.name == "write_file" {
                    plan.canonical_key
                        .as_ref()
                        .and_then(|key| {
                            self.db
                                .find_recent_other_agent_edit(key, &self.agent_id, 86_400)
                                .ok()
                                .flatten()
                        })
                        .map(|log| recent_edit_warning(&log, now_ms()))
                } else {
                    None
                };
                let (view, receiver) = self.approvals.register(
                    &self.conversation_id,
                    self.generation_id,
                    &call.name,
                    &plan.target_path,
                    plan.diff_preview.clone(),
                    warning,
                );
                approval_id = Some(view.approval_id.clone());
                self.emit_tool(StreamEvent::approval_required(
                    &self.conversation_id,
                    self.generation_id,
                    ToolEvent {
                        call_id: call_id.clone(),
                        approval_id: Some(view.approval_id.clone()),
                        tool_name: view.tool_name.clone(),
                        target_path: view.target_path.clone(),
                        status: "pending_approval".to_string(),
                        summary: view.summary.clone(),
                        detail_text: None,
                        diff_preview: view.diff_preview.clone(),
                        warning: view.warning.clone(),
                    },
                ));
                self.notify_pending_approval();
                let decision =
                    await_approval(receiver, self.cancel.clone(), APPROVAL_TIMEOUT).await;
                self.approvals.discard(&view.approval_id);
                match decision {
                    ApprovalDecision::AllowOnce => {}
                    ApprovalDecision::AllowSessionWrite => {
                        self.session_write_allowed.store(true, Ordering::SeqCst);
                    }
                    ApprovalDecision::AllowAlways => {
                        if let Ok(true) = crate::runtime::persist_allow_always(
                            &self.data_dir,
                            &self.agent_id,
                            &call.name,
                        ) {
                            always_tool = Some(call.name.clone());
                        }
                    }
                    ApprovalDecision::Deny => {
                        denial = Some(denied_text(&call.name));
                    }
                }
            }
        }

        let execution = match denial {
            Some(message) => ToolExecution {
                tool_name: call.name.clone(),
                target_path: plan.target_path.clone(),
                status: "denied".to_string(),
                summary: match call.name.as_str() {
                    "delete_file" => "已拒绝删除".to_string(),
                    "run_shell" => "已拒绝执行命令".to_string(),
                    _ => "已拒绝修改".to_string(),
                },
                detail_text: None,
                content: message,
                audit: None,
            },
            None => {
                if let Some(tool) = always_tool.as_deref() {
                    self.session.allow_always(tool);
                }
                self.session.execute(&call.name, args.clone()).await
            }
        };
        if let Some(audit) = &execution.audit {
            let _ = self.db.record_file_audit(
                &self.agent_id,
                &self.agent_name,
                &self.conversation_id,
                &audit.file_path,
                &audit.action,
                &audit.diff_summary,
            );
        }
        if !call_id.is_empty() {
            let _ = self.db.update_tool_call(
                &call_id,
                &execution.status,
                &execution.summary,
                execution.detail_text.as_deref(),
            );
        }
        let target_path = if execution.target_path.is_empty() {
            plan.target_path.clone()
        } else {
            execution.target_path.clone()
        };
        self.emit_tool(StreamEvent::tool_finished(
            &self.conversation_id,
            self.generation_id,
            ToolEvent {
                call_id: call_id.clone(),
                approval_id: approval_id.clone(),
                tool_name: execution.tool_name.clone(),
                target_path,
                status: execution.status.clone(),
                summary: execution.summary.clone(),
                detail_text: execution.detail_text.clone(),
                diff_preview: None,
                warning: None,
            },
        ));
        self.session.execution_result(execution)
    }
}

impl ToolExecutor for ToolRuntimeContext {
    fn is_parallel_safe(&self, name: &str) -> bool {
        if !matches!(
            name,
            "list_dir" | "read_file" | "search_text" | "fetch_url" | "read_skill"
        ) {
            return false;
        }
        !self.session.policy().needs_approval(name)
    }

    fn execute<'a>(
        &'a self,
        call: ToolCallRequest,
    ) -> Pin<Box<dyn Future<Output = ToolExecutionResult> + Send + 'a>> {
        Box::pin(self.run(call))
    }
}

fn prepare_generation(
    app: &AppHandle,
    state: &crate::AppState,
    conversation_id: &str,
    new_user_text: Option<&str>,
    attachment_ids: &[String],
) -> Result<PreparedGeneration, ErrorGraceful> {
    let trimmed_text = new_user_text.map(|text| text.trim()).unwrap_or("");
    if new_user_text.is_some() && trimmed_text.is_empty() && attachment_ids.is_empty() {
        return Err(ErrorGraceful {
            message: "说点什么再发送吧。".to_string(),
            action: ErrorAction::Retry,
            code: None,
        });
    }
    let paths = AppPaths::resolve();
    let data_dir = &paths.data_dir;
    if !attachment_ids.is_empty() {
        attachments::validate_staged(data_dir, attachment_ids).map_err(graceful)?;
    }
    let conversation = state
        .db
        .get_conversation(conversation_id)
        .map_err(graceful)?
        .ok_or_else(missing_conversation)?;
    let agent = agent_for_conversation(data_dir, &conversation)?;
    let cfg = load_config(data_dir).map_err(graceful)?;
    let api_key = match vault::load_api_key() {
        Ok(Some(key)) if !key.trim().is_empty() => key,
        Ok(_) => {
            return Err(ErrorGraceful {
                message: "还没有填访问密钥，请先去设置里连接模型服务".to_string(),
                action: ErrorAction::CheckKey,
                code: None,
            })
        }
        Err(err) => return Err(graceful(err)),
    };
    let prior_user_count = state
        .db
        .count_user_messages(&conversation.agent_id)
        .unwrap_or(0);

    let reservation = match state.registry.try_start(conversation_id) {
        Ok(item) => item,
        Err(ReserveError::SameConversation) => return Err(busy()),
        Err(ReserveError::TooMany) => return Err(too_many()),
    };
    let generation_id = reservation.generation_id;

    let mut inserted_user_id: Option<i64> = None;
    if let Some(text) = new_user_text {
        let inserted = state
            .db
            .add_user_message(conversation_id, text.trim(), &agent.name);
        let message = match inserted {
            Ok((message, _)) => message,
            Err(err) => {
                state.registry.finish(conversation_id, generation_id);
                return Err(graceful(err));
            }
        };
        if !attachment_ids.is_empty() {
            if let Err(err) = attachments::bind_attachments(
                data_dir,
                &state.db,
                conversation_id,
                message.id,
                attachment_ids,
            ) {
                state.registry.finish(conversation_id, generation_id);
                return Err(graceful(err));
            }
        }
        inserted_user_id = Some(message.id);
    }

    let policy = load_policy(data_dir, &agent.id).unwrap_or_default();
    let system_prompt = match build_system_prompt(
        data_dir,
        &agent.id,
        cfg.active.onboarding_completed,
        prior_user_count,
        &cfg.provider.model,
        &policy,
    ) {
        Ok(prompt) => prompt,
        Err(err) => {
            state.registry.finish(conversation_id, generation_id);
            return Err(ErrorGraceful {
                message: err.to_string(),
                action: ErrorAction::Retry,
                code: None,
            });
        }
    };

    if new_user_text.is_some()
        && completes_onboarding(&agent.id, cfg.active.onboarding_completed, prior_user_count)
    {
        let _ = update_config(data_dir, |next| {
            next.active.onboarding_completed = true;
        });
    }

    let history = match state.db.messages(conversation_id) {
        Ok(items) => items,
        Err(err) => {
            state.registry.finish(conversation_id, generation_id);
            return Err(graceful(err));
        }
    };
    let user_message =
        inserted_user_id.and_then(|id| history.iter().find(|item| item.id == id).cloned());
    let anchor = {
        let user_positions: Vec<usize> = history
            .iter()
            .enumerate()
            .filter(|(_, item)| item.role == "user")
            .map(|(idx, _)| idx)
            .collect();
        let active_from = user_positions.len().saturating_sub(3);
        let recent_users: HashSet<usize> = user_positions[active_from..].iter().copied().collect();
        let entries: Vec<WindowEntry> = history
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                let attach_text_cost: usize = item
                    .attachments
                    .iter()
                    .filter(|record| record.kind != "image")
                    .map(|record| {
                        record
                            .extracted_text
                            .as_deref()
                            .map(estimate_text_tokens)
                            .unwrap_or(0)
                    })
                    .sum();
                let image_attachments = item
                    .attachments
                    .iter()
                    .filter(|record| record.kind == "image")
                    .count();
                let images_active = item.role == "user" && recent_users.contains(&idx);
                WindowEntry {
                    id: item.id,
                    cost: estimate_history_entry_tokens(
                        &item.content,
                        attach_text_cost,
                        image_attachments,
                        images_active,
                    ),
                    is_user: item.role == "user",
                }
            })
            .collect();
        let budget = cfg
            .engine
            .max_context_tokens
            .saturating_sub(estimate_text_tokens(&system_prompt) + 8);
        let mut anchors = state
            .window_anchors
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let previous = anchors.get(conversation_id).copied();
        let next = resolve_window_anchor(&entries, previous, budget);
        if let Some(id) = next {
            anchors.insert(conversation_id.to_string(), id);
        }
        next
    };
    let history: Vec<Message> = match anchor {
        Some(from_id) => history
            .into_iter()
            .filter(|item| item.id >= from_id)
            .collect(),
        None => history,
    };
    let mut messages = vec![ChatMessage {
        role: "system".to_string(),
        content: system_prompt,
        attachments: Vec::new(),
    }];
    let user_indices: Vec<usize> = history
        .iter()
        .enumerate()
        .filter(|(_, item)| item.role == "user")
        .map(|(idx, _)| idx)
        .collect();
    let active_from = user_indices.len().saturating_sub(3);
    let active_users: HashSet<usize> = user_indices[active_from..].iter().copied().collect();
    for (idx, item) in history.into_iter().enumerate() {
        if item.role != "user" && item.role != "assistant" {
            continue;
        }
        let mut attachments = Vec::new();
        for record in item.attachments {
            let image_base64 = if record.kind == "image" && active_users.contains(&idx) {
                attachments::read_attachment_base64(data_dir, &record).ok()
            } else {
                None
            };
            attachments.push(MessageAttachment {
                kind: record.kind,
                name: record.original_name,
                mime_type: record.mime_type,
                extracted_text: record.extracted_text,
                image_base64,
            });
        }
        messages.push(ChatMessage {
            role: item.role,
            content: item.content,
            attachments,
        });
    }

    let _ = ensure_workspace(data_dir, &agent.id);
    let tool_session = ToolSession::new(
        data_dir.clone(),
        &agent.id,
        policy,
        state.path_locks.clone(),
    )
    .with_cancel(reservation.cancel_token.clone());
    let toolkit = Arc::new(ToolRuntimeContext {
        app: app.clone(),
        data_dir: data_dir.clone(),
        db: state.db.clone(),
        approvals: state.approvals.clone(),
        presence: state.presence.clone(),
        conversation_id: conversation_id.to_string(),
        generation_id,
        agent_id: agent.id.clone(),
        agent_name: agent.name.clone(),
        session: tool_session,
        cancel: reservation.cancel_token.clone(),
        session_write_allowed: Arc::new(AtomicBool::new(false)),
        flash_enabled: cfg.notifications.flash_enabled,
        sound_enabled: cfg.notifications.sound_enabled,
    });

    let request = ChatRequest {
        base_url: cfg.provider.base_url.clone(),
        model: cfg.provider.model.clone(),
        api_key,
        messages,
        reasoning_effort: cfg.provider.reasoning_effort,
        cancel: reservation.cancel_token,
        tools: Some(ToolBridge(toolkit)),
        engine: cfg.engine.clone(),
    };
    Ok(PreparedGeneration {
        conversation_id: conversation_id.to_string(),
        generation_id,
        request,
        flash_enabled: cfg.notifications.flash_enabled,
        sound_enabled: cfg.notifications.sound_enabled,
        trigger_memory: new_user_text.is_some(),
        user_message,
    })
}

fn spawn_generation(app: &AppHandle, prepared: PreparedGeneration) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        run_generation_task(handle, prepared).await;
    });
}

fn apply_completion_notice(
    app: &AppHandle,
    conversation_id: &str,
    total_unread: i64,
    notice: CompletionNotice,
) {
    tray::refresh_tray(app, total_unread);
    if notice.flash {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
        }
    }
    if notice.sound {
        let _ = app.emit(
            NOTIFY_SOUND_EVENT,
            NotifySoundPayload {
                conversation_id: conversation_id.to_string(),
            },
        );
    }
}

async fn run_generation_task(app: AppHandle, prepared: PreparedGeneration) {
    let (db, registry, presence) = {
        let state = app.state::<crate::AppState>();
        (
            state.db.clone(),
            state.registry.clone(),
            state.presence.clone(),
        )
    };
    let PreparedGeneration {
        conversation_id,
        generation_id,
        request,
        flash_enabled,
        sound_enabled,
        trigger_memory,
        user_message: _,
    } = prepared;

    emit_stream(&app, StreamEvent::started(&conversation_id, generation_id));

    let result = {
        let mut forward = |event: EngineEvent| {
            if registry.is_deleting(&conversation_id, generation_id) {
                return;
            }
            match event {
                EngineEvent::Thinking => {}
                EngineEvent::Typing => {
                    if registry.set_phase(&conversation_id, generation_id, GenerationPhase::Typing)
                    {
                        emit_stream(
                            &app,
                            StreamEvent::phase_changed(
                                &conversation_id,
                                generation_id,
                                GenerationPhase::Typing,
                            ),
                        );
                    }
                }
                EngineEvent::Delta(text) => {
                    if registry.set_phase(&conversation_id, generation_id, GenerationPhase::Typing)
                    {
                        emit_stream(
                            &app,
                            StreamEvent::phase_changed(
                                &conversation_id,
                                generation_id,
                                GenerationPhase::Typing,
                            ),
                        );
                    }
                    registry.append_partial(&conversation_id, generation_id, &text);
                    emit_stream(
                        &app,
                        StreamEvent::delta(&conversation_id, generation_id, &text),
                    );
                }
            }
        };
        let stream = stream_chat(request, &mut forward);
        tokio::pin!(stream);
        let delay = tokio::time::sleep(DEEP_THINKING_DELAY);
        tokio::pin!(delay);
        let mut deep_checked = false;
        loop {
            tokio::select! {
                outcome = &mut stream => break outcome,
                _ = &mut delay, if !deep_checked => {
                    deep_checked = true;
                    if registry.advance_to_deep_thinking(&conversation_id, generation_id) {
                        emit_stream(
                            &app,
                            StreamEvent::phase_changed(
                                &conversation_id,
                                generation_id,
                                GenerationPhase::DeepThinking,
                            ),
                        );
                    }
                }
            }
        }
    };

    let removed = registry.finish(&conversation_id, generation_id);
    app.state::<crate::AppState>()
        .approvals
        .deny_conversation(&conversation_id);
    if removed.map(|entry| entry.deleting).unwrap_or(true) {
        return;
    }

    match result {
        Ok(outcome) if outcome.cancelled => {
            let content = outcome.content;
            let saved = if content.is_empty() {
                Ok(None)
            } else {
                db.add_assistant_message(&conversation_id, &content, false)
                    .map(Some)
                    .map_err(graceful)
            };
            match saved {
                Ok(Some((message, conversation, total_unread))) => {
                    let _ = db.attach_tool_calls_to_message(&conversation_id, message.id);
                    emit_stream(
                        &app,
                        StreamEvent::aborted(
                            &conversation_id,
                            generation_id,
                            Some(message.id),
                            &content,
                            Some(conversation.updated_at),
                            Some(&conversation.last_message_preview),
                            Some(conversation.unread_count),
                            Some(total_unread),
                        ),
                    );
                }
                Ok(None) => {
                    emit_stream(
                        &app,
                        StreamEvent::aborted(
                            &conversation_id,
                            generation_id,
                            None,
                            &content,
                            None,
                            None,
                            None,
                            None,
                        ),
                    );
                }
                Err(err) => {
                    emit_stream(
                        &app,
                        StreamEvent::failed(&conversation_id, generation_id, err, &content),
                    );
                }
            }
        }
        Ok(outcome) => {
            let notice = presence
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .completion_notice(&conversation_id, flash_enabled, sound_enabled);
            let saved = if outcome.content.is_empty() {
                Ok(None)
            } else {
                db.add_assistant_message(
                    &conversation_id,
                    &outcome.content,
                    notice.increment_unread,
                )
                .map(Some)
                .map_err(graceful)
            };
            match saved {
                Ok(saved) => {
                    let (message_id, updated_at, preview, unread_count, total_unread) = match saved
                    {
                        Some((message, conversation, total_unread)) => {
                            let _ = db.attach_tool_calls_to_message(&conversation_id, message.id);
                            (
                                Some(message.id),
                                conversation.updated_at,
                                conversation.last_message_preview,
                                conversation.unread_count,
                                total_unread,
                            )
                        }
                        None => {
                            let total_unread = db.total_unread_count().unwrap_or(0);
                            let conversation = db.get_conversation(&conversation_id).ok().flatten();
                            (
                                None,
                                conversation
                                    .as_ref()
                                    .map(|item| item.updated_at)
                                    .unwrap_or_else(now_ms),
                                conversation
                                    .as_ref()
                                    .map(|item| item.last_message_preview.clone())
                                    .unwrap_or_default(),
                                conversation
                                    .as_ref()
                                    .map(|item| item.unread_count)
                                    .unwrap_or(0),
                                total_unread,
                            )
                        }
                    };
                    emit_stream(
                        &app,
                        StreamEvent::completed(
                            &conversation_id,
                            generation_id,
                            message_id,
                            &outcome.content,
                            updated_at,
                            &preview,
                            unread_count,
                            total_unread,
                        ),
                    );
                    apply_completion_notice(&app, &conversation_id, total_unread, notice);
                    if trigger_memory {
                        if let Some(assistant_id) = message_id {
                            spawn_memory_extraction(
                                app.clone(),
                                conversation_id.clone(),
                                assistant_id,
                            );
                        }
                    }
                }
                Err(err) => {
                    emit_stream(
                        &app,
                        StreamEvent::failed(&conversation_id, generation_id, err, &outcome.content),
                    );
                }
            }
        }
        Err(failure) => {
            if !failure.partial.is_empty() {
                let _ = db.add_assistant_message(&conversation_id, &failure.partial, false);
            }
            emit_stream(
                &app,
                StreamEvent::failed(
                    &conversation_id,
                    generation_id,
                    failure.graceful,
                    &failure.partial,
                ),
            );
        }
    }
}

fn spawn_memory_extraction(app: AppHandle, conversation_id: String, assistant_message_id: i64) {
    tauri::async_runtime::spawn(async move {
        run_memory_extraction(app, conversation_id, assistant_message_id).await;
    });
}

async fn run_memory_extraction(app: AppHandle, conversation_id: String, assistant_message_id: i64) {
    let paths = AppPaths::resolve();
    let data_dir = paths.data_dir.clone();
    let cfg = match load_config(&data_dir) {
        Ok(cfg) => cfg,
        Err(_) => return,
    };
    if !cfg.memory.auto_remember {
        return;
    }
    let db = {
        let state = app.state::<crate::AppState>();
        state.db.clone()
    };
    let history = match db.messages(&conversation_id) {
        Ok(items) => items,
        Err(_) => return,
    };
    let last_user = match history.iter().rev().find(|item| item.role == "user") {
        Some(item) => item,
        None => return,
    };
    let revisions = db
        .conversation_revisions(&conversation_id)
        .unwrap_or_default();
    let last_revision_message = revisions
        .iter()
        .map(|item| item.message_id)
        .max()
        .unwrap_or(0);
    let rounds_since_last = history
        .iter()
        .filter(|item| item.role == "user" && item.id > last_revision_message)
        .count();
    if !should_extract(&last_user.content, rounds_since_last) {
        return;
    }
    let conversation = match db.get_conversation(&conversation_id).ok().flatten() {
        Some(item) => item,
        None => return,
    };
    let doc = match memory::load_doc(&data_dir, &conversation.agent_id) {
        Ok(doc) => doc,
        Err(_) => return,
    };
    let markdown = doc.render();
    let dialogue = history
        .iter()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|item| {
            let speaker = if item.role == "user" {
                "用户"
            } else {
                "助手"
            };
            format!("{speaker}：{}", item.content)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let api_key = match vault::load_api_key() {
        Ok(Some(key)) if !key.trim().is_empty() => key,
        _ => return,
    };
    let Some(ops) = extract_ops(
        &cfg.provider.base_url,
        &cfg.provider.model,
        &api_key,
        &markdown,
        &dialogue,
    )
    .await
    else {
        return;
    };
    let revision = match memory::apply_and_record(
        &data_dir,
        &db,
        &conversation.agent_id,
        &conversation_id,
        assistant_message_id,
        &ops,
    ) {
        Ok(Some(revision)) => revision,
        _ => return,
    };
    let _ = app.emit(
        MEMORY_UPDATED_EVENT,
        MemoryUpdatedPayload {
            conversation_id,
            revision,
        },
    );
}

#[tauri::command]
pub async fn send_message(
    app: AppHandle,
    state: State<'_, crate::AppState>,
    conversation_id: String,
    text: String,
    attachment_ids: Option<Vec<String>>,
) -> Result<SendAck, ErrorGraceful> {
    let ids = attachment_ids.unwrap_or_default();
    let prepared = prepare_generation(&app, &state, &conversation_id, Some(&text), &ids)?;
    let generation_id = prepared.generation_id;
    let user_message = prepared.user_message.clone();
    let conversation = state.db.get_conversation(&conversation_id).ok().flatten();
    spawn_generation(&app, prepared);
    Ok(SendAck {
        conversation_id,
        generation_id,
        conversation,
        user_message,
    })
}

#[tauri::command]
pub async fn retry_reply(
    app: AppHandle,
    state: State<'_, crate::AppState>,
    conversation_id: String,
) -> Result<SendAck, ErrorGraceful> {
    let last = state
        .db
        .last_user_message(&conversation_id)
        .map_err(graceful)?;
    if last.is_none() {
        return Err(ErrorGraceful {
            message: "这个对话还没有可以重试的消息。".to_string(),
            action: ErrorAction::Retry,
            code: None,
        });
    }
    let prepared = prepare_generation(&app, &state, &conversation_id, None, &[])?;
    let generation_id = prepared.generation_id;
    let conversation = state.db.get_conversation(&conversation_id).ok().flatten();
    spawn_generation(&app, prepared);
    Ok(SendAck {
        conversation_id,
        generation_id,
        conversation,
        user_message: None,
    })
}
