use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};
use tokio_util::sync::CancellationToken;

use crate::runtime::AppState;

const ICON_PNG: &[u8] = include_bytes!("../icons/icon.png");
const TRAY_ID: &str = "uare-main";
pub const TOGGLE_SHORTCUT: &str = "Alt+Space";
/// 托盘闪动时两帧之间的切换间隔。
const FLASH_INTERVAL: Duration = Duration::from_millis(550);

/// 三态图标一次解码后常驻内存，避免每次刷新都重新解码 PNG。
struct TrayIcons {
    base: Image<'static>,
    unread: Image<'static>,
    blank: Image<'static>,
}

fn icons() -> &'static TrayIcons {
    static ICONS: OnceLock<TrayIcons> = OnceLock::new();
    ICONS.get_or_init(build_icons)
}

fn build_icons() -> TrayIcons {
    let base = Image::from_bytes(ICON_PNG).expect("icon.png 应可解码");
    let (width, height) = (base.width(), base.height());
    let mut unread_rgba = base.rgba().to_vec();
    draw_unread_dot(&mut unread_rgba, width, height);
    let unread = Image::new_owned(unread_rgba, width, height);
    let blank = Image::new_owned(
        vec![0u8; width as usize * height as usize * 4],
        width,
        height,
    );
    TrayIcons {
        base,
        unread,
        blank,
    }
}

fn draw_unread_dot(rgba: &mut [u8], width: u32, height: u32) {
    if width == 0 || height == 0 {
        return;
    }
    let side = width.min(height) as f32;
    let radius = (side * 0.26).max(4.0);
    let margin = side * 0.04;
    let cx = width as f32 - radius - margin;
    let cy = radius + margin;
    let dot = [239.0f32, 68.0, 68.0];
    let x_start = (cx - radius - 1.0).max(0.0) as u32;
    let x_end = (cx + radius + 1.0).min(width as f32 - 1.0) as u32;
    let y_start = (cy - radius - 1.0).max(0.0) as u32;
    let y_end = (cy + radius + 1.0).min(height as f32 - 1.0) as u32;
    for y in y_start..=y_end {
        for x in x_start..=x_end {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let distance = (dx * dx + dy * dy).sqrt();
            if distance > radius + 1.0 {
                continue;
            }
            let coverage = (radius + 1.0 - distance).clamp(0.0, 1.0);
            let idx = ((y * width + x) * 4) as usize;
            if idx + 3 >= rgba.len() {
                continue;
            }
            let dst_alpha = rgba[idx + 3] as f32 / 255.0;
            let out_alpha = coverage + dst_alpha * (1.0 - coverage);
            for channel in 0..3 {
                let dst = rgba[idx + channel] as f32;
                let blended = if out_alpha > 0.0 {
                    (dot[channel] * coverage + dst * dst_alpha * (1.0 - coverage)) / out_alpha
                } else {
                    0.0
                };
                rgba[idx + channel] = blended.round().clamp(0.0, 255.0) as u8;
            }
            rgba[idx + 3] = (out_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// 托盘闪动器单例状态：只允许存在一个后台定时器。
#[derive(Default)]
struct FlashState {
    token: Option<CancellationToken>,
}

fn flash_state() -> &'static Mutex<FlashState> {
    static STATE: OnceLock<Mutex<FlashState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(FlashState::default()))
}

fn lock_flash() -> std::sync::MutexGuard<'static, FlashState> {
    flash_state().lock().unwrap_or_else(|err| err.into_inner())
}

fn is_flashing(state: &FlashState) -> bool {
    state
        .token
        .as_ref()
        .is_some_and(|token| !token.is_cancelled())
}

fn set_tray_icon(app: &AppHandle, total_unread: i64) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let icons = icons();
        let image = if total_unread > 0 {
            icons.unread.clone()
        } else {
            icons.base.clone()
        };
        let _ = tray.set_icon(Some(image));
    }
}

pub fn refresh_tray(app: &AppHandle, total_unread: i64) {
    let mut state = lock_flash();
    let flashing = is_flashing(&state);
    if flashing && total_unread <= 0 {
        if let Some(token) = state.token.take() {
            token.cancel();
        }
    }
    // 闪动期间保留闪动帧，不被静态刷新覆盖。
    if !flashing || total_unread <= 0 {
        set_tray_icon(app, total_unread);
    }
    drop(state);

    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let tooltip = if total_unread > 0 {
            format!("uAre · 有 {total_unread} 条未读消息")
        } else {
            "uAre".to_string()
        };
        let _ = tray.set_tooltip(Some(tooltip));
    }
}

/// 开始托盘图标双态闪动；已在闪动时幂等，不会拉起第二个定时器。
pub fn start_tray_flash(app: &AppHandle) {
    let token = {
        let mut state = lock_flash();
        if is_flashing(&state) {
            return;
        }
        let token = CancellationToken::new();
        state.token = Some(token.clone());
        token
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut show_unread = true;
        loop {
            {
                let _guard = lock_flash();
                if token.is_cancelled() {
                    break;
                }
                if let Some(tray) = app.tray_by_id(TRAY_ID) {
                    let icons = icons();
                    let image = if show_unread {
                        icons.unread.clone()
                    } else {
                        icons.blank.clone()
                    };
                    let _ = tray.set_icon(Some(image));
                }
            }
            show_unread = !show_unread;
            tokio::select! {
                _ = token.cancelled() => break,
                _ = tokio::time::sleep(FLASH_INTERVAL) => {}
            }
        }
    });
}

/// 停止闪动并按未读数恢复静态图标（有未读显示红点，无未读显示原图）。
pub fn stop_tray_flash(app: &AppHandle, total_unread: i64) {
    let mut state = lock_flash();
    if let Some(token) = state.token.take() {
        token.cancel();
    }
    set_tray_icon(app, total_unread);
}

pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "显示 uAre", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出 uAre", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icons().base.clone())
        .tooltip("uAre")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main_window(app),
            "quit" => quit_app(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
    if let Some(state) = app.try_state::<AppState>() {
        {
            let mut presence = state.presence.lock().unwrap_or_else(|err| err.into_inner());
            presence.window_visible = true;
        }
        let total_unread = state.db.total_unread_count().unwrap_or(0);
        stop_tray_flash(app, total_unread);
    }
}

pub fn hide_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    if let Some(state) = app.try_state::<AppState>() {
        let mut presence = state.presence.lock().unwrap_or_else(|err| err.into_inner());
        presence.window_visible = false;
        presence.window_focused = false;
    }
}

pub fn toggle_main_window(app: &AppHandle) {
    let focused_visible = app
        .get_webview_window("main")
        .map(|window| window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false))
        .unwrap_or(false);
    if focused_visible {
        hide_main_window(app);
    } else {
        show_main_window(app);
    }
}

fn quit_app(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.registry.cancel_all();
        state.approvals.deny_all();
    }
    stop_tray_flash(app, 0);
    app.exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_icons_share_size_and_blank_frame_is_fully_transparent() {
        let cached = icons();
        let (width, height) = (cached.base.width(), cached.base.height());
        assert!(width > 0 && height > 0);
        assert_eq!(cached.unread.width(), width);
        assert_eq!(cached.unread.height(), height);
        assert_eq!(cached.blank.width(), width);
        assert_eq!(cached.blank.height(), height);

        let expected_len = width as usize * height as usize * 4;
        assert_eq!(cached.base.rgba().len(), expected_len);
        assert_eq!(cached.unread.rgba().len(), expected_len);
        assert_eq!(cached.blank.rgba().len(), expected_len);

        assert!(cached.blank.rgba().iter().all(|byte| *byte == 0));
        assert!(cached.base.rgba().chunks_exact(4).any(|px| px[3] > 0));
        // 红点确实改动了像素（多了不透明红色像素），且原图未被就地修改。
        assert_ne!(cached.unread.rgba(), cached.base.rgba());
        assert!(cached
            .unread
            .rgba()
            .chunks_exact(4)
            .any(|px| px[0] > 200 && px[1] < 120 && px[2] < 120 && px[3] > 200));

        // OnceLock 缓存：多次获取得到同一份帧数据。
        assert!(std::ptr::eq(cached, icons()));
    }
}
