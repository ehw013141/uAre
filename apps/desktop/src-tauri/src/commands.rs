use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Command;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use tokio_util::sync::CancellationToken;
use uare_engine::dream::{self, DreamOutcome};
use uare_engine::provider::list_provider_models as engine_list_provider_models;
use uare_engine::runner::{
    self, ApprovalGate, ApprovalRequest, PersistDecision, PreparedTurn, RunnerHooks, RunnerPhase,
    ToolStepEvent,
};
use uare_engine::{
    test_and_save_provider as engine_test_and_save, ApprovalDecision, ErrorAction, ErrorGraceful,
};
use uare_storage::agents::{
    clear_agent_avatar as storage_clear_agent_avatar, instantiate_preset, list_agents,
    read_active_agent, read_agent, set_agent_avatar, switch_agent as storage_switch_agent,
    update_agent_greeting, update_agent_name as storage_update_agent_name, DEFAULT_AGENT_NAME,
};
use uare_storage::attachments::{self, StagedAttachment, StagedBlob};
use uare_storage::config::ProviderProfile;
use uare_storage::db::{
    ChatDb, Conversation, DreamState, MemoryRevision, Message, MessageToolCall, UsageSummary,
};
use uare_storage::memory::{self, MemoryDoc, MEMORY_SOFT_LIMIT};
use uare_storage::notes::{self, NoteItem, NoteKind};
use uare_storage::policy::{
    disable_skill, enable_skill, load_policy,
    reset_agent_policy_defaults as storage_reset_policy_defaults, set_enabled_skills,
    set_policy_scope, PermissionScope,
};
use uare_storage::skills::{self, SkillDetail, SkillMeta};
use uare_storage::soul_templates::{self, SoulTemplate};
use uare_storage::workspace::{display_path, ensure_workspace};
use uare_storage::{
    bootstrap_app, load_config, update_auto_remember as storage_update_auto_remember,
    update_config, update_last_upload_dir as storage_update_last_upload_dir,
    update_preferences as storage_update_preferences, vault, AgentMeta, AppPaths, Config,
    NotificationsConfig, ProviderConfig, ProviderInput, ReasoningEffort, StorageError,
};

use crate::runtime::{
    await_approval, now_ms, ApprovalRegistry, BackgroundAlert, CompletionNotice, GenerationPhase,
    GenerationRegistry, PendingApprovalView, ReserveError, RuntimeSnapshot, StreamEvent, ToolEvent,
    UiPresenceState, APPROVAL_TIMEOUT,
};
use crate::tray;
use crate::updater::{self, UpdateManager, UpdateStatus};

const STREAM_EVENT: &str = "uare://stream";
const UNREAD_CLEARED_EVENT: &str = "uare://unread_cleared";
const NOTIFY_SOUND_EVENT: &str = "uare://notify_sound";
const MEMORY_UPDATED_EVENT: &str = "uare://memory_updated";
/// 前端 `constants/providers.ts` 中登记的已知服务商 ID（用于枚举已存密钥）。
const KNOWN_PROVIDER_PRESETS: &[&str] = &[
    "deepseek",
    "ark",
    "siliconflow",
    "nvidia",
    "openai",
    "custom",
];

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
    setup_completed: bool,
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
pub async fn stage_attachment_file(
    state: State<'_, crate::AppState>,
    path: String,
) -> Result<StagedAttachment, String> {
    let blob =
        tokio::task::spawn_blocking(move || attachments::stage_file(Path::new(&path)).map_err(msg))
            .await
            .map_err(|_| "附件处理意外中断，请重试。".to_string())??;
    let meta = blob.meta.clone();
    state.push_staged(blob);
    Ok(meta)
}

#[tauri::command]
pub async fn stage_pasted_image(
    state: State<'_, crate::AppState>,
    data_url: String,
) -> Result<StagedAttachment, String> {
    let blob =
        tokio::task::spawn_blocking(move || attachments::stage_data_url(&data_url).map_err(msg))
            .await
            .map_err(|_| "图片处理意外中断，请重试。".to_string())??;
    let meta = blob.meta.clone();
    state.push_staged(blob);
    Ok(meta)
}

/// 前端移除暂存项时调用；内存队列里找不到也算成功（幂等）。
#[tauri::command]
pub fn remove_staged_attachment(
    state: State<'_, crate::AppState>,
    attachment_id: String,
) -> Result<(), String> {
    state.drop_staged(&[attachment_id]);
    Ok(())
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
    state: State<'_, crate::AppState>,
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
        match attachments::stage_file(path) {
            Ok(blob) => {
                let meta = blob.meta.clone();
                state.push_staged(blob);
                staged.push(meta);
            }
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

/// 桌面版 Dream 复盘：读取当前伙伴的整理游标。
#[tauri::command]
pub fn get_dream_state(
    state: State<'_, crate::AppState>,
    agent_id: String,
) -> Result<DreamState, String> {
    state.db.get_dream_state(&agent_id).map_err(msg)
}

/// 桌面版 Dream 复盘：手动触发一次整理（不受跨自然日与 6 轮门槛限制）。
#[tauri::command]
pub async fn run_dream_now(
    state: State<'_, crate::AppState>,
    agent_id: String,
) -> Result<DreamOutcome, String> {
    let paths = AppPaths::resolve();
    let cfg = load_config(&paths.data_dir).map_err(msg)?;
    if cfg.provider.base_url.trim().is_empty() || cfg.provider.model.trim().is_empty() {
        return Err("还没配置好模型，先去设置里把模型连上，再回来整理记忆。".to_string());
    }
    let api_key = match vault::load_active_provider_api_key(&cfg.provider.preset) {
        Ok(Some(key)) if !key.trim().is_empty() => key,
        _ => return Err("还没填访问密钥，先去设置里把模型连上，再回来整理记忆。".to_string()),
    };
    let db = state.db.clone();
    dream::run_dream(
        &paths.data_dir,
        &db,
        &agent_id,
        &cfg.provider.base_url,
        &cfg.provider.model,
        &api_key,
    )
    .await
}

/// 启动后延迟 8 秒静默跑一次 Dream 复盘（错开启动与 5 秒更新检查），失败不打扰用户。
pub(crate) fn spawn_auto_dream(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(8)).await;
        let paths = AppPaths::resolve();
        let Ok(cfg) = load_config(&paths.data_dir) else {
            return;
        };
        let agent_id = cfg.active.agent_id.clone();
        let db = match app.try_state::<crate::AppState>() {
            Some(state) => state.db.clone(),
            None => return,
        };
        let (today, _) = runner::local_usage_dates();
        let Ok(dream_state) = db.get_dream_state(&agent_id) else {
            return;
        };
        let Ok(rows) = db.list_messages_for_dream(
            &agent_id,
            dream_state.last_message_id,
            dream::DREAM_COLLECT_LIMIT,
        ) else {
            return;
        };
        let new_user_rounds = rows.iter().filter(|row| row.role == "user").count();
        if !dream::should_auto_dream(
            cfg.memory.auto_remember,
            &dream_state,
            &today,
            new_user_rounds,
        ) {
            return;
        }
        if cfg.provider.base_url.trim().is_empty() || cfg.provider.model.trim().is_empty() {
            return;
        }
        let api_key = match vault::load_active_provider_api_key(&cfg.provider.preset) {
            Ok(Some(key)) if !key.trim().is_empty() => key,
            _ => return,
        };
        let _ = dream::run_dream(
            &paths.data_dir,
            &db,
            &agent_id,
            &cfg.provider.base_url,
            &cfg.provider.model,
            &api_key,
        )
        .await;
    });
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
    // 按 revision.target 分流：热记忆撤回到 MEMORY.md，冷本子撤回到对应 notes/*.md。
    let revision =
        notes::undo_revision_any(&paths.data_dir, &state.db, &revision_id).map_err(msg)?;
    let _ = app.emit(
        MEMORY_UPDATED_EVENT,
        MemoryUpdatedPayload {
            conversation_id: revision.conversation_id.clone(),
            revision: revision.clone(),
        },
    );
    Ok(revision)
}

/// 冷本子条目（三页笔记本）的 IPC 视图，与前端 `AgentNoteItem` 对齐。
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct AgentNoteView {
    #[serde(default)]
    pub date: String,
    pub text: String,
}

impl From<NoteItem> for AgentNoteView {
    fn from(item: NoteItem) -> Self {
        Self {
            date: item.date,
            text: item.text,
        }
    }
}

fn parse_note_kind(kind: &str) -> Result<NoteKind, String> {
    NoteKind::parse(kind.trim()).ok_or_else(|| "笔记本子编号不合法，已经拦下来了。".to_string())
}

#[tauri::command]
pub fn get_agent_notes(agent_id: String, kind: String) -> Result<Vec<AgentNoteView>, String> {
    let paths = AppPaths::resolve();
    let kind = parse_note_kind(&kind)?;
    let items = notes::read_notes(&paths.data_dir, &agent_id, kind).map_err(msg)?;
    Ok(items.into_iter().map(AgentNoteView::from).collect())
}

#[tauri::command]
pub fn save_agent_notes(
    agent_id: String,
    kind: String,
    items: Vec<AgentNoteView>,
) -> Result<Vec<AgentNoteView>, String> {
    let paths = AppPaths::resolve();
    let kind = parse_note_kind(&kind)?;
    let (today, _) = runner::local_usage_dates();
    let raw: Vec<NoteItem> = items
        .into_iter()
        .map(|view| NoteItem {
            date: view.date,
            text: view.text,
        })
        .collect();
    let saved =
        notes::save_notes_manual(&paths.data_dir, &agent_id, kind, &raw, &today).map_err(msg)?;
    Ok(saved.into_iter().map(AgentNoteView::from).collect())
}

/// 老用户兼容：已有引导完成标记或历史对话时，自动视为已完成初始化并回写配置。
fn resolve_setup_completed(
    data_dir: &Path,
    db: &ChatDb,
    setup_completed: bool,
    onboarding_completed: bool,
) -> bool {
    if setup_completed {
        return true;
    }
    let has_history = onboarding_completed
        || db
            .list_conversations()
            .map(|items| !items.is_empty())
            .unwrap_or(false);
    if !has_history {
        return false;
    }
    let _ = update_config(data_dir, |cfg| {
        cfg.active.setup_completed = true;
    });
    true
}

#[tauri::command]
pub fn get_usage_summary(state: State<'_, crate::AppState>) -> Result<UsageSummary, String> {
    let (today, seven_days_ago) = runner::local_usage_dates();
    state
        .db
        .get_usage_summary(&today, &seven_days_ago)
        .map_err(msg)
}

#[tauri::command]
pub fn clear_usage_summary(state: State<'_, crate::AppState>) -> Result<UsageSummary, String> {
    state.db.clear_usage().map_err(msg)?;
    let (today, seven_days_ago) = runner::local_usage_dates();
    state
        .db
        .get_usage_summary(&today, &seven_days_ago)
        .map_err(msg)
}

#[tauri::command]
pub fn get_bootstrap_state(state: State<'_, crate::AppState>) -> Result<BootstrapState, String> {
    let (paths, _report, cfg) = bootstrap_app().map_err(msg)?;
    let initialized =
        paths.config_file().is_file() && paths.data_dir.join("agents/default/agent.toml").is_file();
    let setup_completed = resolve_setup_completed(
        &paths.data_dir,
        &state.db,
        cfg.active.setup_completed,
        cfg.active.onboarding_completed,
    );
    Ok(BootstrapState {
        initialized,
        has_api_key: vault::has_active_provider_api_key(&cfg.provider.preset),
        data_dir: paths.data_dir.display().to_string(),
        is_portable: paths.is_portable,
        active_agent_id: cfg.active.agent_id.clone(),
        provider: cfg.provider,
        notifications: cfg.notifications,
        setup_completed,
    })
}

/// 收尾首次引导：写入伙伴名字（留空则启用默认「小芽」）、套用人设模板并标记初始化完成。
#[tauri::command]
pub fn complete_initial_setup(
    agent_name: Option<String>,
    template_id: Option<String>,
) -> Result<AgentMeta, String> {
    let (paths, _report, _cfg) = bootstrap_app().map_err(msg)?;
    let data_dir = &paths.data_dir;
    instantiate_preset(data_dir, "default").map_err(msg)?;
    let chosen = agent_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(DEFAULT_AGENT_NAME);
    let renamed = storage_update_agent_name(data_dir, "default", chosen).map_err(msg)?;
    let greeting = format!(
        "嗨，我是{}！今天也来陪你一起把想做的事理清楚～",
        renamed.name
    );
    update_agent_greeting(data_dir, "default", &greeting).map_err(msg)?;
    if let Some(template) = template_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        soul_templates::apply_soul_template(data_dir, "default", template).map_err(msg)?;
    }
    update_config(data_dir, |cfg| {
        cfg.active.agent_id = "default".to_string();
        cfg.active.setup_completed = true;
    })
    .map_err(msg)?;
    read_agent(data_dir, "default").map_err(msg)
}

/// 收起系统图片选择框，裁切缩放后写入伙伴头像；用户取消时返回 `None`。
#[tauri::command]
pub async fn pick_and_set_agent_avatar(
    app: AppHandle,
    agent_id: String,
) -> Result<Option<AgentMeta>, String> {
    let mut builder = app
        .dialog()
        .file()
        .add_filter("图片", &["png", "jpg", "jpeg", "webp"]);
    if let Some(window) = app.get_webview_window("main") {
        builder = builder.set_parent(&window);
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    builder.pick_file(move |choice| {
        let _ = tx.send(choice);
    });
    let selected = rx
        .await
        .map_err(|_| "图片选择窗口意外关闭了，请再试一次。".to_string())?;
    let Some(file) = selected else {
        return Ok(None);
    };
    let path = file
        .into_path()
        .map_err(|_| "选中的图片读不出来，换一张试试。".to_string())?;
    let paths = AppPaths::resolve();
    let data_dir = paths.data_dir.clone();
    let meta = tokio::task::spawn_blocking(move || {
        set_agent_avatar(&data_dir, &agent_id, &path).map_err(msg)
    })
    .await
    .map_err(|_| "头像处理意外中断了，请重试。".to_string())??;
    Ok(Some(meta))
}

#[tauri::command]
pub fn clear_agent_avatar(agent_id: String) -> Result<AgentMeta, String> {
    let paths = AppPaths::resolve();
    storage_clear_agent_avatar(&paths.data_dir, &agent_id).map_err(msg)
}

#[tauri::command]
pub fn update_agent_name(agent_id: String, name: String) -> Result<AgentMeta, String> {
    let paths = AppPaths::resolve();
    storage_update_agent_name(&paths.data_dir, &agent_id, &name).map_err(msg)
}

/// 清除本机保存的访问密钥，方便用户解绑密钥或本地复测首次引导。
#[tauri::command]
pub fn clear_api_key() -> Result<(), String> {
    vault::delete_api_key().map_err(msg)
}

#[derive(Serialize)]
pub struct ProviderProfilesView {
    saved_presets: Vec<String>,
    profiles: BTreeMap<String, ProviderProfile>,
}

#[derive(Serialize)]
pub struct ClearKeyResult {
    cleared_preset: String,
    saved_presets: Vec<String>,
    all_cleared: bool,
}

fn saved_presets_for(cfg: &Config) -> Vec<String> {
    vault::list_saved_presets(KNOWN_PROVIDER_PRESETS, &cfg.provider.preset)
}

/// 返回已存密钥的服务商列表与各服务商上次保存的地址/模型（旧配置无 profiles 时补当前活跃项）。
#[tauri::command]
pub fn get_provider_profiles() -> Result<ProviderProfilesView, String> {
    let paths = AppPaths::resolve();
    let cfg = load_config(&paths.data_dir).map_err(msg)?;
    let mut profiles = cfg.provider_profiles.clone();
    let active = vault::normalize_preset(&cfg.provider.preset);
    profiles.entry(active).or_insert_with(|| ProviderProfile {
        base_url: cfg.provider.base_url.clone(),
        model: cfg.provider.model.clone(),
    });
    let saved_presets = saved_presets_for(&cfg);
    Ok(ProviderProfilesView {
        saved_presets,
        profiles,
    })
}

/// 读取本地已存密钥动态拉取模型列表；无密钥或请求失败都返回空列表，由前端静默退回静态清单。
#[tauri::command]
pub async fn list_provider_models(preset: String, base_url: String) -> Result<Vec<String>, String> {
    let api_key = match vault::load_provider_api_key(&preset) {
        Ok(Some(key)) if !key.trim().is_empty() => key,
        _ => return Ok(Vec::new()),
    };
    match engine_list_provider_models(&base_url, &api_key).await {
        Ok(models) => Ok(models),
        Err(_) => Ok(Vec::new()),
    }
}

/// 仅删除指定服务商的本地密钥；只有当所有已知服务商都不再有密钥时 all_cleared 才为 true。
#[tauri::command]
pub fn clear_provider_api_key(preset: String) -> Result<ClearKeyResult, String> {
    let paths = AppPaths::resolve();
    let cfg = load_config(&paths.data_dir).map_err(msg)?;
    vault::delete_provider_api_key(&preset).map_err(msg)?;
    let saved_presets = saved_presets_for(&cfg);
    Ok(ClearKeyResult {
        cleared_preset: vault::normalize_preset(&preset),
        all_cleared: saved_presets.is_empty(),
        saved_presets,
    })
}

#[tauri::command]
pub async fn test_and_save_provider(input: ProviderInput) -> Result<ProviderConfig, String> {
    let paths = AppPaths::resolve();
    engine_test_and_save(&paths.data_dir, input)
        .await
        .map_err(msg)
}

#[tauri::command]
pub fn update_preferences(
    app: AppHandle,
    state: State<'_, crate::AppState>,
    reasoning_effort: ReasoningEffort,
    notifications: NotificationsConfig,
) -> Result<Config, String> {
    let paths = AppPaths::resolve();
    let saved = storage_update_preferences(&paths.data_dir, reasoning_effort, notifications)
        .map_err(msg)?;
    if !saved.notifications.flash_enabled {
        let total_unread = state.db.total_unread_count().unwrap_or(0);
        tray::stop_tray_flash(&app, total_unread);
    }
    Ok(saved)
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
pub fn save_agent_soul(agent_id: String, content: String) -> Result<String, String> {
    let paths = AppPaths::resolve();
    soul_templates::save_soul(&paths.data_dir, &agent_id, &content).map_err(msg)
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
pub fn get_skill_detail(name: String) -> Result<SkillDetail, String> {
    let paths = AppPaths::resolve();
    skills::read_skill_detail(&paths.data_dir, &name).map_err(msg)
}

#[tauri::command]
pub fn save_skill_manual(
    agent_id: String,
    name: String,
    description: String,
    content: String,
) -> Result<SkillMeta, String> {
    let paths = AppPaths::resolve();
    let meta = skills::save_skill(&paths.data_dir, &name, &description, &content).map_err(msg)?;
    enable_skill(&paths.data_dir, &agent_id, &meta.name).map_err(msg)?;
    Ok(meta)
}

#[tauri::command]
pub fn delete_skill_manual(agent_id: String, name: String) -> Result<(), String> {
    let paths = AppPaths::resolve();
    skills::delete_skill(&paths.data_dir, &name).map_err(msg)?;
    disable_skill(&paths.data_dir, &agent_id, &name).map_err(msg)?;
    Ok(())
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
pub fn get_update_status(manager: State<'_, UpdateManager>) -> UpdateStatus {
    manager.status()
}

#[tauri::command]
pub async fn check_for_update(app: AppHandle) -> UpdateStatus {
    updater::check_for_update(&app, false).await
}

#[tauri::command]
pub async fn install_ready_update(
    app: AppHandle,
    state: State<'_, crate::AppState>,
) -> Result<(), String> {
    updater::install_ready_update(&app, &state).await
}

#[tauri::command]
pub fn open_release_page(url: String) -> Result<(), String> {
    updater::open_release_page(&url)
}

const INVALID_EXTERNAL_URL: &str = "出于安全原因，仅支持打开 http 或 https 网页链接。";

/// 校验外部网页链接：只放行 http/https，拒绝空白、控制字符与双引号（防止 Windows 参数拆分）。
pub(crate) fn validate_external_url(raw: &str) -> Result<String, String> {
    let url = raw.trim();
    if url.is_empty() || url.len() > 4096 {
        return Err(INVALID_EXTERNAL_URL.to_string());
    }
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '"')
    {
        return Err(INVALID_EXTERNAL_URL.to_string());
    }
    let bytes = url.as_bytes();
    let rest = if bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        &url[7..]
    } else if bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        &url[8..]
    } else {
        return Err(INVALID_EXTERNAL_URL.to_string());
    };
    match rest.chars().next() {
        None | Some('/') | Some('?') | Some('#') | Some(':') => {
            return Err(INVALID_EXTERNAL_URL.to_string());
        }
        Some(_) => {}
    }
    Ok(url.to_string())
}

#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    let valid = validate_external_url(&url)?;
    updater::open_in_browser(&valid).map_err(|_| "没能打开默认浏览器，请稍后再试。".to_string())
}

#[tauri::command]
pub async fn set_sidebar_collapsed(window: WebviewWindow, collapsed: bool) -> Result<(), String> {
    const SIDEBAR_WIDTH: f64 = 210.0;
    let scale = window.scale_factor().unwrap_or(1.0);
    let current = window.inner_size().ok().and_then(|size| {
        let width = size.width as f64 / scale;
        let height = size.height as f64 / scale;
        (width.is_finite() && height.is_finite()).then_some((width, height))
    });
    let target_width = match (collapsed, current) {
        (true, Some((width, _))) => (width - SIDEBAR_WIDTH).max(380.0),
        (true, None) => 540.0,
        (false, Some((width, _))) => (width + SIDEBAR_WIDTH).max(590.0),
        (false, None) => 750.0,
    };
    let height = match current {
        Some((_, height)) => height.max(520.0),
        None => 760.0,
    };
    window
        .set_size(tauri::Size::Logical(tauri::LogicalSize::new(
            target_width,
            height,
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

fn tool_event_from_step(step: ToolStepEvent) -> ToolEvent {
    ToolEvent {
        call_id: step.call_id,
        approval_id: step.approval_id,
        tool_name: step.tool_name,
        target_path: step.target_path,
        status: step.status,
        summary: step.summary,
        detail_text: step.detail_text,
        diff_preview: step.diff_preview,
        warning: step.warning,
    }
}

/// 薄审批适配层：把引擎的审批请求映射到桌面审批卡与事件流。
struct DesktopApprovalGate {
    app: AppHandle,
    approvals: Arc<ApprovalRegistry>,
    presence: Arc<Mutex<UiPresenceState>>,
    db: ChatDb,
    conversation_id: String,
    generation_id: u64,
    cancel: CancellationToken,
    flash_enabled: bool,
    sound_enabled: bool,
}

impl DesktopApprovalGate {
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
        emit_completion_notice(
            &self.app,
            &self.conversation_id,
            total_unread.max(1),
            notice,
        );
    }
}

impl ApprovalGate for DesktopApprovalGate {
    fn request_approval<'a>(
        &'a self,
        request: ApprovalRequest,
    ) -> Pin<Box<dyn Future<Output = (Option<String>, ApprovalDecision)> + Send + 'a>> {
        Box::pin(async move {
            let (view, receiver) = self.approvals.register(
                &self.conversation_id,
                self.generation_id,
                &request.tool_name,
                &request.target_path,
                request.diff_preview.clone(),
                request.warning.clone(),
            );
            let approval_id = view.approval_id.clone();
            emit_stream(
                &self.app,
                StreamEvent::approval_required(
                    &self.conversation_id,
                    self.generation_id,
                    ToolEvent {
                        call_id: request.call_id,
                        approval_id: Some(approval_id.clone()),
                        tool_name: view.tool_name,
                        target_path: view.target_path,
                        status: "pending_approval".to_string(),
                        summary: view.summary,
                        detail_text: None,
                        diff_preview: view.diff_preview,
                        warning: view.warning,
                    },
                ),
            );
            self.notify_pending_approval();
            let decision = await_approval(receiver, self.cancel.clone(), APPROVAL_TIMEOUT).await;
            self.approvals.discard(&approval_id);
            (Some(approval_id), decision)
        })
    }
}

/// 薄流式适配层：把引擎的流式回调映射到事件流、阶段状态与落库决策。
struct DesktopRunnerHooks {
    app: AppHandle,
    registry: Arc<GenerationRegistry>,
    presence: Arc<Mutex<UiPresenceState>>,
    conversation_id: String,
    generation_id: u64,
    flash_enabled: bool,
    sound_enabled: bool,
    notice: Mutex<Option<CompletionNotice>>,
}

impl DesktopRunnerHooks {
    fn take_notice(&self) -> CompletionNotice {
        self.notice
            .lock()
            .unwrap()
            .take()
            .unwrap_or(CompletionNotice {
                increment_unread: false,
                flash: false,
                sound: false,
            })
    }

    fn set_typing(&self) -> bool {
        if !self.registry.set_phase(
            &self.conversation_id,
            self.generation_id,
            GenerationPhase::Typing,
        ) {
            return false;
        }
        emit_stream(
            &self.app,
            StreamEvent::phase_changed(
                &self.conversation_id,
                self.generation_id,
                GenerationPhase::Typing,
            ),
        );
        true
    }
}

impl RunnerHooks for DesktopRunnerHooks {
    fn is_deleting(&self) -> bool {
        self.registry
            .is_deleting(&self.conversation_id, self.generation_id)
    }

    fn on_phase(&self, phase: RunnerPhase) {
        match phase {
            RunnerPhase::Thinking => {}
            RunnerPhase::Typing => {
                self.set_typing();
            }
            RunnerPhase::DeepThinking => {
                if self
                    .registry
                    .advance_to_deep_thinking(&self.conversation_id, self.generation_id)
                {
                    emit_stream(
                        &self.app,
                        StreamEvent::phase_changed(
                            &self.conversation_id,
                            self.generation_id,
                            GenerationPhase::DeepThinking,
                        ),
                    );
                }
            }
        }
    }

    fn on_delta(&self, text: &str) {
        if self.registry.set_phase(
            &self.conversation_id,
            self.generation_id,
            GenerationPhase::Typing,
        ) {
            emit_stream(
                &self.app,
                StreamEvent::phase_changed(
                    &self.conversation_id,
                    self.generation_id,
                    GenerationPhase::Typing,
                ),
            );
        }
        self.registry
            .append_partial(&self.conversation_id, self.generation_id, text);
        emit_stream(
            &self.app,
            StreamEvent::delta(&self.conversation_id, self.generation_id, text),
        );
    }

    fn on_tool_started(&self, event: ToolStepEvent) {
        emit_stream(
            &self.app,
            StreamEvent::tool_started(
                &self.conversation_id,
                self.generation_id,
                tool_event_from_step(event),
            ),
        );
    }

    fn on_tool_finished(&self, event: ToolStepEvent) {
        emit_stream(
            &self.app,
            StreamEvent::tool_finished(
                &self.conversation_id,
                self.generation_id,
                tool_event_from_step(event),
            ),
        );
    }

    fn before_persist(&self) -> PersistDecision {
        let removed = self
            .registry
            .finish(&self.conversation_id, self.generation_id);
        if removed.map(|entry| entry.deleting).unwrap_or(true) {
            return PersistDecision::Discard;
        }
        let notice = self
            .presence
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .completion_notice(
                &self.conversation_id,
                self.flash_enabled,
                self.sound_enabled,
            );
        *self.notice.lock().unwrap() = Some(notice);
        PersistDecision::Persist {
            increment_unread: notice.increment_unread,
        }
    }

    fn on_memory_updated(&self, revision: &MemoryRevision) {
        let _ = self.app.emit(
            MEMORY_UPDATED_EVENT,
            MemoryUpdatedPayload {
                conversation_id: self.conversation_id.clone(),
                revision: revision.clone(),
            },
        );
    }
}

/// RAII 预约托管：未显式 `disarm` 时在 `Drop` 中释放生成位，避免错误路径漏清理。
struct ReservationGuard {
    registry: Arc<GenerationRegistry>,
    conversation_id: String,
    generation_id: u64,
    armed: bool,
}

impl ReservationGuard {
    fn new(registry: Arc<GenerationRegistry>, conversation_id: &str, generation_id: u64) -> Self {
        Self {
            registry,
            conversation_id: conversation_id.to_string(),
            generation_id,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ReservationGuard {
    fn drop(&mut self) {
        if self.armed {
            self.registry
                .finish(&self.conversation_id, self.generation_id);
        }
    }
}

struct PreparedGeneration {
    conversation_id: String,
    generation_id: u64,
    turn: Option<PreparedTurn>,
    reservation: Option<ReservationGuard>,
    flash_enabled: bool,
    sound_enabled: bool,
    trigger_memory: bool,
    user_message: Option<Message>,
}

fn prepare_generation(
    app: &AppHandle,
    state: &crate::AppState,
    conversation_id: &str,
    new_user_text: Option<&str>,
    attachment_blobs: &[StagedBlob],
) -> Result<PreparedGeneration, ErrorGraceful> {
    let trimmed_text = new_user_text.map(|text| text.trim()).unwrap_or("");
    if new_user_text.is_some() && trimmed_text.is_empty() && attachment_blobs.is_empty() {
        return Err(ErrorGraceful {
            message: "说点什么再发送吧。".to_string(),
            action: ErrorAction::Retry,
            code: None,
        });
    }
    if attachment_blobs.len() > attachments::MAX_ATTACHMENTS {
        return Err(graceful(attachments::max_attachments_error()));
    }
    let paths = AppPaths::resolve();
    let data_dir = &paths.data_dir;
    let conversation = state
        .db
        .get_conversation(conversation_id)
        .map_err(graceful)?
        .ok_or_else(missing_conversation)?;
    agent_for_conversation(data_dir, &conversation)?;
    let cfg = load_config(data_dir).map_err(graceful)?;
    let api_key = match vault::load_active_provider_api_key(&cfg.provider.preset) {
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

    let reservation = match state.registry.try_start(conversation_id) {
        Ok(item) => item,
        Err(ReserveError::SameConversation) => return Err(busy()),
        Err(ReserveError::TooMany) => return Err(too_many()),
    };
    let generation_id = reservation.generation_id;
    let guard = ReservationGuard::new(state.registry.clone(), conversation_id, generation_id);

    let flash_enabled = cfg.notifications.flash_enabled;
    let sound_enabled = cfg.notifications.sound_enabled;
    let hooks = Arc::new(DesktopRunnerHooks {
        app: app.clone(),
        registry: state.registry.clone(),
        presence: state.presence.clone(),
        conversation_id: conversation_id.to_string(),
        generation_id,
        flash_enabled,
        sound_enabled,
        notice: Mutex::new(None),
    });
    let gate = Arc::new(DesktopApprovalGate {
        app: app.clone(),
        approvals: state.approvals.clone(),
        presence: state.presence.clone(),
        db: state.db.clone(),
        conversation_id: conversation_id.to_string(),
        generation_id,
        cancel: reservation.cancel_token.clone(),
        flash_enabled,
        sound_enabled,
    });
    let prepared = runner::prepare_turn(runner::TurnInput {
        data_dir,
        db: &state.db,
        conversation_id,
        new_user_text,
        attachment_blobs,
        api_key,
        cancel: reservation.cancel_token.clone(),
        path_locks: state.path_locks.clone(),
        window_anchors: &state.window_anchors,
        hooks,
        approval_gate: gate,
    })?;
    let user_message = prepared.user_message.clone();
    let trigger_memory = prepared.trigger_memory;
    Ok(PreparedGeneration {
        conversation_id: conversation_id.to_string(),
        generation_id,
        turn: Some(prepared),
        reservation: Some(guard),
        flash_enabled,
        sound_enabled,
        trigger_memory,
        user_message,
    })
}

fn spawn_generation(app: &AppHandle, prepared: PreparedGeneration) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        run_generation_task(handle, prepared).await;
    });
}

fn emit_completion_notice(
    app: &AppHandle,
    conversation_id: &str,
    total_unread: i64,
    notice: CompletionNotice,
) {
    tray::refresh_tray(app, total_unread);
    let presence = app
        .try_state::<crate::AppState>()
        .map(|state| {
            state
                .presence
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .clone()
        })
        .unwrap_or_default();
    match presence.background_alert(notice.flash) {
        BackgroundAlert::None => {}
        BackgroundAlert::Taskbar => {
            if let Some(window) = app.get_webview_window("main") {
                let _ =
                    window.request_user_attention(Some(tauri::UserAttentionType::Informational));
            }
        }
        BackgroundAlert::Tray => tray::start_tray_flash(app),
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
    let (db, registry, presence, approvals) = {
        let state = app.state::<crate::AppState>();
        (
            state.db.clone(),
            state.registry.clone(),
            state.presence.clone(),
            state.approvals.clone(),
        )
    };
    let PreparedGeneration {
        conversation_id,
        generation_id,
        turn,
        mut reservation,
        flash_enabled,
        sound_enabled,
        trigger_memory,
        user_message: _,
    } = prepared;
    let Some(turn) = turn else {
        return;
    };

    emit_stream(&app, StreamEvent::started(&conversation_id, generation_id));

    let hooks = DesktopRunnerHooks {
        app: app.clone(),
        registry: registry.clone(),
        presence,
        conversation_id: conversation_id.clone(),
        generation_id,
        flash_enabled,
        sound_enabled,
        notice: Mutex::new(None),
    };
    let outcome = runner::run_turn(&db, turn, &hooks).await;
    if let Some(guard) = reservation.as_mut() {
        guard.disarm();
    }
    approvals.deny_conversation(&conversation_id);

    match outcome.status {
        runner::TurnStatus::Discarded => {}
        runner::TurnStatus::Aborted => {
            if let Some(err) = outcome.error {
                emit_stream(
                    &app,
                    StreamEvent::failed(&conversation_id, generation_id, err, &outcome.content),
                );
            } else {
                emit_stream(
                    &app,
                    StreamEvent::aborted(
                        &conversation_id,
                        generation_id,
                        outcome.message_id,
                        &outcome.content,
                        outcome.updated_at,
                        outcome.last_message_preview.as_deref(),
                        outcome.unread_count,
                        outcome.total_unread,
                    ),
                );
            }
        }
        runner::TurnStatus::Completed => match outcome.error {
            Some(err) => {
                emit_stream(
                    &app,
                    StreamEvent::failed(&conversation_id, generation_id, err, &outcome.content),
                );
            }
            None => {
                let notice = hooks.take_notice();
                let updated_at = outcome.updated_at.unwrap_or_else(now_ms);
                let preview = outcome.last_message_preview.unwrap_or_default();
                let unread_count = outcome.unread_count.unwrap_or(0);
                let total_unread = outcome.total_unread.unwrap_or(0);
                emit_stream(
                    &app,
                    StreamEvent::completed(
                        &conversation_id,
                        generation_id,
                        outcome.message_id,
                        &outcome.content,
                        updated_at,
                        &preview,
                        unread_count,
                        total_unread,
                    ),
                );
                emit_completion_notice(&app, &conversation_id, total_unread, notice);
                if trigger_memory {
                    if let Some(assistant_id) = outcome.message_id {
                        if !outcome.wrote_hot_memory {
                            spawn_memory_extraction(
                                app.clone(),
                                conversation_id.clone(),
                                assistant_id,
                            );
                        }
                    }
                }
            }
        },
        runner::TurnStatus::Failed => {
            let err = outcome.error.unwrap_or(ErrorGraceful {
                message: "生成失败，请再试一次。".to_string(),
                action: ErrorAction::Retry,
                code: None,
            });
            emit_stream(
                &app,
                StreamEvent::failed(&conversation_id, generation_id, err, &outcome.content),
            );
        }
    }
}

fn spawn_memory_extraction(app: AppHandle, conversation_id: String, assistant_message_id: i64) {
    tauri::async_runtime::spawn(async move {
        let paths = AppPaths::resolve();
        let data_dir = paths.data_dir.clone();
        let db = {
            let state = app.state::<crate::AppState>();
            state.db.clone()
        };
        let Ok(cfg) = load_config(&data_dir) else {
            return;
        };
        let api_key = match vault::load_active_provider_api_key(&cfg.provider.preset) {
            Ok(Some(key)) if !key.trim().is_empty() => key,
            _ => return,
        };
        let Some(revision) = runner::run_memory_extraction(
            &data_dir,
            &db,
            &conversation_id,
            assistant_message_id,
            &api_key,
        )
        .await
        else {
            return;
        };
        let _ = app.emit(
            MEMORY_UPDATED_EVENT,
            MemoryUpdatedPayload {
                conversation_id,
                revision,
            },
        );
    });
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
    let blobs = state.staged_blobs(&ids).map_err(|message| ErrorGraceful {
        message,
        action: ErrorAction::Retry,
        code: None,
    })?;
    let prepared = prepare_generation(&app, &state, &conversation_id, Some(&text), &blobs)?;
    state.drop_staged(&ids);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_external_url_accepts_http_and_https() {
        for url in [
            "https://example.com",
            "https://example.com/path?a=1&b=2#top",
            "http://127.0.0.1:8080/test",
            "HTTPS://GITHUB.COM/ehw013141/uAre",
        ] {
            assert_eq!(validate_external_url(url), Ok(url.to_string()), "{url}");
        }
    }

    #[test]
    fn validate_external_url_rejects_unsafe_input() {
        let too_long = format!("https://example.com/{}", "a".repeat(4096));
        for url in [
            "",
            "   ",
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "mailto:a@b.com",
            "https://",
            "https:///path",
            "https://example.com/a b",
            "https://example.com/a\nb",
            "https://example.com/?q=\"x\"",
            too_long.as_str(),
        ] {
            assert_eq!(
                validate_external_url(url),
                Err(INVALID_EXTERNAL_URL.to_string()),
                "{url}"
            );
        }
    }
}
