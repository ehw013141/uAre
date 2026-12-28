mod commands;
mod runtime;
mod tray;
mod updater;

use std::str::FromStr;
use std::sync::{Arc, Mutex};

use tauri::{Manager, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use uare_engine::tools::PathLocks;
use uare_storage::db::ChatDb;
use uare_storage::AppPaths;

use runtime::{
    AppState, ApprovalRegistry, GenerationRegistry, UiPresenceState, DEFAULT_MAX_CONCURRENT,
};

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%' {
            if idx + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[idx + 1..idx + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            idx += 3;
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `uare-asset` 只读协议：`agent-avatar/<agent_id>` 读取伙伴头像，其余路径按附件 id 读取图片附件。
fn asset_bytes(app: &tauri::AppHandle, path: &str) -> Result<(String, Vec<u8>), u16> {
    let raw = path.trim_start_matches('/');
    if let Some(rest) = raw.strip_prefix("agent-avatar/") {
        let agent_id = percent_decode(rest).ok_or(400u16)?;
        if !uare_storage::is_safe_id(&agent_id) {
            return Err(400);
        }
        let paths = AppPaths::resolve();
        return uare_storage::agents::read_avatar_bytes(&paths.data_dir, &agent_id).ok_or(404u16);
    }
    let attachment_id = percent_decode(raw).ok_or(400u16)?;
    if !uare_storage::is_safe_id(&attachment_id) {
        return Err(400);
    }
    let state = app.try_state::<AppState>().ok_or(500u16)?;
    let item = state
        .db
        .get_attachment(&attachment_id)
        .map_err(|_| 500u16)?
        .ok_or(404u16)?;
    if item.kind != "image" || !item.mime_type.starts_with("image/") {
        return Err(404);
    }
    let paths = AppPaths::resolve();
    let bytes = uare_storage::attachments::read_attachment_bytes(&paths.data_dir, &item)
        .map_err(|_| 404u16)?;
    Ok((item.mime_type, bytes))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // 全局单实例：必须注册在最前，重复启动时直接唤起已有主窗口（含托盘/最小化恢复）。
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state == ShortcutState::Pressed
                        && *shortcut == Shortcut::from_str(tray::TOGGLE_SHORTCUT).unwrap()
                    {
                        tray::toggle_main_window(app);
                    }
                })
                .build(),
        )
        .setup(|app| {
            let paths = AppPaths::resolve();
            paths.ensure_data_dir()?;
            uare_storage::attachments::cleanup_staging(&paths.data_dir);
            let db = ChatDb::open(&paths.data_dir)?;
            let total_unread = db.total_unread_count().unwrap_or(0);
            app.manage(AppState {
                db,
                registry: Arc::new(GenerationRegistry::new(DEFAULT_MAX_CONCURRENT)),
                presence: Arc::new(Mutex::new(UiPresenceState {
                    viewing_conversation_id: None,
                    window_focused: true,
                    window_visible: true,
                })),
                approvals: Arc::new(ApprovalRegistry::new()),
                path_locks: Arc::new(PathLocks::new()),
                window_anchors: Mutex::new(std::collections::HashMap::new()),
                staged_attachments: Mutex::new(std::collections::VecDeque::new()),
            });
            tray::setup_tray(app.handle())?;
            tray::refresh_tray(app.handle(), total_unread);
            app.manage(updater::UpdateManager::new());
            updater::spawn_initial_check(app.handle().clone());
            commands::spawn_auto_dream(app.handle().clone());
            let _ = app
                .handle()
                .global_shortcut()
                .register(tray::TOGGLE_SHORTCUT);
            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                tray::hide_main_window(window.app_handle());
            }
            WindowEvent::Focused(focused) => {
                let app = window.app_handle();
                if let Some(state) = app.try_state::<AppState>() {
                    if *focused {
                        let _ = window.request_user_attention(None);
                        {
                            let mut presence =
                                state.presence.lock().unwrap_or_else(|err| err.into_inner());
                            presence.window_focused = true;
                            presence.window_visible = window.is_visible().unwrap_or(true);
                        }
                        let _ = commands::clear_viewing_on_focus(app);
                        let total_unread = state.db.total_unread_count().unwrap_or(0);
                        tray::stop_tray_flash(app, total_unread);
                    } else {
                        let mut presence =
                            state.presence.lock().unwrap_or_else(|err| err.into_inner());
                        presence.window_focused = false;
                    }
                }
            }
            _ => {}
        })
        .register_uri_scheme_protocol("uare-asset", |ctx, request| {
            let (status, mime, body) = match asset_bytes(ctx.app_handle(), request.uri().path()) {
                Ok((mime, bytes)) => (200u16, mime, bytes),
                Err(code) => {
                    let message = match code {
                        400 => "请求不合法",
                        404 => "附件不存在",
                        _ => "附件读取失败",
                    };
                    (
                        code,
                        "text/plain; charset=utf-8".to_string(),
                        message.as_bytes().to_vec(),
                    )
                }
            };
            let cache_control = if status == 200 {
                "private, max-age=31536000, immutable"
            } else {
                "no-store"
            };
            tauri::http::Response::builder()
                .status(status)
                .header(tauri::http::header::CONTENT_TYPE, mime)
                .header(tauri::http::header::CACHE_CONTROL, cache_control)
                .body(body)
                .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_bootstrap_state,
            commands::test_and_save_provider,
            commands::update_preferences,
            commands::get_active_agent_and_presets,
            commands::list_soul_templates,
            commands::read_agent_soul,
            commands::save_agent_soul,
            commands::apply_soul_template,
            commands::get_skill_detail,
            commands::save_skill_manual,
            commands::delete_skill_manual,
            commands::switch_agent,
            commands::complete_initial_setup,
            commands::pick_and_set_agent_avatar,
            commands::clear_agent_avatar,
            commands::update_agent_name,
            commands::clear_api_key,
            commands::get_provider_profiles,
            commands::list_provider_models,
            commands::clear_provider_api_key,
            commands::open_data_dir,
            commands::list_conversations,
            commands::create_conversation,
            commands::get_messages,
            commands::rename_conversation,
            commands::set_conversation_pinned,
            commands::delete_conversation,
            commands::fork_conversation,
            commands::search_conversations,
            commands::send_message,
            commands::retry_reply,
            commands::stop_generation,
            commands::set_sidebar_collapsed,
            commands::set_viewing_conversation,
            commands::get_runtime_snapshots,
            commands::hide_to_tray,
            commands::stage_attachment_file,
            commands::stage_pasted_image,
            commands::pick_and_stage_attachments,
            commands::remove_staged_attachment,
            commands::read_attachment_preview,
            commands::get_memory,
            commands::get_agent_notes,
            commands::save_agent_notes,
            commands::save_memory,
            commands::set_auto_remember,
            commands::get_dream_state,
            commands::run_dream_now,
            commands::get_memory_revisions,
            commands::undo_memory_revision,
            commands::get_tool_calls,
            commands::resolve_tool_approval,
            commands::get_pending_approvals,
            commands::get_agent_policy,
            commands::set_agent_scope,
            commands::reset_agent_policy_defaults,
            commands::list_available_skills,
            commands::set_agent_skills,
            commands::open_skills_dir,
            commands::open_agent_workspace,
            commands::get_update_status,
            commands::check_for_update,
            commands::install_ready_update,
            commands::open_release_page,
            commands::open_external_url,
            commands::get_usage_summary,
            commands::clear_usage_summary
        ])
        .run(tauri::generate_context!())
        .expect("failed to launch uAre");
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use uare_engine::prompt::build_system_prompt;
    use uare_storage::bootstrap;
    use uare_storage::db::{ChatDb, Conversation};
    use uare_storage::{load_config, save_config, AgentMeta};

    use crate::commands::agent_for_conversation;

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
        let policy = uare_storage::policy::load_policy(dir, &agent.id).unwrap_or_default();
        let prompt = build_system_prompt(
            dir,
            &agent.id,
            cfg.active.onboarding_completed,
            0,
            &cfg.provider.model,
            &policy,
        )
        .unwrap();
        (agent, prompt)
    }

    #[test]
    fn conversation_prompt_uses_own_agent_when_active_agent_differs() {
        let dir = temp_dir("cross-agent");
        bootstrap(&dir).unwrap();

        let writer = dir.join("agents/writer");
        std::fs::create_dir_all(&writer).unwrap();
        std::fs::write(
            writer.join("agent.toml"),
            "id = \"writer\"\nname = \"写作搭子\"\ndescription = \"帮你改稿\"\ngreeting = \"你好\"\ntags = [\"写作\"]\n",
        )
        .unwrap();
        std::fs::write(writer.join("SOUL.md"), "我是写作搭子").unwrap();

        let mut cfg = load_config(&dir).unwrap();
        cfg.active.agent_id = "default".to_string();
        save_config(&dir, &cfg).unwrap();

        let db = ChatDb::open(&dir).unwrap();
        let mate = db
            .create_conversation("writer", "写作搭子", "你好")
            .unwrap();
        let xiaoya = db.create_conversation("default", "小芽", "你好").unwrap();

        let (agent, prompt) = prompt_for(&dir, &mate);
        assert_eq!(agent.id, "writer");
        assert_eq!(agent.name, "写作搭子");
        assert!(prompt.contains("我是写作搭子"));
        assert!(prompt.contains("你当前的名字是：写作搭子。"));
        assert!(!prompt.contains("你当前的名字是：伙伴。"));

        let (other, other_prompt) = prompt_for(&dir, &xiaoya);
        assert_eq!(other.id, "default");
        assert_eq!(other.name, "伙伴");
        assert!(other_prompt.contains("你当前的名字是：伙伴。"));
        assert!(!other_prompt.contains("我是写作搭子"));
        assert!(!other_prompt.contains("你当前的名字是：写作搭子。"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
