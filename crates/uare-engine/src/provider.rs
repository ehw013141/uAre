//! 模型服务连通探针与凭据保存（原 uare-storage/src/lib.rs 迁入）。
//! 仅 2xx 才写入凭据与 config.toml；失败一律映射为大白话中文错误且零写入。

use std::path::Path;
use std::time::Duration;

use uare_storage::config::ProviderProfile;
use uare_storage::{
    chat_completions_url, load_config, normalize_base_url, update_config, vault, ProviderConfig,
    ProviderInput, StorageError,
};

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const MODELS_TIMEOUT: Duration = Duration::from_secs(8);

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

fn probe_body(model: &str, max_completion_tokens: bool) -> serde_json::Value {
    let mut body = serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": "hi"}],
    });
    // GPT-6 / o 系列等新模型拒收 max_tokens，必须改用 max_completion_tokens；
    // 老服务端不认这个新字段，所以默认仍发 max_tokens，只在被拒时降级重试一次。
    if max_completion_tokens {
        body["max_completion_tokens"] = serde_json::json!(1);
    } else {
        body["max_tokens"] = serde_json::json!(1);
    }
    body
}

async fn send_probe(
    url: &str,
    model: &str,
    api_key: &str,
    max_completion_tokens: bool,
) -> Result<(u16, String), StorageError> {
    let request = crate::shared_llm_client()
        .post(url)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", api_key.trim()),
        )
        .json(&probe_body(model, max_completion_tokens))
        .send();

    let response = tokio::time::timeout(PROBE_TIMEOUT, request)
        .await
        .map_err(|_| {
            StorageError::Provider("连接超时了，请检查网络或服务地址后重试。".to_string())
        })?
        .map_err(map_reqwest)?;

    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    Ok((status, body))
}

fn max_tokens_rejected(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("max_tokens") || lower.contains("max_completion_tokens")
}

fn upstream_excerpt(body: &str) -> String {
    let text = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .pointer("/error/message")
                .and_then(serde_json::Value::as_str)
                .or_else(|| value.get("message").and_then(serde_json::Value::as_str))
                .map(str::to_string)
        })
        .unwrap_or_else(|| body.trim().to_string());
    let cleaned = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = cleaned.chars().take(160).collect();
    if cleaned.chars().count() > 160 {
        format!("{cut}…")
    } else {
        cut
    }
}

fn status_error(code: u16, body: &str) -> StorageError {
    let message = match code {
        401 | 403 => "访问密钥无效或没有权限，请检查后重试。".to_string(),
        404 => "服务地址或模型名称可能填错了，请核对后再试。".to_string(),
        429 => "请求太频繁或额度不足，请稍后再试。".to_string(),
        400 | 422 => {
            let excerpt = upstream_excerpt(body);
            if excerpt.is_empty() {
                format!("模型服务没有接受这次请求（{code}），请核对模型名称和参数后再试。")
            } else {
                format!("模型服务没有接受这次请求（{code}）：{excerpt}")
            }
        }
        code => format!("服务暂时没有正常响应（{code}），请稍后再试。"),
    };
    StorageError::Provider(message)
}

pub async fn probe_provider(
    base_url: &str,
    model: &str,
    api_key: &str,
) -> Result<(), StorageError> {
    let url = chat_completions_url(base_url);
    let (status, body) = send_probe(&url, model, api_key, false).await?;
    if (200..300).contains(&status) {
        return Ok(());
    }
    if matches!(status, 400 | 422) && max_tokens_rejected(&body) {
        let (status, body) = send_probe(&url, model, api_key, true).await?;
        if (200..300).contains(&status) {
            return Ok(());
        }
        return Err(status_error(status, &body));
    }
    Err(status_error(status, &body))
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
    let preset = vault::normalize_preset(&input.preset);
    let input_key = input.api_key.trim().to_string();
    let resolved_key = if input_key.is_empty() {
        // 密钥框锁定/留空时只读目标单槽；仅当目标正是当前活跃服务商时，
        // 才先触发一次旧全局槽迁移（绝不跨服务商读旧密钥）。
        let is_active = load_config(data_dir)
            .map(|cfg| preset == vault::normalize_preset(&cfg.provider.preset))
            .unwrap_or(false);
        if is_active {
            let _ = vault::migrate_legacy_api_key(&preset);
        }
        match vault::load_provider_api_key(&preset)? {
            Some(key) if !key.trim().is_empty() => key.trim().to_string(),
            _ => return Err(StorageError::Provider("请先填写访问密钥。".to_string())),
        }
    } else {
        input_key
    };

    probe_provider(&base_url, &model, &resolved_key).await?;

    vault::save_provider_api_key(&preset, &resolved_key)?;

    let cfg = update_config(data_dir, |cfg| {
        cfg.provider = ProviderConfig {
            preset: preset.clone(),
            base_url: base_url.clone(),
            model: model.clone(),
            reasoning_effort: input.reasoning_effort,
        };
        cfg.provider_profiles.insert(
            preset.clone(),
            ProviderProfile {
                base_url: base_url.clone(),
                model: model.clone(),
            },
        );
    })?;
    Ok(cfg.provider)
}

/// 动态拉取服务商模型列表：`GET <base_url>/models`，超时 8 秒。
pub async fn list_provider_models(
    base_url: &str,
    api_key: &str,
) -> Result<Vec<String>, StorageError> {
    fetch_models_with_timeout(base_url, api_key, MODELS_TIMEOUT).await
}

async fn fetch_models_with_timeout(
    base_url: &str,
    api_key: &str,
    timeout: Duration,
) -> Result<Vec<String>, StorageError> {
    let base = normalize_base_url(base_url);
    if base.is_empty() {
        return Err(StorageError::Provider("请先填写服务地址。".to_string()));
    }
    let url = format!("{base}/models");
    let (status, body) = tokio::time::timeout(timeout, async {
        let response = crate::shared_llm_client()
            .get(&url)
            .header(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {}", api_key.trim()),
            )
            .send()
            .await
            .map_err(map_reqwest)?;
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        Ok::<(u16, String), StorageError>((status, body))
    })
    .await
    .map_err(|_| {
        StorageError::Provider("连接超时了，请检查网络或服务地址后重试。".to_string())
    })??;
    if !(200..300).contains(&status) {
        return Err(status_error(status, &body));
    }
    let value: serde_json::Value = serde_json::from_str(&body).map_err(|_| {
        StorageError::Provider("模型列表返回的格式没有看懂，请稍后再试。".to_string())
    })?;
    let mut models: Vec<String> = value
        .get("data")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("id").and_then(serde_json::Value::as_str))
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    models.sort();
    models.dedup();
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_server(status: u16) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let body = "{\"ok\":false}";
                let response = format!(
                    "HTTP/1.1 {status} MOCK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        format!("http://{addr}")
    }

    async fn spawn_mock_body_server(status: u16, body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let response = format!(
                    "HTTP/1.1 {status} MOCK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        format!("http://{addr}")
    }

    async fn spawn_max_tokens_rejecting_server(
    ) -> (String, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            for attempt in 0..2 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = vec![0u8; 8192];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                tx.send(String::from_utf8_lossy(&buf[..n]).to_string()).ok();
                let (status, body) = if attempt == 0 {
                    (
                        "400 Bad Request",
                        "{\"error\":{\"message\":\"Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.\"}}",
                    )
                } else {
                    ("200 OK", "{\"choices\":[]}")
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        (format!("http://{addr}"), rx)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn probe_retries_with_max_completion_tokens_when_max_tokens_is_rejected() {
        let (base, mut rx) = spawn_max_tokens_rejecting_server().await;
        let ok = probe_provider(&base, "gpt-6-luna", "sk-test").await;
        assert!(
            ok.is_ok(),
            "改用 max_completion_tokens 后应当通过: {:?}",
            ok
        );

        let first = rx.recv().await.unwrap();
        let second = rx.recv().await.unwrap();
        assert!(first.contains("\"max_tokens\":1"), "{first}");
        assert!(!first.contains("max_completion_tokens"), "{first}");
        assert!(second.contains("\"max_completion_tokens\":1"), "{second}");
        assert!(!second.contains("\"max_tokens\""), "{second}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn probe_surfaces_upstream_error_message_on_400() {
        let base =
            spawn_mock_body_server(400, "{\"error\":{\"message\":\"model not found: gpt-x\"}}")
                .await;
        let err = probe_provider(&base, "gpt-x", "sk-test")
            .await
            .expect_err("400 不应通过");
        let StorageError::Provider(text) = err else {
            panic!("应映射为 StorageError::Provider，实际: {err:?}");
        };
        assert!(text.contains("400"), "{text}");
        assert!(text.contains("model not found: gpt-x"), "{text}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn probe_provider_accepts_200_and_maps_error_statuses_to_chinese_messages() {
        let ok_base = spawn_mock_server(200).await;
        let ok = probe_provider(&ok_base, "mock-model", "sk-test").await;
        assert!(ok.is_ok(), "200 应当通过: {:?}", ok);

        let cases: [(u16, &str); 3] = [
            (401, "访问密钥无效或没有权限"),
            (404, "服务地址或模型名称可能填错了"),
            (500, "服务暂时没有正常响应（500）"),
        ];
        for (code, expected) in cases {
            let base = spawn_mock_server(code).await;
            let err = probe_provider(&base, "mock-model", "sk-test")
                .await
                .expect_err("非 2xx 不应通过");
            let StorageError::Provider(text) = err else {
                panic!("应映射为 StorageError::Provider，实际: {err:?}");
            };
            assert!(
                text.contains(expected),
                "状态 {code} 的报错应包含「{expected}」，实际: {text}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn list_provider_models_parses_dedupes_and_sorts_ids() {
        let base = spawn_mock_body_server(
            200,
            r#"{"object":"list","data":[{"id":"qwen-max"},{"id":"deepseek-chat"},{"id":"  qwen-max  "},{"id":"deepseek-reasoner"},{"id":""},{"id":"   "},{"name":"no-id"},{"id":"deepseek-chat"}]}"#,
        )
        .await;
        let models = list_provider_models(&base, "sk-test").await.unwrap();
        assert_eq!(
            models,
            vec![
                "deepseek-chat".to_string(),
                "deepseek-reasoner".to_string(),
                "qwen-max".to_string(),
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn list_provider_models_returns_error_on_non_2xx() {
        let base = spawn_mock_body_server(401, r#"{"error":{"message":"invalid api key"}}"#).await;
        let err = list_provider_models(&base, "sk-test")
            .await
            .expect_err("非 2xx 必须返回错误");
        let StorageError::Provider(text) = err else {
            panic!("应映射为 StorageError::Provider，实际: {err:?}");
        };
        assert!(text.contains("访问密钥无效"), "{text}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn list_provider_models_times_out_when_server_never_responds() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
        let base = format!("http://{addr}");
        // 用短超时验证超时分支，公开入口固定为 8 秒。
        let err = fetch_models_with_timeout(&base, "sk-test", Duration::from_millis(150))
            .await
            .expect_err("服务端不响应必须超时报错");
        let StorageError::Provider(text) = err else {
            panic!("应映射为 StorageError::Provider，实际: {err:?}");
        };
        assert!(text.contains("连接超时"), "{text}");
    }
}
