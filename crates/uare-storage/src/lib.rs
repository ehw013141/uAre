pub mod agents;
pub mod attachments;
pub mod bootstrap;
pub mod config;
pub mod db;
pub mod memory;
pub mod notes;
pub mod paths;
pub mod policy;
pub mod skills;
pub mod soul_templates;
pub mod vault;
pub mod workspace;

use std::fs;
use std::path::Path;

use rust_embed::RustEmbed;
use serde::Deserialize;

pub use agents::AgentMeta;
pub use bootstrap::{bootstrap, BootstrapReport};
pub use config::{
    load_config, save_config, update_auto_remember, update_config, update_last_upload_dir,
    update_preferences, ActiveConfig, Config, EngineConfig, MemoryConfig, NotificationsConfig,
    ProviderConfig, ReasoningEffort, UiConfig,
};
pub use paths::AppPaths;

#[derive(RustEmbed)]
#[folder = "../../templates/default-kit"]
pub struct Templates;

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("文件读写失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("配置格式有误：{0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("配置保存失败：{0}")]
    TomlSer(#[from] toml::ser::Error),
    #[error("访问密钥保存失败：{0}")]
    Keyring(#[from] keyring::Error),
    #[error("{0}")]
    InvalidConfig(String),
    #[error("找不到对应的伙伴模板：{0}")]
    UnknownPreset(String),
    #[error("找不到对应的初始模板：{0}")]
    UnknownTemplate(String),
    #[error("{0}")]
    Provider(String),
    #[error("{0}")]
    Database(String),
    #[error("{0}")]
    PathDenied(String),
}

impl From<rusqlite::Error> for StorageError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Database(format!("本地数据库出错：{err}"))
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderInput {
    pub preset: String,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    #[serde(default)]
    pub reasoning_effort: ReasoningEffort,
}

/// 全仓唯一的 ASCII 安全 ID 校验：非空、长度 ≤ 64、仅允许 ASCII 字母/数字/`-`/`_`。
/// 会话 ID、伙伴 ID、附件 ID、分叉/记忆修订 ID 等路径分量统一走这里。
pub fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn normalize_base_url(raw: &str) -> String {
    let mut url = raw.trim().trim_end_matches('/').to_string();
    loop {
        let lower = url.to_ascii_lowercase();
        if lower.ends_with("/chat/completions") {
            let cut = url.len() - "/chat/completions".len();
            url = url[..cut].trim_end_matches('/').to_string();
        } else {
            break;
        }
    }
    url
}

pub fn chat_completions_url(base_url: &str) -> String {
    format!("{}/chat/completions", normalize_base_url(base_url))
}

/// 原子落盘：同目录写 UUID 临时文件 → rename 覆盖；rename 失败（Windows 上目标被占用等）
/// 时删掉临时文件再直写目标，避免留下半截内容或残留 .tmp。
pub(crate) fn write_atomic(path: &Path, content: &str) -> Result<(), StorageError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("file");
    let tmp = path.with_file_name(format!(".{name}-{}.tmp", uuid::Uuid::new_v4().simple()));
    if let Err(err) = fs::write(&tmp, content.as_bytes()) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        fs::write(path, content.as_bytes())?;
    }
    Ok(())
}

pub fn bootstrap_app() -> Result<(AppPaths, BootstrapReport, Config), StorageError> {
    let paths = AppPaths::resolve();
    let report = bootstrap(&paths.data_dir)?;
    let cfg = load_config(&paths.data_dir)?;
    Ok((paths, report, cfg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_safe_id_rejects_empty_traversal_and_overlong_values() {
        assert!(is_safe_id("default"));
        assert!(is_safe_id("conv-1_a2B"));
        assert!(!is_safe_id(""));
        assert!(!is_safe_id("../evil"));
        assert!(!is_safe_id("a/b"));
        assert!(!is_safe_id("a\\b"));
        assert!(!is_safe_id("a.b"));
        assert!(!is_safe_id("has space"));
        assert!(!is_safe_id("中文"));
        assert!(!is_safe_id(&"a".repeat(65)));
        assert!(is_safe_id(&"a".repeat(64)));
    }

    #[test]
    fn normalize_base_url_strips_slashes_and_duplicate_suffix() {
        assert_eq!(
            normalize_base_url(" https://api.deepseek.com/v1/ "),
            "https://api.deepseek.com/v1"
        );
        assert_eq!(
            normalize_base_url("https://api.deepseek.com/v1///"),
            "https://api.deepseek.com/v1"
        );
        assert_eq!(
            normalize_base_url("https://api.deepseek.com/v1/chat/completions"),
            "https://api.deepseek.com/v1"
        );
        assert_eq!(
            normalize_base_url("https://ark.cn-beijing.volces.com/api/v3/chat/completions/"),
            "https://ark.cn-beijing.volces.com/api/v3"
        );
        assert_eq!(
            normalize_base_url("https://example.com"),
            "https://example.com"
        );
    }

    #[test]
    fn chat_completions_url_handles_deepseek_root_and_v1_providers() {
        assert_eq!(
            chat_completions_url("https://api.deepseek.com"),
            "https://api.deepseek.com/chat/completions"
        );
        assert_eq!(
            chat_completions_url("https://api.deepseek.com/"),
            "https://api.deepseek.com/chat/completions"
        );
        assert_eq!(
            chat_completions_url("https://api.siliconflow.cn/v1"),
            "https://api.siliconflow.cn/v1/chat/completions"
        );
        assert_eq!(
            chat_completions_url("https://api.openai.com/v1/chat/completions"),
            "https://api.openai.com/v1/chat/completions"
        );
    }
}
