use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};
use uare_storage::AppPaths;

use crate::tray;

pub const UPDATE_STATUS_EVENT: &str = "uare://update_status";
pub const RELEASES_PAGE_PREFIX: &str = "https://github.com/ehw013141/uAre/releases";
pub const RELEASES_LATEST_URL: &str = "https://github.com/ehw013141/uAre/releases/latest";

/// 启动后静默检查的延迟，避开窗口首帧与首次引导。
const SILENT_CHECK_DELAY: Duration = Duration::from_secs(5);

/// 更新状态机（全量收口 Rust 侧，前端只读展示）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate {
        current_version: String,
    },
    PortableAvailable {
        version: String,
        notes: Option<String>,
        release_url: String,
    },
    Downloading {
        version: String,
    },
    ReadyToRestart {
        version: String,
        notes: Option<String>,
    },
    Failed {
        message: String,
    },
}

impl UpdateStatus {
    fn is_busy(&self) -> bool {
        matches!(
            self,
            UpdateStatus::Checking | UpdateStatus::Downloading { .. }
        )
    }
}

struct ReadyUpdate {
    update: Update,
    bytes: Vec<u8>,
}

struct UpdateInner {
    status: UpdateStatus,
    ready: Option<ReadyUpdate>,
}

/// 托管的更新状态：当前状态 + 已下载并通过签名校验、等待重启安装的安装包。
pub struct UpdateManager {
    inner: Mutex<UpdateInner>,
}

impl Default for UpdateManager {
    fn default() -> Self {
        Self::new()
    }
}

impl UpdateManager {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(UpdateInner {
                status: UpdateStatus::Idle,
                ready: None,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, UpdateInner> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub fn status(&self) -> UpdateStatus {
        self.lock().status.clone()
    }

    /// 进入 `Checking` 前占位；已在检查/下载或已有待安装包时，返回当前状态且不重复触发。
    fn begin_check(&self) -> Option<UpdateStatus> {
        let mut inner = self.lock();
        if inner.status.is_busy() || matches!(inner.status, UpdateStatus::ReadyToRestart { .. }) {
            return Some(inner.status.clone());
        }
        inner.status = UpdateStatus::Checking;
        None
    }

    fn publish(&self, app: &AppHandle, status: UpdateStatus) {
        self.lock().status = status.clone();
        let _ = app.emit(UPDATE_STATUS_EVENT, status);
    }

    fn store_ready(&self, app: &AppHandle, update: Update, bytes: Vec<u8>, status: UpdateStatus) {
        let mut inner = self.lock();
        inner.ready = Some(ReadyUpdate { update, bytes });
        inner.status = status.clone();
        drop(inner);
        let _ = app.emit(UPDATE_STATUS_EVENT, status);
    }

    fn take_ready(&self) -> Option<(Update, Vec<u8>)> {
        self.lock()
            .ready
            .take()
            .map(|ready| (ready.update, ready.bytes))
    }
}

fn friendly_error(err: &tauri_plugin_updater::Error) -> String {
    use tauri_plugin_updater::Error;
    match err {
        Error::Reqwest(_)
        | Error::Network(_)
        | Error::ReleaseNotFound
        | Error::TargetNotFound(_)
        | Error::TargetsNotFound(_) => "连不上更新服务器，请稍后再试。".to_string(),
        Error::Minisign(_) | Error::Base64(_) | Error::SignatureUtf8(_) => {
            "更新包的签名校验没通过，已停止更新。".to_string()
        }
        _ => "检查更新时出了点问题，请稍后再试。".to_string(),
    }
}

/// 启动 5 秒后静默检查一次；静默失败保持 `Idle`，不打扰用户。
pub fn spawn_initial_check(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(SILENT_CHECK_DELAY).await;
        let _ = check_for_update(&app, true).await;
    });
}

/// 检查更新；找到新版后：便携版只提示打开下载页，安装版自动后台下载并验签。
pub async fn check_for_update(app: &AppHandle, silent: bool) -> UpdateStatus {
    let manager = app.state::<UpdateManager>();
    if let Some(current) = manager.begin_check() {
        return current;
    }
    manager.publish(app, UpdateStatus::Checking);

    let checked = match app.updater() {
        Ok(updater) => updater.check().await,
        Err(err) => Err(err),
    };
    let update = match checked {
        Ok(Some(update)) => update,
        Ok(None) => {
            let status = UpdateStatus::UpToDate {
                current_version: env!("CARGO_PKG_VERSION").to_string(),
            };
            manager.publish(app, status.clone());
            return status;
        }
        Err(err) => {
            return fail(app, &manager, err, silent);
        }
    };

    let version = update.version.clone();
    let notes = update.body.clone();
    if AppPaths::resolve().is_portable {
        let status = UpdateStatus::PortableAvailable {
            version,
            notes,
            release_url: RELEASES_LATEST_URL.to_string(),
        };
        manager.publish(app, status.clone());
        return status;
    }

    manager.publish(
        app,
        UpdateStatus::Downloading {
            version: version.clone(),
        },
    );
    match update.download(|_, _| {}, || {}).await {
        Ok(bytes) => {
            let status = UpdateStatus::ReadyToRestart { version, notes };
            manager.store_ready(app, update, bytes, status.clone());
            status
        }
        Err(err) => fail(app, &manager, err, silent),
    }
}

fn fail(
    app: &AppHandle,
    manager: &UpdateManager,
    err: tauri_plugin_updater::Error,
    silent: bool,
) -> UpdateStatus {
    let status = if silent {
        UpdateStatus::Idle
    } else {
        UpdateStatus::Failed {
            message: friendly_error(&err),
        }
    };
    manager.publish(app, status.clone());
    status
}

/// 取消全部活跃对话与挂起审批后安装已下载的更新并重启。
pub async fn install_ready_update(app: &AppHandle, state: &crate::AppState) -> Result<(), String> {
    let manager = app.state::<UpdateManager>();
    let (update, bytes) = manager
        .take_ready()
        .ok_or_else(|| "还没有下载好的更新，先点一下检查更新吧。".to_string())?;

    state.registry.cancel_all();
    state.approvals.deny_all();
    tray::stop_tray_flash(app, state.db.total_unread_count().unwrap_or(0));

    let installed = tokio::task::spawn_blocking(move || update.install(&bytes)).await;
    match installed {
        Ok(Ok(())) => app.restart(),
        Ok(Err(err)) => {
            let message = friendly_error(&err);
            manager.publish(
                app,
                UpdateStatus::Failed {
                    message: message.clone(),
                },
            );
            Err(message)
        }
        Err(_) => {
            let message = "安装更新时出了点问题，请稍后再试。".to_string();
            manager.publish(
                app,
                UpdateStatus::Failed {
                    message: message.clone(),
                },
            );
            Err(message)
        }
    }
}

/// 只放行本项目 GitHub Releases 前缀的链接，避免被当成任意 URL 打开器。
pub fn is_allowed_release_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix(RELEASES_PAGE_PREFIX) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    if !rest.starts_with('/') {
        return false;
    }
    !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

pub fn open_release_page(url: &str) -> Result<(), String> {
    if !is_allowed_release_url(url) {
        return Err("只能打开本项目的发布页面。".to_string());
    }
    let spawn = open_in_browser(url);
    spawn.map_err(|_| "没能打开浏览器，请稍后再试。".to_string())
}

pub(crate) fn open_in_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let spawn = Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let spawn = Command::new("open").arg(url).spawn();
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let spawn = Command::new("xdg-open").arg(url).spawn();

    spawn.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_url_whitelist_only_allows_project_releases_page() {
        assert!(is_allowed_release_url(RELEASES_PAGE_PREFIX));
        assert!(is_allowed_release_url(RELEASES_LATEST_URL));
        assert!(is_allowed_release_url(
            "https://github.com/ehw013141/uAre/releases/tag/v0.2.0"
        ));
        assert!(!is_allowed_release_url(
            "https://github.com/ehw013141/uAre/releases-evil"
        ));
        assert!(!is_allowed_release_url(
            "https://github.com/other/uAre/releases/latest"
        ));
        assert!(!is_allowed_release_url(
            "http://github.com/ehw013141/uAre/releases/latest"
        ));
        assert!(!is_allowed_release_url("https://example.com/"));
        assert!(!is_allowed_release_url(
            "https://github.com/ehw013141/uAre/releases/latest download"
        ));
        assert_eq!(
            open_release_page("https://example.com/").unwrap_err(),
            "只能打开本项目的发布页面。"
        );
    }

    #[test]
    fn update_status_serializes_with_kind_tag() {
        let status = UpdateStatus::Idle;
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({ "kind": "idle" })
        );

        let status = UpdateStatus::UpToDate {
            current_version: "0.1.2".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({ "kind": "up_to_date", "current_version": "0.1.2" })
        );

        let status = UpdateStatus::PortableAvailable {
            version: "0.2.0".to_string(),
            notes: Some("修复若干问题".to_string()),
            release_url: RELEASES_LATEST_URL.to_string(),
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({
                "kind": "portable_available",
                "version": "0.2.0",
                "notes": "修复若干问题",
                "release_url": RELEASES_LATEST_URL
            })
        );

        let status = UpdateStatus::ReadyToRestart {
            version: "0.2.0".to_string(),
            notes: None,
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({ "kind": "ready_to_restart", "version": "0.2.0", "notes": null })
        );

        let status = UpdateStatus::Failed {
            message: "连不上更新服务器，请稍后再试。".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({ "kind": "failed", "message": "连不上更新服务器，请稍后再试。" })
        );

        let status = UpdateStatus::Downloading {
            version: "0.2.0".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({ "kind": "downloading", "version": "0.2.0" })
        );
        assert_eq!(
            serde_json::to_value(UpdateStatus::Checking).unwrap(),
            serde_json::json!({ "kind": "checking" })
        );
    }

    #[test]
    fn failed_status_allows_retry_check() {
        let manager = UpdateManager::new();
        manager.lock().status = UpdateStatus::Failed {
            message: "连不上更新服务器，请稍后再试。".to_string(),
        };
        assert!(matches!(manager.status(), UpdateStatus::Failed { .. }));
        assert!(manager.begin_check().is_none());
        assert!(matches!(manager.status(), UpdateStatus::Checking));
    }
}
