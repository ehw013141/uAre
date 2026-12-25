use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

use crate::runtime::AppState;

const ICON_PNG: &[u8] = include_bytes!("../icons/icon.png");
const TRAY_ID: &str = "uare-main";
pub const TOGGLE_SHORTCUT: &str = "Alt+Space";

fn base_image() -> Option<Image<'static>> {
    Image::from_bytes(ICON_PNG).ok()
}

fn unread_image() -> Option<Image<'static>> {
    let image = Image::from_bytes(ICON_PNG).ok()?;
    let (width, height) = (image.width(), image.height());
    let mut rgba = image.rgba().to_vec();
    draw_unread_dot(&mut rgba, width, height);
    Some(Image::new_owned(rgba, width, height))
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

pub fn refresh_tray(app: &AppHandle, total_unread: i64) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let image = if total_unread > 0 {
        unread_image()
    } else {
        base_image()
    };
    if let Some(image) = image {
        let _ = tray.set_icon(Some(image));
    }
    let tooltip = if total_unread > 0 {
        format!("uAre · 有 {total_unread} 条未读消息")
    } else {
        "uAre".to_string()
    };
    let _ = tray.set_tooltip(Some(tooltip));
}

pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "显示 uAre", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出 uAre", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(base_image().ok_or_else(|| tauri::Error::AssetNotFound("icon.png".into()))?)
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
        let mut presence = state.presence.lock().unwrap_or_else(|err| err.into_inner());
        presence.window_visible = true;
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
    }
    app.exit(0);
}
