use std::process::Command;

use serde::Serialize;
use uare_storage::agents::{list_presets, read_active_agent, switch_agent as storage_switch_agent};
use uare_storage::{
    bootstrap_app, load_config, test_and_save_provider as storage_test_and_save,
    update_preferences as storage_update_preferences, AgentMeta, AppPaths, Config,
    NotificationsConfig, ProviderConfig, ProviderInput, ReasoningEffort, StorageError,
};

fn msg(err: StorageError) -> String {
    match err {
        StorageError::TomlDe(_) => "配置文件格式有误，请检查后再试。".to_string(),
        StorageError::Io(_) => "读写本地文件时出了点问题，请稍后再试。".to_string(),
        StorageError::Keyring(_) => "保存访问密钥时出了点问题，请稍后再试。".to_string(),
        other => other.to_string(),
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

#[tauri::command]
fn get_bootstrap_state() -> Result<BootstrapState, String> {
    let (paths, _report, cfg) = bootstrap_app().map_err(msg)?;
    let initialized =
        paths.config_file().is_file() && paths.data_dir.join("agents/default/agent.toml").is_file();
    Ok(BootstrapState {
        initialized,
        has_api_key: uare_storage::vault::has_api_key(),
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            get_bootstrap_state,
            test_and_save_provider,
            update_preferences,
            get_active_agent_and_presets,
            switch_agent,
            open_data_dir
        ])
        .run(tauri::generate_context!())
        .expect("failed to launch uAre");
}
