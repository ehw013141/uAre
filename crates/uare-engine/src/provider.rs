//! 模型服务连通探针与凭据保存（原 uare-storage/src/lib.rs 迁入）。
//! 仅 2xx 才写入凭据与 config.toml；失败一律映射为大白话中文错误且零写入。

use std::path::Path;
use std::time::Duration;

use uare_storage::{
    chat_completions_url, normalize_base_url, update_config, vault, ProviderConfig, ProviderInput,
    StorageError,
};

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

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

pub async fn probe_provider(
    base_url: &str,
    model: &str,
    api_key: &str,
) -> Result<(), StorageError> {
    let url = chat_completions_url(base_url);
    let body = serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 1
    });

    let request = crate::shared_llm_client()
        .post(&url)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", api_key.trim()),
        )
        .json(&body)
        .send();

    let response = tokio::time::timeout(PROBE_TIMEOUT, request)
        .await
        .map_err(|_| {
            StorageError::Provider("连接超时了，请检查网络或服务地址后重试。".to_string())
        })?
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
}
