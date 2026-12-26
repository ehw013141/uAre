pub mod agents;
pub mod attachments;
pub mod bootstrap;
pub mod config;
pub mod db;
pub mod memory;
pub mod paths;
pub mod policy;
pub mod skills;
pub mod soul_templates;
pub mod vault;
pub mod workspace;

use std::fs;
use std::path::Path;
use std::time::Duration;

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

fn map_reqwest(err: reqwest::Error) -> StorageError {
    if err.is_timeout() {
        return StorageError::Provider("连接超时了，请检查网络或服务地址后重试。".to_string());
    }
    if err.is_connect() {
        return StorageError::Provider(
            "连不上这个服务地址，请检查网络和地址是否填写正确。".to_string(),
        );
    }
    let text = err.to_string().to_ascii_lowercase();
    if text.contains("tls") || text.contains("certificate") || text.contains("handshake") {
        return StorageError::Provider(
            "安全连接没有建立成功，请检查网络环境或服务地址后重试。".to_string(),
        );
    }
    StorageError::Provider("连接服务时出了点问题，请检查网络或服务地址后重试。".to_string())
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

pub async fn probe_provider(
    base_url: &str,
    model: &str,
    api_key: &str,
) -> Result<(), StorageError> {
    let url = chat_completions_url(base_url);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(map_reqwest)?;

    let body = serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 1
    });

    let response = client
        .post(&url)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", api_key.trim()),
        )
        .json(&body)
        .send()
        .await
        .map_err(map_reqwest)?;

    let status = response.status();
    if status.is_success() {
        return Ok(());
    }

    let message = match status.as_u16() {
        401 | 403 => "访问密钥无效或没有权限，请检查后重试。".to_string(),
        404 => "服务地址或模型名称可能填错了，请核对后再试。".to_string(),
        429 => "请求太频繁或额度不足，请稍后再试。".to_string(),
        code => format!("服务暂时没有正常响应（{code}），请稍后再试。"),
    };
    Err(StorageError::Provider(message))
}

pub async fn test_and_save_provider(
    data_dir: &Path,
    input: ProviderInput,
) -> Result<ProviderConfig, StorageError> {
    let base_url = normalize_base_url(&input.base_url);
    if !(base_url.starts_with("https://") || base_url.starts_with("http://")) {
        return Err(StorageError::Provider(
            "服务地址需要以 https:// 或 http:// 开头，请检查后重试。".to_string(),
        ));
    }
    let model = input.model.trim().to_string();
    if model.is_empty() {
        return Err(StorageError::Provider("请先填写模型名称。".to_string()));
    }
    let api_key = input.api_key.trim().to_string();
    if api_key.is_empty() {
        return Err(StorageError::Provider("请先填写访问密钥。".to_string()));
    }

    probe_provider(&base_url, &model, &api_key).await?;

    vault::save_api_key(&api_key)?;

    let cfg = update_config(data_dir, |cfg| {
        cfg.provider = ProviderConfig {
            preset: input.preset.trim().to_string(),
            base_url,
            model,
            reasoning_effort: input.reasoning_effort,
        };
    })?;
    Ok(cfg.provider)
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
