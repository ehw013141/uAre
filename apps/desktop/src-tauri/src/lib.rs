use std::process::Command;
use std::sync::Mutex;

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{Manager, WebviewWindow};
use tokio_util::sync::CancellationToken;
use uare_engine::prompt::{build_system_prompt, completes_onboarding};
use uare_engine::{stream_chat, ChatMessage, ChatRequest, EngineEvent, ErrorAction, ErrorGraceful};
use uare_storage::agents::{
    instantiate_preset, list_presets, read_active_agent, read_agent,
    switch_agent as storage_switch_agent,
};
use uare_storage::db::{ChatDb, Conversation, Message};
use uare_storage::{
    bootstrap_app, load_config, save_config, test_and_save_provider as storage_test_and_save,
    update_preferences as storage_update_preferences, vault, AgentMeta, AppPaths, Config,
    NotificationsConfig, ProviderConfig, ProviderInput, ReasoningEffort, StorageError,
};

struct AppState {
    db: ChatDb,
    active_stream: Mutex<Option<CancellationToken>>,
}

fn msg(err: StorageError) -> String {
    match err {
        StorageError::TomlDe(_) => "配置文件格式有误，请检查后再试。".to_string(),
        StorageError::Io(_) => "读写本地文件时出了点问题，请稍后再试。".to_string(),
        StorageError::Keyring(_) => "保存访问密钥时出了点问题，请稍后再试。".to_string(),
        other => other.to_string(),
    }
}

fn graceful(err: StorageError) -> ErrorGraceful {
    ErrorGraceful {
        message: msg(err),
        action: ErrorAction::Retry,
    }
}

fn busy() -> ErrorGraceful {
    ErrorGraceful {
        message: "上一条还在回复中，先点停止或稍等一会儿。".to_string(),
        action: ErrorAction::Retry,
    }
}

fn missing_conversation() -> ErrorGraceful {
    ErrorGraceful {
        message: "找不到这个对话，可能已经被删除了。".to_string(),
        action: ErrorAction::Retry,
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
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UiEvent {
    Thinking,
    Typing,
    Delta { text: String },
}

#[derive(Serialize)]
pub struct SendResult {
    conversation: Option<Conversation>,
    assistant_message: Option<Message>,
    cancelled: bool,
}

#[tauri::command]
fn get_bootstrap_state() -> Result<BootstrapState, String> {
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
async fn test_and_save_provider(input: ProviderInput) -> Result<ProviderConfig, String> {
    let paths = AppPaths::resolve();
    storage_test_and_save(&paths.data_dir, input)
        .await
        .map_err(msg)
}

#[tauri::command]
fn update_preferences(
    reasoning_effort: ReasoningEffort,
    notifications: NotificationsConfig,
) -> Result<Config, String> {
    let paths = AppPaths::resolve();
    storage_update_preferences(&paths.data_dir, reasoning_effort, notifications).map_err(msg)
}

#[tauri::command]
fn get_active_agent_and_presets() -> Result<AgentAndPresets, String> {
    let paths = AppPaths::resolve();
    let cfg = load_config(&paths.data_dir).map_err(msg)?;
    let active = read_active_agent(&paths.data_dir, &cfg.active.agent_id).map_err(msg)?;
    let presets = list_presets().map_err(msg)?;
    Ok(AgentAndPresets { active, presets })
}

#[tauri::command]
fn switch_agent(agent_id: String) -> Result<AgentMeta, String> {
    let paths = AppPaths::resolve();
    storage_switch_agent(&paths.data_dir, &agent_id).map_err(msg)
}

#[tauri::command]
fn open_data_dir() -> Result<String, String> {
    let paths = AppPaths::resolve();
    paths.ensure_data_dir().map_err(msg)?;
    let dir = paths.data_dir.clone();

    #[cfg(target_os = "windows")]
    let spawn = Command::new("explorer").arg(&dir).spawn();
    #[cfg(target_os = "macos")]
    let spawn = Command::new("open").arg(&dir).spawn();
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let spawn = Command::new("xdg-open").arg(&dir).spawn();

    spawn.map_err(|_| "没能打开数据文件夹，请稍后再试。".to_string())?;
    Ok(dir.display().to_string())
}

#[tauri::command]
fn list_conversations(state: tauri::State<'_, AppState>) -> Result<Vec<Conversation>, String> {
    state.db.list_conversations().map_err(msg)
}

#[tauri::command]
fn create_conversation(
    state: tauri::State<'_, AppState>,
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
        let mut next = cfg;
        next.active.agent_id = agent.id.clone();
        let _ = save_config(&paths.data_dir, &next);
    }
    Ok(conversation)
}

#[tauri::command]
fn get_messages(
    state: tauri::State<'_, AppState>,
    conversation_id: String,
) -> Result<Vec<Message>, String> {
    state.db.messages(&conversation_id).map_err(msg)
}

#[tauri::command]
fn rename_conversation(
    state: tauri::State<'_, AppState>,
    conversation_id: String,
    title: String,
) -> Result<Conversation, String> {
    state
        .db
        .rename_conversation(&conversation_id, &title)
        .map_err(msg)
}

#[tauri::command]
fn set_conversation_pinned(
    state: tauri::State<'_, AppState>,
    conversation_id: String,
    pinned: bool,
) -> Result<Conversation, String> {
    state.db.set_pinned(&conversation_id, pinned).map_err(msg)
}

#[tauri::command]
fn delete_conversation(
    state: tauri::State<'_, AppState>,
    conversation_id: String,
) -> Result<bool, String> {
    state.db.delete_conversation(&conversation_id).map_err(msg)
}

#[tauri::command]
fn search_conversations(
    state: tauri::State<'_, AppState>,
    query: String,
) -> Result<Vec<String>, String> {
    state.db.search_conversations(&query).map_err(msg)
}

#[tauri::command]
fn stop_generation(state: tauri::State<'_, AppState>) -> Result<(), String> {
    if let Ok(slot) = state.active_stream.lock() {
        if let Some(token) = slot.as_ref() {
            token.cancel();
        }
    }
    Ok(())
}

#[tauri::command]
async fn set_sidebar_collapsed(window: WebviewWindow, collapsed: bool) -> Result<(), String> {
    let target = if collapsed { 420.0 } else { 630.0 };
    let scale = window.scale_factor().unwrap_or(1.0);
    let current = window
        .inner_size()
        .map(|size| size.width as f64 / scale)
        .unwrap_or(target);
    let steps = 8;
    for step in 1..=steps {
        let progress = step as f64 / steps as f64;
        let eased = 1.0 - (1.0 - progress) * (1.0 - progress);
        let width = current + (target - current) * eased;
        window
            .set_size(tauri::Size::Logical(tauri::LogicalSize::new(width, 640.0)))
            .map_err(|_| "调整窗口大小失败，请稍后再试。".to_string())?;
        if step < steps {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn generate(
    db: &ChatDb,
    data_dir: &std::path::Path,
    agent: &AgentMeta,
    cfg: &Config,
    api_key: &str,
    conversation_id: &str,
    new_user_text: Option<&str>,
    prior_user_count: i64,
    token: CancellationToken,
    on_event: &Channel<UiEvent>,
) -> Result<SendResult, ErrorGraceful> {
    if let Some(text) = new_user_text {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(ErrorGraceful {
                message: "说点什么再发送吧。".to_string(),
                action: ErrorAction::Retry,
            });
        }
        db.add_user_message(conversation_id, trimmed, &agent.name)
            .map_err(graceful)?;
    }

    let system_prompt = build_system_prompt(
        data_dir,
        &agent.id,
        cfg.active.onboarding_completed,
        prior_user_count,
    )
    .map_err(|err| ErrorGraceful {
        message: err.to_string(),
        action: ErrorAction::Retry,
    })?;

    if new_user_text.is_some()
        && completes_onboarding(&agent.id, cfg.active.onboarding_completed, prior_user_count)
    {
        let mut next = cfg.clone();
        next.active.onboarding_completed = true;
        let _ = save_config(data_dir, &next);
    }

    let history = db.messages(conversation_id).map_err(graceful)?;
    let mut messages = vec![ChatMessage {
        role: "system".to_string(),
        content: system_prompt,
    }];
    for item in history {
        if item.role != "user" && item.role != "assistant" {
            continue;
        }
        messages.push(ChatMessage {
            role: item.role,
            content: item.content,
        });
    }

    let request = ChatRequest {
        base_url: cfg.provider.base_url.clone(),
        model: cfg.provider.model.clone(),
        api_key: api_key.to_string(),
        messages,
        reasoning_effort: cfg.provider.reasoning_effort,
        cancel: token,
    };

    let mut forward = |event: EngineEvent| {
        let payload = match event {
            EngineEvent::Thinking => UiEvent::Thinking,
            EngineEvent::Typing => UiEvent::Typing,
            EngineEvent::Delta(text) => UiEvent::Delta { text },
        };
        let _ = on_event.send(payload);
    };

    match stream_chat(request, &mut forward).await {
        Ok(outcome) => {
            let mut assistant_message = None;
            if !outcome.content.is_empty() {
                let (message, _) = db
                    .add_assistant_message(conversation_id, &outcome.content)
                    .map_err(graceful)?;
                assistant_message = Some(message);
            }
            let conversation = db.get_conversation(conversation_id).map_err(graceful)?;
            Ok(SendResult {
                conversation,
                assistant_message,
                cancelled: outcome.cancelled,
            })
        }
        Err(failure) => {
            if !failure.partial.is_empty() {
                let _ = db.add_assistant_message(conversation_id, &failure.partial);
            }
            Err(failure.graceful)
        }
    }
}

fn agent_for_conversation(
    data_dir: &std::path::Path,
    conversation: &Conversation,
) -> Result<AgentMeta, ErrorGraceful> {
    read_agent(data_dir, &conversation.agent_id).map_err(graceful)
}

async fn run_generation(
    state: &AppState,
    conversation_id: &str,
    new_user_text: Option<&str>,
    on_event: &Channel<UiEvent>,
) -> Result<SendResult, ErrorGraceful> {
    let paths = AppPaths::resolve();
    let data_dir = &paths.data_dir;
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
            })
        }
        Err(err) => return Err(graceful(err)),
    };

    let token = CancellationToken::new();
    {
        let mut slot = state.active_stream.lock().map_err(|_| busy())?;
        if slot.is_some() {
            return Err(busy());
        }
        *slot = Some(token.clone());
    }

    let prior_user_count = state
        .db
        .count_user_messages(&conversation.agent_id)
        .unwrap_or(0);

    let result = generate(
        &state.db,
        data_dir,
        &agent,
        &cfg,
        &api_key,
        conversation_id,
        new_user_text,
        prior_user_count,
        token,
        on_event,
    )
    .await;

    if let Ok(mut slot) = state.active_stream.lock() {
        *slot = None;
    }
    result
}

#[tauri::command]
async fn send_message(
    state: tauri::State<'_, AppState>,
    conversation_id: String,
    text: String,
    on_event: Channel<UiEvent>,
) -> Result<SendResult, ErrorGraceful> {
    run_generation(&state, &conversation_id, Some(&text), &on_event).await
}

#[tauri::command]
async fn retry_reply(
    state: tauri::State<'_, AppState>,
    conversation_id: String,
    on_event: Channel<UiEvent>,
) -> Result<SendResult, ErrorGraceful> {
    let last = state
        .db
        .last_user_message(&conversation_id)
        .map_err(graceful)?;
    if last.is_none() {
        return Err(ErrorGraceful {
            message: "这个对话还没有可以重试的消息。".to_string(),
            action: ErrorAction::Retry,
        });
    }
    run_generation(&state, &conversation_id, None, &on_event).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let paths = AppPaths::resolve();
            paths.ensure_data_dir()?;
            let db = ChatDb::open(&paths.data_dir)?;
            app.manage(AppState {
                db,
                active_stream: Mutex::new(None),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap_state,
            test_and_save_provider,
            update_preferences,
            get_active_agent_and_presets,
            switch_agent,
            open_data_dir,
            list_conversations,
            create_conversation,
            get_messages,
            rename_conversation,
            set_conversation_pinned,
            delete_conversation,
            search_conversations,
            send_message,
            retry_reply,
            stop_generation,
            set_sidebar_collapsed
        ])
        .run(tauri::generate_context!())
        .expect("failed to launch uAre");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};
    use uare_storage::bootstrap;

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-tauri-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn prompt_for(dir: &Path, conversation: &Conversation) -> (AgentMeta, String) {
        let cfg = load_config(dir).unwrap();
        let agent = agent_for_conversation(dir, conversation).unwrap();
        let prompt =
            build_system_prompt(dir, &agent.id, cfg.active.onboarding_completed, 0).unwrap();
        (agent, prompt)
    }

    #[test]
    fn conversation_prompt_uses_own_agent_when_active_agent_differs() {
        let dir = temp_dir("cross-agent");
        bootstrap(&dir).unwrap();
        instantiate_preset(&dir, "xiaoman").unwrap();

        let mut cfg = load_config(&dir).unwrap();
        cfg.active.agent_id = "default".to_string();
        save_config(&dir, &cfg).unwrap();

        let db = ChatDb::open(&dir).unwrap();
        let xiaoman = db.create_conversation("xiaoman", "小满", "你好").unwrap();
        let xiaoya = db.create_conversation("default", "小芽", "你好").unwrap();

        let (agent, prompt) = prompt_for(&dir, &xiaoman);
        assert_eq!(agent.id, "xiaoman");
        assert_eq!(agent.name, "小满");
        assert!(prompt.contains("我是小满"));
        assert!(!prompt.contains("我是小芽"));

        let (other, other_prompt) = prompt_for(&dir, &xiaoya);
        assert_eq!(other.id, "default");
        assert!(other_prompt.contains("我是小芽"));
        assert!(!other_prompt.contains("我是小满"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
