use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use uare_storage::ReasoningEffort;

use crate::sanitizer::{StreamPiece, StreamSanitizer};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorAction {
    Retry,
    CheckKey,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ErrorGraceful {
    pub message: String,
    pub action: ErrorAction,
}

impl ErrorGraceful {
    fn network() -> Self {
        Self {
            message: "暂时没连上模型服务器，请检查网络或代理后再试".to_string(),
            action: ErrorAction::Retry,
        }
    }

    fn busy() -> Self {
        Self {
            message: "模型服务现在有点忙，或账户余额不足，稍等几秒再试".to_string(),
            action: ErrorAction::Retry,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineEvent {
    Thinking,
    Typing,
    Delta(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub messages: Vec<ChatMessage>,
    pub reasoning_effort: ReasoningEffort,
    pub cancel: CancellationToken,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamOutcome {
    pub content: String,
    pub saw_thinking: bool,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamError {
    pub graceful: ErrorGraceful,
    pub partial: String,
}

impl From<ErrorGraceful> for StreamError {
    fn from(graceful: ErrorGraceful) -> Self {
        Self {
            graceful,
            partial: String::new(),
        }
    }
}

fn effort_param(effort: ReasoningEffort) -> Option<&'static str> {
    match effort {
        ReasoningEffort::None => None,
        ReasoningEffort::Low => Some("low"),
        ReasoningEffort::Medium => Some("medium"),
        ReasoningEffort::High => Some("high"),
    }
}

fn build_body(req: &ChatRequest, effort: Option<&str>) -> Value {
    let mut body = json!({
        "model": req.model,
        "messages": req.messages,
        "stream": true,
    });
    if let Some(value) = effort {
        body["reasoning_effort"] = json!(value);
    }
    body
}

fn status_error(status: StatusCode) -> ErrorGraceful {
    match status.as_u16() {
        401 | 403 => ErrorGraceful {
            message: "密钥好像不太对或已失效，请检查模型连接".to_string(),
            action: ErrorAction::CheckKey,
        },
        429 => ErrorGraceful::busy(),
        400 => ErrorGraceful {
            message: "模型服务没有接受这次请求，请稍后在设置里检查模型和思考深度后再试".to_string(),
            action: ErrorAction::Retry,
        },
        404 => ErrorGraceful {
            message: "服务地址或模型名称可能不对，请到设置里核对后再试".to_string(),
            action: ErrorAction::CheckKey,
        },
        500..=599 => ErrorGraceful {
            message: "模型服务暂时出了点状况，稍等几秒再试".to_string(),
            action: ErrorAction::Retry,
        },
        _ => ErrorGraceful {
            message: "模型服务暂时没有正常响应，请稍后再试".to_string(),
            action: ErrorAction::Retry,
        },
    }
}

fn map_reqwest_error(err: &reqwest::Error) -> ErrorGraceful {
    if err.is_timeout() || err.is_connect() {
        return ErrorGraceful::network();
    }
    let text = err.to_string().to_ascii_lowercase();
    if text.contains("tls")
        || text.contains("certificate")
        || text.contains("handshake")
        || text.contains("connection")
        || text.contains("closed")
        || text.contains("reset")
    {
        return ErrorGraceful::network();
    }
    ErrorGraceful {
        message: "连接模型服务时出了点问题，请稍后再试".to_string(),
        action: ErrorAction::Retry,
    }
}

async fn send_once(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    body: &Value,
    cancel: &CancellationToken,
) -> Result<Option<reqwest::Response>, ErrorGraceful> {
    let fut = client
        .post(url)
        .header(AUTHORIZATION, format!("Bearer {}", api_key.trim()))
        .header(ACCEPT, "text/event-stream")
        .header(CONTENT_TYPE, "application/json")
        .json(body)
        .send();
    tokio::select! {
        _ = cancel.cancelled() => Ok(None),
        res = tokio::time::timeout(Duration::from_secs(60), fut) => {
            match res {
                Err(_) => Err(ErrorGraceful::network()),
                Ok(Err(err)) => Err(map_reqwest_error(&err)),
                Ok(Ok(response)) => Ok(Some(response)),
            }
        }
    }
}

struct StreamState {
    sanitizer: StreamSanitizer,
    clean: String,
    thinking_emitted: bool,
    typing_emitted: bool,
    failure: Option<ErrorGraceful>,
}

impl StreamState {
    fn new() -> Self {
        Self {
            sanitizer: StreamSanitizer::new(),
            clean: String::new(),
            thinking_emitted: false,
            typing_emitted: false,
            failure: None,
        }
    }

    fn emit_pieces<F: FnMut(EngineEvent)>(&mut self, pieces: Vec<StreamPiece>, on_event: &mut F) {
        for piece in pieces {
            match piece {
                StreamPiece::Thinking => {
                    if !self.thinking_emitted {
                        self.thinking_emitted = true;
                        on_event(EngineEvent::Thinking);
                    }
                }
                StreamPiece::Text(text) => {
                    if text.is_empty() {
                        continue;
                    }
                    if !self.typing_emitted {
                        self.typing_emitted = true;
                        on_event(EngineEvent::Typing);
                    }
                    self.clean.push_str(&text);
                    on_event(EngineEvent::Delta(text));
                }
            }
        }
    }

    fn handle_data_line<F: FnMut(EngineEvent)>(&mut self, data: &str, on_event: &mut F) -> bool {
        let data = data.trim();
        if data.is_empty() {
            return false;
        }
        if data == "[DONE]" {
            return true;
        }
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            return false;
        };
        if value.get("error").is_some() {
            self.failure = Some(ErrorGraceful {
                message: "模型服务返回了一个错误，请稍后再试".to_string(),
                action: ErrorAction::Retry,
            });
            return true;
        }
        let Some(delta) = value.pointer("/choices/0/delta") else {
            return false;
        };
        if let Some(reasoning) = delta.get("reasoning_content").and_then(Value::as_str) {
            let pieces = self.sanitizer.push_reasoning(reasoning);
            self.emit_pieces(pieces, on_event);
        }
        if let Some(content) = delta.get("content").and_then(Value::as_str) {
            let pieces = self.sanitizer.push_content(content);
            self.emit_pieces(pieces, on_event);
        }
        false
    }
}

pub async fn stream_chat<F>(
    req: ChatRequest,
    on_event: &mut F,
) -> Result<StreamOutcome, StreamError>
where
    F: FnMut(EngineEvent),
{
    let url = uare_storage::chat_completions_url(&req.base_url);
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| StreamError::from(ErrorGraceful::network()))?;

    let effort = effort_param(req.reasoning_effort);
    let initial_body = build_body(&req, effort);
    let mut response =
        match send_once(&client, &url, &req.api_key, &initial_body, &req.cancel).await? {
            Some(response) => response,
            None => {
                return Ok(StreamOutcome {
                    content: String::new(),
                    saw_thinking: false,
                    cancelled: true,
                })
            }
        };

    if response.status().as_u16() == 400 && effort.is_some() {
        let retry_body = build_body(&req, None);
        response = match send_once(&client, &url, &req.api_key, &retry_body, &req.cancel).await? {
            Some(response) => response,
            None => {
                return Ok(StreamOutcome {
                    content: String::new(),
                    saw_thinking: false,
                    cancelled: true,
                })
            }
        };
    }

    if !response.status().is_success() {
        return Err(StreamError::from(status_error(response.status())));
    }

    let mut state = StreamState::new();
    let mut raw: Vec<u8> = Vec::new();
    let mut stream = response.bytes_stream();
    let mut cancelled = false;
    let mut done = false;

    while !done {
        let next = tokio::select! {
            _ = req.cancel.cancelled() => {
                cancelled = true;
                break;
            }
            item = tokio::time::timeout(Duration::from_secs(90), stream.next()) => item,
        };
        let chunk = match next {
            Err(_) => {
                return Err(StreamError {
                    graceful: ErrorGraceful::network(),
                    partial: state.clean,
                })
            }
            Ok(None) => break,
            Ok(Some(Err(err))) => {
                return Err(StreamError {
                    graceful: map_reqwest_error(&err),
                    partial: state.clean,
                })
            }
            Ok(Some(Ok(bytes))) => bytes,
        };
        raw.extend_from_slice(&chunk);
        while let Some(pos) = raw.iter().position(|b| *b == b'\n') {
            let line_bytes: Vec<u8> = raw.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes[..line_bytes.len() - 1]);
            let line = line.trim_end_matches('\r');
            if let Some(payload) = line.strip_prefix("data:") {
                if state.handle_data_line(payload.trim_start(), on_event) {
                    done = true;
                    break;
                }
            }
        }
        if state.failure.is_some() {
            break;
        }
    }

    if let Some(graceful) = state.failure.take() {
        return Err(StreamError {
            graceful,
            partial: state.clean,
        });
    }

    if cancelled {
        state.sanitizer.abort();
    } else {
        let pieces = state.sanitizer.finish();
        state.emit_pieces(pieces, on_event);
    }

    Ok(StreamOutcome {
        content: state.clean,
        saw_thinking: state.thinking_emitted,
        cancelled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    async fn read_request(sock: &mut TcpStream) -> Option<String> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = sock.read(&mut tmp).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
            let Some(pos) = find_subslice(&buf, b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&buf[..pos]).to_string();
            let length = head
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    if key.eq_ignore_ascii_case("content-length") {
                        value.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            let start = pos + 4;
            while buf.len() < start + length {
                let n = sock.read(&mut tmp).await.ok()?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            return Some(
                String::from_utf8_lossy(&buf[start..(start + length).min(buf.len())]).to_string(),
            );
        }
    }

    async fn spawn_mock<F>(handler: F) -> (String, Arc<Mutex<Vec<String>>>)
    where
        F: Fn(usize, &str) -> Vec<u8> + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = seen.clone();
        tokio::spawn(async move {
            let counter = AtomicUsize::new(0);
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let Some(body) = read_request(&mut sock).await else {
                    continue;
                };
                let idx = counter.fetch_add(1, Ordering::SeqCst);
                seen_clone.lock().unwrap().push(body.clone());
                let response = handler(idx, &body);
                let _ = sock.write_all(&response).await;
                let _ = sock.flush().await;
                let _ = sock.shutdown().await;
            }
        });
        (format!("http://{addr}"), seen)
    }

    fn sse_ok(chunks: &[&str]) -> Vec<u8> {
        let mut out = String::from(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        );
        for chunk in chunks {
            out.push_str(chunk);
        }
        out.into_bytes()
    }

    fn plain(status: u16, body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status} ERROR\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn request(base_url: &str, effort: ReasoningEffort) -> ChatRequest {
        ChatRequest {
            base_url: base_url.to_string(),
            model: "test-model".to_string(),
            api_key: "sk-test".to_string(),
            messages: vec![ChatMessage {
                role: "user".to_string(),
                content: "你好".to_string(),
            }],
            reasoning_effort: effort,
            cancel: CancellationToken::new(),
        }
    }

    #[tokio::test]
    async fn hides_reasoning_fields_and_split_think_tags() {
        let (url, _seen) = spawn_mock(|_, _| {
            sse_ok(&[
                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"先在心里想想\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"<thi\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"nk>秘密推理</think>你好\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"，世界\"}}]}\n\n",
                "data: [DONE]\n\n",
            ])
        })
        .await;
        let mut events = Vec::new();
        let outcome = stream_chat(request(&url, ReasoningEffort::Low), &mut |event| {
            events.push(event)
        })
        .await
        .unwrap();
        assert_eq!(outcome.content, "你好，世界");
        assert!(outcome.saw_thinking);
        assert!(!outcome.cancelled);
        assert_eq!(events[0], EngineEvent::Thinking);
        assert_eq!(events[1], EngineEvent::Typing);
        let joined = format!("{events:?}{}", outcome.content);
        assert!(!joined.contains("秘密推理"));
        assert!(!joined.contains("先在心里想想"));
        assert!(!joined.contains("<think>"));
    }

    #[tokio::test]
    async fn retries_once_without_reasoning_effort_on_400_and_never_sends_temperature() {
        let (url, seen) = spawn_mock(|_, body| {
            if body.contains("reasoning_effort") {
                plain(
                    400,
                    "{\"error\":{\"message\":\"unknown field reasoning_effort\"}}",
                )
            } else {
                sse_ok(&[
                    "data: {\"choices\":[{\"delta\":{\"content\":\"降级成功\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ])
            }
        })
        .await;
        let mut events = Vec::new();
        let outcome = stream_chat(request(&url, ReasoningEffort::High), &mut |event| {
            events.push(event)
        })
        .await
        .unwrap();
        assert_eq!(outcome.content, "降级成功");
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].contains("\"reasoning_effort\":\"high\""));
        assert!(!bodies[1].contains("reasoning_effort"));
        assert!(bodies.iter().all(|b| !b.contains("temperature")));
    }

    #[tokio::test]
    async fn none_effort_omits_reasoning_effort_on_first_request() {
        let (url, seen) = spawn_mock(|_, _| {
            sse_ok(&[
                "data: {\"choices\":[{\"delta\":{\"content\":\"好\"}}]}\n\n",
                "data: [DONE]\n\n",
            ])
        })
        .await;
        let outcome = stream_chat(request(&url, ReasoningEffort::None), &mut |_| {})
            .await
            .unwrap();
        assert_eq!(outcome.content, "好");
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 1);
        assert!(!bodies[0].contains("reasoning_effort"));
        assert!(!bodies[0].contains("temperature"));
    }

    #[tokio::test]
    async fn maps_auth_and_rate_limit_to_gentle_messages() {
        let (url_401, _) = spawn_mock(|_, _| plain(401, "{\"error\":\"unauthorized\"}")).await;
        let err = stream_chat(request(&url_401, ReasoningEffort::Low), &mut |_| {})
            .await
            .unwrap_err();
        assert_eq!(err.graceful.action, ErrorAction::CheckKey);
        assert_eq!(
            err.graceful.message,
            "密钥好像不太对或已失效，请检查模型连接"
        );
        assert!(!err.graceful.message.contains("401"));

        let (url_429, _) = spawn_mock(|_, _| plain(429, "{\"error\":\"rate limited\"}")).await;
        let err = stream_chat(request(&url_429, ReasoningEffort::Low), &mut |_| {})
            .await
            .unwrap_err();
        assert_eq!(err.graceful.action, ErrorAction::Retry);
        assert_eq!(
            err.graceful.message,
            "模型服务现在有点忙，或账户余额不足，稍等几秒再试"
        );
    }

    #[tokio::test]
    async fn cancel_keeps_partial_clean_text_and_drops_pending_tag() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let _ = read_request(&mut sock).await;
            let head =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            let first = "data: {\"choices\":[{\"delta\":{\"content\":\"部分正文\"}}]}\n\n";
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(first.as_bytes()).await;
            let _ = sock.flush().await;
            tokio::time::sleep(Duration::from_secs(3)).await;
            let _ = sock
                .write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"<thi\"}}]}\n\n")
                .await;
        });
        let req = request(&format!("http://{addr}"), ReasoningEffort::Low);
        let token = req.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            token.cancel();
        });
        let mut events = Vec::new();
        let outcome = stream_chat(req, &mut |event| events.push(event))
            .await
            .unwrap();
        assert!(outcome.cancelled);
        assert_eq!(outcome.content, "部分正文");
        assert_eq!(
            events,
            vec![
                EngineEvent::Typing,
                EngineEvent::Delta("部分正文".to_string())
            ]
        );
    }
}
