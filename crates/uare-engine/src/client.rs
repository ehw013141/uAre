use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use uare_storage::{EngineConfig, ReasoningEffort};

use crate::breaker::CircuitBreaker;
use crate::budget::{
    estimate_request_tokens, estimate_text_tokens, fold_old_tool_outputs, history_len_in_window,
    window_messages, KEEP_RECENT_TOOL_RESULTS,
};
use crate::sanitizer::{StreamPiece, StreamSanitizer};
use crate::shared_llm_client;
use crate::tools::tool_definitions;

const TOOL_RESULT_MAX_CHARS: usize = 12_000;
const MAX_PARALLEL_READ_WAVE: usize = 4;
const WRAP_UP_PROMPT: &str = "本轮工具调用已停止，不要再调用任何工具。请立刻用自然语言向用户汇报：1. 你已经尝试过的动作；2. 当前卡住的真实原因或报错；3. 下一步请用户拍板的选项。";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolCallRequest {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolExecutionResult {
    pub tool_name: String,
    pub target_path: String,
    pub status: String,
    pub summary: String,
    pub detail_text: Option<String>,
    pub content: String,
}

pub trait ToolExecutor: Send + Sync {
    /// 只读且无需审批的工具返回 true，同轮波次内可并发执行。
    fn is_parallel_safe(&self, _name: &str) -> bool {
        false
    }

    fn execute<'a>(
        &'a self,
        call: ToolCallRequest,
    ) -> Pin<Box<dyn Future<Output = ToolExecutionResult> + Send + 'a>>;
}

pub struct ToolBridge(pub Arc<dyn ToolExecutor>);

impl Clone for ToolBridge {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl std::fmt::Debug for ToolBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ToolBridge")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorAction {
    Retry,
    CheckKey,
    OpenProviderSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ErrorGraceful {
    pub message: String,
    pub action: ErrorAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

pub const VISION_UNSUPPORTED_CODE: &str = "vision_unsupported";
pub const VISION_UNSUPPORTED_MESSAGE: &str =
    "当前选的模型还不会看图片，换一个支持看图的模型就能识别这张截图啦";

impl ErrorGraceful {
    fn network() -> Self {
        Self {
            message: "暂时没连上模型服务器，请检查网络或代理后再试".to_string(),
            action: ErrorAction::Retry,
            code: None,
        }
    }

    fn busy() -> Self {
        Self {
            message: "模型服务现在有点忙，或账户余额不足，稍等几秒再试".to_string(),
            action: ErrorAction::Retry,
            code: None,
        }
    }

    fn vision_unsupported() -> Self {
        Self {
            message: VISION_UNSUPPORTED_MESSAGE.to_string(),
            action: ErrorAction::OpenProviderSettings,
            code: Some(VISION_UNSUPPORTED_CODE.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineEvent {
    Thinking,
    Typing,
    Delta(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct MessageAttachment {
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub extracted_text: Option<String>,
    #[serde(default)]
    pub image_base64: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<MessageAttachment>,
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub messages: Vec<ChatMessage>,
    pub reasoning_effort: ReasoningEffort,
    pub cancel: CancellationToken,
    pub tools: Option<ToolBridge>,
    pub engine: EngineConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamOutcome {
    pub content: String,
    pub saw_thinking: bool,
    pub cancelled: bool,
    pub usage: TokenUsage,
}

/// 一次流式会话累计的用量：精确值来自上游 `usage` 字段，缺失时按字数估算兜底。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cached_tokens: i64,
    pub requests: i64,
    pub estimated_requests: i64,
}

/// 从任意 OpenAI 兼容响应（流式末包或非流式 JSON）解析 `(prompt, completion, cached)`。
/// 仅当 `prompt > 0 || completion > 0` 时返回 `Some`；`cached` 钳位到 `0..=prompt`。
pub fn parse_usage_json(value: &Value) -> Option<(i64, i64, i64)> {
    let usage = value.get("usage")?;
    let prompt = usage
        .get("prompt_tokens")
        .and_then(Value::as_i64)
        .or_else(|| usage.get("input_tokens").and_then(Value::as_i64))
        .unwrap_or(0)
        .max(0);
    let completion = usage
        .get("completion_tokens")
        .and_then(Value::as_i64)
        .or_else(|| usage.get("output_tokens").and_then(Value::as_i64))
        .unwrap_or(0)
        .max(0);
    if prompt <= 0 && completion <= 0 {
        return None;
    }
    const CACHED_PATHS: [&str; 3] = [
        "/usage/prompt_tokens_details/cached_tokens",
        "/usage/prompt_cache_hit_tokens",
        "/usage/cache_read_input_tokens",
    ];
    let cached = CACHED_PATHS
        .iter()
        .find_map(|path| value.pointer(path).and_then(Value::as_i64))
        .unwrap_or(0)
        .clamp(0, prompt);
    Some((prompt, completion, cached))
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

fn build_messages(messages: &[ChatMessage]) -> Vec<Value> {
    let active_users = crate::budget::recent_user_indices(messages, |msg| msg.role == "user");

    messages
        .iter()
        .enumerate()
        .map(|(idx, msg)| {
            if msg.attachments.is_empty() || msg.role != "user" {
                return json!({"role": msg.role, "content": msg.content});
            }
            let mut text = msg.content.clone();
            let mut image_parts: Vec<Value> = Vec::new();
            for item in &msg.attachments {
                match item.kind.as_str() {
                    "image" => {
                        if active_users.contains(&idx) {
                            if let Some(b64) = item.image_base64.as_deref() {
                                let mime = if item.mime_type.is_empty() {
                                    "image/jpeg"
                                } else {
                                    item.mime_type.as_str()
                                };
                                image_parts.push(json!({
                                    "type": "image_url",
                                    "image_url": {"url": format!("data:{mime};base64,{b64}")}
                                }));
                                continue;
                            }
                        }
                        if !text.is_empty() {
                            text.push_str("\n");
                        }
                        text.push_str(&format!("[曾发送图片：{}]", item.name));
                    }
                    _ => {
                        if let Some(extracted) = item.extracted_text.as_deref() {
                            if !extracted.trim().is_empty() {
                                if !text.is_empty() {
                                    text.push_str("\n\n");
                                }
                                text.push_str(&format!("[附件：{}]\n{}", item.name, extracted));
                            }
                        }
                    }
                }
            }
            if image_parts.is_empty() {
                json!({"role": msg.role, "content": text})
            } else {
                let mut parts = Vec::new();
                if !text.is_empty() {
                    parts.push(json!({"type": "text", "text": text}));
                }
                parts.extend(image_parts);
                json!({"role": msg.role, "content": parts})
            }
        })
        .collect()
}

fn body_has_image_url(body: &Value) -> bool {
    body.get("messages")
        .and_then(Value::as_array)
        .map(|items| {
            items.iter().any(|message| {
                message
                    .get("content")
                    .and_then(Value::as_array)
                    .map(|parts| {
                        parts.iter().any(|part| {
                            part.get("type").and_then(Value::as_str) == Some("image_url")
                        })
                    })
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

fn vision_rejection(body_text: &str) -> bool {
    let lower = body_text.to_ascii_lowercase();
    if lower.contains("image_url")
        || lower.contains("vision")
        || lower.contains("multimodal")
        || lower.contains("does not support image")
        || lower.contains("expected a string")
        || lower.contains("invalid type: sequence")
    {
        return true;
    }
    lower.contains("unknown variant") && lower.contains("image")
}

fn build_body(
    req: &ChatRequest,
    messages: &[ChatMessage],
    effort: Option<&str>,
    tools: bool,
    extra: &[Value],
    include_usage: bool,
) -> Value {
    let mut messages = build_messages(messages);
    messages.extend(extra.iter().cloned());
    let mut body = json!({
        "model": req.model,
        "messages": messages,
        "stream": true,
    });
    if let Some(value) = effort {
        body["reasoning_effort"] = json!(value);
    }
    if tools && req.tools.is_some() {
        body["tools"] = json!(tool_definitions());
    }
    if include_usage {
        body["stream_options"] = json!({"include_usage": true});
    }
    body
}

fn context_length_rejection(body_text: &str) -> bool {
    let lower = body_text.to_ascii_lowercase();
    [
        "context_length",
        "maximum context",
        "too many tokens",
        "token limit",
        "context window",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn tools_rejection(body_text: &str) -> bool {
    let lower = body_text.to_ascii_lowercase();
    let mentions_tools = lower.contains("tools")
        || lower.contains("tool_choice")
        || lower.contains("function calling")
        || lower.contains("function_call");
    let rejects = lower.contains("not support")
        || lower.contains("unsupported")
        || lower.contains("unknown")
        || lower.contains("unrecognized")
        || lower.contains("invalid")
        || lower.contains("not allowed");
    mentions_tools && rejects
}

fn truncate_tool_content(content: &str) -> String {
    if content.chars().count() <= TOOL_RESULT_MAX_CHARS {
        return content.to_string();
    }
    let mut out: String = content.chars().take(TOOL_RESULT_MAX_CHARS).collect();
    out.push_str("\n（内容过长，已截断）");
    out
}

fn status_error(status: StatusCode) -> ErrorGraceful {
    match status.as_u16() {
        401 | 403 => ErrorGraceful {
            message: "密钥好像不太对或已失效，请检查模型连接".to_string(),
            action: ErrorAction::CheckKey,
            code: None,
        },
        429 => ErrorGraceful::busy(),
        400 | 422 => ErrorGraceful {
            message: "模型服务没有接受这次请求，请稍后在设置里检查模型和思考深度后再试".to_string(),
            action: ErrorAction::Retry,
            code: None,
        },
        404 => ErrorGraceful {
            message: "服务地址或模型名称可能不对，请到设置里核对后再试".to_string(),
            action: ErrorAction::CheckKey,
            code: None,
        },
        500..=599 => ErrorGraceful {
            message: "模型服务暂时出了点状况，稍等几秒再试".to_string(),
            action: ErrorAction::Retry,
            code: None,
        },
        _ => ErrorGraceful {
            message: "模型服务暂时没有正常响应，请稍后再试".to_string(),
            action: ErrorAction::Retry,
            code: None,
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
        code: None,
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

#[derive(Default, Clone)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

struct StreamState {
    sanitizer: StreamSanitizer,
    clean: String,
    thinking_emitted: bool,
    typing_emitted: bool,
    failure: Option<ErrorGraceful>,
    tool_calls: Vec<PartialToolCall>,
    finish_reason: Option<String>,
    usage: Option<(i64, i64, i64)>,
}

impl StreamState {
    fn new() -> Self {
        Self {
            sanitizer: StreamSanitizer::new(),
            clean: String::new(),
            thinking_emitted: false,
            typing_emitted: false,
            failure: None,
            tool_calls: Vec::new(),
            finish_reason: None,
            usage: None,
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
                code: None,
            });
            return true;
        }
        // OpenAI 流式末包为 `"choices": []` 且只带 `usage`，必须先于 delta 检查解析。
        if let Some((prompt, completion, cached)) = parse_usage_json(&value) {
            self.usage = Some((prompt, completion, cached));
        }
        if let Some(reason) = value
            .pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
        {
            self.finish_reason = Some(reason.to_string());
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
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for item in calls {
                let idx = item.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                while self.tool_calls.len() <= idx {
                    self.tool_calls.push(PartialToolCall::default());
                }
                let slot = &mut self.tool_calls[idx];
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    if !id.is_empty() {
                        slot.id = id.to_string();
                    }
                }
                if let Some(function) = item.get("function") {
                    if let Some(name) = function.get("name").and_then(Value::as_str) {
                        slot.name.push_str(name);
                    }
                    if let Some(arguments) = function.get("arguments").and_then(Value::as_str) {
                        slot.arguments.push_str(arguments);
                    }
                }
            }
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
    let client = shared_llm_client();

    let effort = effort_param(req.reasoning_effort);
    let mut effort_active = effort;
    let mut tools_active = req.tools.is_some();
    let mut include_usage = true;
    let mut extra: Vec<Value> = Vec::new();
    let max_steps = req.engine.max_tool_steps.max(1);
    let mut breaker = CircuitBreaker::new(req.engine.circuit_breaker_limit);
    let mut history_cap: Option<usize> = None;
    let mut steps = 0usize;
    let mut full_content = String::new();
    let mut saw_thinking = false;
    let mut total_usage = TokenUsage::default();

    let cancelled_outcome =
        |content: String, saw_thinking: bool, usage: TokenUsage| StreamOutcome {
            content,
            saw_thinking,
            cancelled: true,
            usage,
        };

    loop {
        let windowed = window_messages(
            &req.messages,
            &extra,
            req.engine.max_context_tokens,
            history_cap,
        );
        let history_kept = history_len_in_window(&windowed);
        let over_budget =
            estimate_request_tokens(&windowed, &extra) > req.engine.max_context_tokens;
        let mut turn_extra = if over_budget {
            fold_old_tool_outputs(&extra, KEEP_RECENT_TOOL_RESULTS)
        } else {
            extra.clone()
        };
        let body = build_body(
            &req,
            &windowed,
            effort_active,
            tools_active,
            &turn_extra,
            include_usage,
        );
        let mut has_image_url = body_has_image_url(&body);
        let mut response = match send_once(client, &url, &req.api_key, &body, &req.cancel).await? {
            Some(response) => response,
            None => return Ok(cancelled_outcome(full_content, saw_thinking, total_usage)),
        };
        let mut retried_without_effort = false;
        let mut retried_half_history = false;
        let mut retried_folded_tools = false;

        loop {
            let status = response.status();
            if status.is_success() {
                break;
            }
            let code = status.as_u16();
            if code == 400 || code == 422 {
                let body_text = response.text().await.unwrap_or_default();
                if has_image_url && vision_rejection(&body_text) {
                    return Err(StreamError::from(ErrorGraceful::vision_unsupported()));
                }
                // 上游不认 stream_options / include_usage 时立即摘掉重试，后续工具步也不再携带。
                if include_usage
                    && (body_text.to_ascii_lowercase().contains("stream_options")
                        || body_text.to_ascii_lowercase().contains("include_usage"))
                {
                    include_usage = false;
                    let retry_body = build_body(
                        &req,
                        &windowed,
                        effort_active,
                        tools_active,
                        &turn_extra,
                        false,
                    );
                    response = match send_once(client, &url, &req.api_key, &retry_body, &req.cancel)
                        .await?
                    {
                        Some(response) => response,
                        None => {
                            return Ok(cancelled_outcome(full_content, saw_thinking, total_usage))
                        }
                    };
                    continue;
                }
                if tools_active && tools_rejection(&body_text) {
                    tools_active = false;
                    let retry_body = build_body(
                        &req,
                        &windowed,
                        effort_active,
                        false,
                        &turn_extra,
                        include_usage,
                    );
                    response = match send_once(client, &url, &req.api_key, &retry_body, &req.cancel)
                        .await?
                    {
                        Some(response) => response,
                        None => {
                            return Ok(cancelled_outcome(full_content, saw_thinking, total_usage))
                        }
                    };
                    continue;
                }
                if !retried_half_history && history_kept > 0 && context_length_rejection(&body_text)
                {
                    retried_half_history = true;
                    history_cap = Some(history_kept / 2);
                    let retry_window = window_messages(
                        &req.messages,
                        &extra,
                        req.engine.max_context_tokens,
                        history_cap,
                    );
                    let retry_extra = if history_cap == Some(0) {
                        let folded = fold_old_tool_outputs(&extra, KEEP_RECENT_TOOL_RESULTS);
                        turn_extra = folded.clone();
                        retried_folded_tools = true;
                        folded
                    } else {
                        turn_extra.clone()
                    };
                    let retry_body = build_body(
                        &req,
                        &retry_window,
                        effort_active,
                        tools_active,
                        &retry_extra,
                        include_usage,
                    );
                    has_image_url = body_has_image_url(&retry_body);
                    response = match send_once(client, &url, &req.api_key, &retry_body, &req.cancel)
                        .await?
                    {
                        Some(response) => response,
                        None => {
                            return Ok(cancelled_outcome(full_content, saw_thinking, total_usage))
                        }
                    };
                    continue;
                }
                if !retried_folded_tools && context_length_rejection(&body_text) {
                    let folded = fold_old_tool_outputs(&extra, KEEP_RECENT_TOOL_RESULTS);
                    let retry_window = window_messages(
                        &req.messages,
                        &extra,
                        req.engine.max_context_tokens,
                        history_cap,
                    );
                    let before = estimate_request_tokens(&retry_window, &turn_extra);
                    let after = estimate_request_tokens(&retry_window, &folded);
                    if after < before {
                        retried_folded_tools = true;
                        turn_extra = folded;
                        let retry_body = build_body(
                            &req,
                            &retry_window,
                            effort_active,
                            tools_active,
                            &turn_extra,
                            include_usage,
                        );
                        has_image_url = body_has_image_url(&retry_body);
                        response =
                            match send_once(client, &url, &req.api_key, &retry_body, &req.cancel)
                                .await?
                            {
                                Some(response) => response,
                                None => {
                                    return Ok(cancelled_outcome(
                                        full_content,
                                        saw_thinking,
                                        total_usage,
                                    ))
                                }
                            };
                        continue;
                    }
                }
                if !retried_without_effort && effort_active.is_some() {
                    retried_without_effort = true;
                    effort_active = None;
                    let retry_body = build_body(
                        &req,
                        &windowed,
                        None,
                        tools_active,
                        &turn_extra,
                        include_usage,
                    );
                    response = match send_once(client, &url, &req.api_key, &retry_body, &req.cancel)
                        .await?
                    {
                        Some(response) => response,
                        None => {
                            return Ok(cancelled_outcome(full_content, saw_thinking, total_usage))
                        }
                    };
                    continue;
                }
                if has_image_url && retried_without_effort {
                    return Err(StreamError::from(ErrorGraceful::vision_unsupported()));
                }
                // 终态兜底前：不涉及图片拒绝且仍携带 stream_options 时，静默摘掉再试一次。
                if !has_image_url && include_usage {
                    include_usage = false;
                    let retry_body = build_body(
                        &req,
                        &windowed,
                        effort_active,
                        tools_active,
                        &turn_extra,
                        false,
                    );
                    response = match send_once(client, &url, &req.api_key, &retry_body, &req.cancel)
                        .await?
                    {
                        Some(response) => response,
                        None => {
                            return Ok(cancelled_outcome(full_content, saw_thinking, total_usage))
                        }
                    };
                    continue;
                }
                return Err(StreamError::from(status_error(status)));
            }
            return Err(StreamError::from(status_error(status)));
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
                        partial: full_content,
                    })
                }
                Ok(None) => break,
                Ok(Some(Err(err))) => {
                    return Err(StreamError {
                        graceful: map_reqwest_error(&err),
                        partial: format!("{full_content}{}", state.clean),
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
                partial: format!("{full_content}{}", state.clean),
            });
        }

        // 每完成一次流式请求就记账一次（含多步工具循环的每一步与中途取消）：
        // 上游给了 `usage` 就按精确值累加，否则按字数估算并记一笔估算请求。
        if let Some((prompt, completion, cached)) = state.usage.take() {
            total_usage.requests += 1;
            total_usage.prompt_tokens += prompt;
            total_usage.completion_tokens += completion;
            total_usage.cached_tokens += cached;
        } else {
            // `requests` 口径 = 精确 + 估算，估算兜底同样计入总请求数。
            total_usage.requests += 1;
            total_usage.estimated_requests += 1;
            let output_estimated = estimate_text_tokens(&state.clean) as i64
                + state
                    .tool_calls
                    .iter()
                    .map(|call| estimate_text_tokens(&call.arguments) as i64)
                    .sum::<i64>();
            total_usage.prompt_tokens += estimate_request_tokens(&windowed, &turn_extra) as i64;
            total_usage.completion_tokens += output_estimated;
        }

        if cancelled {
            state.sanitizer.abort();
            full_content.push_str(&state.clean);
            saw_thinking = saw_thinking || state.thinking_emitted;
            return Ok(cancelled_outcome(full_content, saw_thinking, total_usage));
        }

        let pieces = state.sanitizer.finish();
        state.emit_pieces(pieces, on_event);
        full_content.push_str(&state.clean);
        saw_thinking = saw_thinking || state.thinking_emitted;

        let mut calls: Vec<ToolCallRequest> = Vec::new();
        for (idx, partial) in state.tool_calls.iter().enumerate() {
            if partial.name.is_empty() {
                continue;
            }
            let id = if partial.id.is_empty() {
                format!("call_{steps}_{idx}")
            } else {
                partial.id.clone()
            };
            calls.push(ToolCallRequest {
                id,
                name: partial.name.clone(),
                arguments: partial.arguments.clone(),
            });
        }
        let Some(bridge) = req.tools.clone() else {
            return Ok(StreamOutcome {
                content: full_content,
                saw_thinking,
                cancelled: false,
                usage: total_usage,
            });
        };
        if calls.is_empty() {
            return Ok(StreamOutcome {
                content: full_content,
                saw_thinking,
                cancelled: false,
                usage: total_usage,
            });
        }

        let assistant_content = if state.clean.is_empty() {
            Value::Null
        } else {
            json!(state.clean)
        };
        let tool_calls_json: Vec<Value> = calls
            .iter()
            .map(|call| {
                json!({
                    "id": call.id,
                    "type": "function",
                    "function": {"name": call.name, "arguments": call.arguments}
                })
            })
            .collect();
        extra.push(json!({
            "role": "assistant",
            "content": assistant_content,
            "tool_calls": tool_calls_json
        }));

        if steps >= max_steps || breaker.tripped() {
            for call in &calls {
                extra.push(json!({
                    "role": "tool",
                    "tool_call_id": call.id,
                    "content": "已达到本轮工具调用上限，请直接根据已有结果向用户总结，不要再调用工具。"
                }));
            }
            extra.push(json!({"role": "user", "content": WRAP_UP_PROMPT}));
            tools_active = false;
            continue;
        }
        steps += 1;

        let mut cursor = 0usize;
        while cursor < calls.len() {
            if breaker.tripped() {
                let call = &calls[cursor];
                extra.push(json!({
                    "role": "tool",
                    "tool_call_id": call.id,
                    "content": "熔断已触发，该调用未执行。"
                }));
                cursor += 1;
                continue;
            }
            if bridge.0.is_parallel_safe(&calls[cursor].name) && !req.cancel.is_cancelled() {
                // 连续只读安全调用组成一个波次，并发上限 4；写/删/命令/需审批工具作为屏障串行。
                let mut end = cursor;
                while end < calls.len()
                    && end - cursor < MAX_PARALLEL_READ_WAVE
                    && bridge.0.is_parallel_safe(&calls[end].name)
                {
                    end += 1;
                }
                let wave = &calls[cursor..end];
                let futures = wave.iter().map(|call| bridge.0.execute(call.clone()));
                let results = tokio::select! {
                    _ = req.cancel.cancelled() => {
                        return Ok(cancelled_outcome(full_content, saw_thinking, total_usage));
                    }
                    results = futures_util::future::join_all(futures) => results,
                };
                // 确定性保底：无论波次内谁先完成，写回与熔断记账都按原始 calls 顺序。
                for (call, result) in wave.iter().zip(results.into_iter()) {
                    extra.push(json!({
                        "role": "tool",
                        "tool_call_id": call.id,
                        "content": truncate_tool_content(&result.content)
                    }));
                    breaker.record_step(&call.name, &call.arguments, &result);
                }
                cursor = end;
                continue;
            }
            let call = &calls[cursor];
            let future = bridge.0.execute(call.clone());
            let result = tokio::select! {
                _ = req.cancel.cancelled() => {
                    return Ok(cancelled_outcome(full_content, saw_thinking, total_usage));
                }
                result = future => result,
            };
            extra.push(json!({
                "role": "tool",
                "tool_call_id": call.id,
                "content": truncate_tool_content(&result.content)
            }));
            breaker.record_step(&call.name, &call.arguments, &result);
            cursor += 1;
        }
        if breaker.tripped() {
            extra.push(json!({"role": "user", "content": WRAP_UP_PROMPT}));
            tools_active = false;
        }
        if req.cancel.is_cancelled() {
            return Ok(cancelled_outcome(full_content, saw_thinking, total_usage));
        }
    }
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
                attachments: Vec::new(),
            }],
            reasoning_effort: effort,
            cancel: CancellationToken::new(),
            tools: None,
            engine: EngineConfig::default(),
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

    fn image_message(name: &str, text: &str) -> ChatMessage {
        ChatMessage {
            role: "user".to_string(),
            content: text.to_string(),
            attachments: vec![MessageAttachment {
                kind: "image".to_string(),
                name: name.to_string(),
                mime_type: "image/png".to_string(),
                extracted_text: None,
                image_base64: Some("QUJD".to_string()),
            }],
        }
    }

    #[test]
    fn assembles_image_url_and_downgrades_images_older_than_two_rounds() {
        let mut req = request("http://127.0.0.1:1", ReasoningEffort::None);
        req.messages = vec![
            image_message("old.png", "第一张"),
            ChatMessage {
                role: "assistant".to_string(),
                content: "看到了".to_string(),
                attachments: Vec::new(),
            },
            image_message("a.png", "第二张"),
            image_message("b.png", "第三张"),
            image_message("c.png", "第四张"),
        ];
        let body = build_body(&req, &req.messages, None, false, &[], true);
        let messages = body["messages"].as_array().unwrap();
        assert!(messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("[曾发送图片：old.png]"));
        for idx in [2, 3, 4] {
            let parts = messages[idx]["content"].as_array().unwrap();
            assert_eq!(parts[0]["type"], "text");
            assert_eq!(parts[1]["type"], "image_url");
            assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,QUJD");
        }
    }

    #[test]
    fn folds_text_attachment_into_plain_string_content() {
        let mut req = request("http://127.0.0.1:1", ReasoningEffort::None);
        req.messages[0].attachments = vec![MessageAttachment {
            kind: "text_file".to_string(),
            name: "notes.md".to_string(),
            mime_type: "text/markdown".to_string(),
            extracted_text: Some("正文内容".to_string()),
            image_base64: None,
        }];
        let body = build_body(&req, &req.messages, None, false, &[], true);
        let content = body["messages"][0]["content"].as_str().unwrap();
        assert!(content.contains("你好"));
        assert!(content.contains("[附件：notes.md]\n正文内容"));
    }

    #[tokio::test]
    async fn image_with_effort_400_vision_rejection_maps_without_retry() {
        let (url, seen) = spawn_mock(|_, _| {
            plain(
                400,
                "{\"error\":{\"message\":\"Invalid request: expected a string, got invalid type: sequence\"}}",
            )
        })
        .await;
        let mut req = request(&url, ReasoningEffort::High);
        req.messages[0] = image_message("shot.png", "看这图");
        let err = stream_chat(req, &mut |_| {}).await.unwrap_err();
        assert_eq!(err.graceful.code.as_deref(), Some("vision_unsupported"));
        assert_eq!(err.graceful.action, ErrorAction::OpenProviderSettings);
        assert_eq!(
            err.graceful.message,
            "当前选的模型还不会看图片，换一个支持看图的模型就能识别这张截图啦"
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn image_with_effort_retries_then_falls_back_to_vision_unsupported() {
        let (url, seen) =
            spawn_mock(|_, _| plain(400, "{\"error\":{\"message\":\"bad request\"}}")).await;
        let mut req = request(&url, ReasoningEffort::High);
        req.messages[0] = image_message("shot.png", "看这图");
        let err = stream_chat(req, &mut |_| {}).await.unwrap_err();
        assert_eq!(err.graceful.code.as_deref(), Some("vision_unsupported"));
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    struct RecordingExecutor {
        calls: Arc<Mutex<Vec<ToolCallRequest>>>,
    }

    impl RecordingExecutor {
        fn new() -> (Arc<Self>, Arc<Mutex<Vec<ToolCallRequest>>>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            (
                Arc::new(Self {
                    calls: calls.clone(),
                }),
                calls,
            )
        }
    }

    impl ToolExecutor for RecordingExecutor {
        fn execute<'a>(
            &'a self,
            call: ToolCallRequest,
        ) -> Pin<Box<dyn Future<Output = ToolExecutionResult> + Send + 'a>> {
            self.calls.lock().unwrap().push(call.clone());
            Box::pin(async move {
                ToolExecutionResult {
                    tool_name: call.name.clone(),
                    target_path: "D:\\workspace\\notes.md".to_string(),
                    status: "ok".to_string(),
                    summary: format!("已执行 {}", call.name),
                    detail_text: None,
                    content: format!("工具返回：{}", call.name),
                }
            })
        }
    }

    fn request_with_tools(base_url: &str, executor: Arc<RecordingExecutor>) -> ChatRequest {
        let mut req = request(base_url, ReasoningEffort::None);
        req.tools = Some(ToolBridge(executor));
        req
    }

    fn tool_call_sse(call_id: &str, name: &str, arg_chunks: &[&str]) -> Vec<u8> {
        let mut chunks = vec![format!(
            "data: {}\n\n",
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":call_id,"type":"function","function":{"name":name,"arguments":""}}]}}]})
        )];
        for chunk in arg_chunks {
            chunks.push(format!(
                "data: {}\n\n",
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":chunk}}]}}]})
            ));
        }
        chunks.push(format!(
            "data: {}\n\n",
            json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]})
        ));
        chunks.push("data: [DONE]\n\n".to_string());
        let refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
        sse_ok(&refs)
    }

    #[tokio::test]
    async fn streams_tool_calls_executes_and_feeds_result_back_for_final_text() {
        let (url, seen) = spawn_mock(|idx, _body| {
            if idx == 0 {
                tool_call_sse("call_abc", "read_file", &["{\"path\":\"no", "tes.md\"}"])
            } else {
                sse_ok(&[
                    "data: {\"choices\":[{\"delta\":{\"content\":\"文件里写的是\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ])
            }
        })
        .await;
        let (executor, calls) = RecordingExecutor::new();
        let mut events = Vec::new();
        let outcome = stream_chat(request_with_tools(&url, executor), &mut |event| {
            events.push(event)
        })
        .await
        .unwrap();
        assert_eq!(outcome.content, "文件里写的是你好");
        assert!(!outcome.cancelled);
        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].id, "call_abc");
        assert_eq!(recorded[0].name, "read_file");
        assert_eq!(recorded[0].arguments, "{\"path\":\"notes.md\"}");
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].contains("\"tools\""));
        assert!(bodies[1].contains("\"role\":\"tool\""));
        assert!(bodies[1].contains("call_abc"));
        assert!(bodies[1].contains("工具返回：read_file"));
        assert!(bodies[1].contains("\"tool_calls\""));
        assert!(events.contains(&EngineEvent::Typing));
    }

    #[tokio::test]
    async fn stops_at_configured_max_tool_steps_and_asks_for_summary() {
        let (url, seen) = spawn_mock(|idx, body| {
            if body.contains("\"tools\"") {
                tool_call_sse("call_loop", "list_dir", &[&format!("{{\"depth\":{idx}}}")])
            } else {
                sse_ok(&[
                    "data: {\"choices\":[{\"delta\":{\"content\":\"达到上限，已整理结果\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ])
            }
        })
        .await;
        let (executor, calls) = RecordingExecutor::new();
        let mut req = request_with_tools(&url, executor);
        req.engine.max_tool_steps = 8;
        let outcome = stream_chat(req, &mut |_| {}).await.unwrap();
        assert_eq!(outcome.content, "达到上限，已整理结果");
        assert_eq!(calls.lock().unwrap().len(), 8);
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 10);
        assert!(bodies[8].contains("\"tools\""));
        assert!(bodies[9].contains("已达到本轮工具调用上限"));
        assert!(bodies[9].contains("下一步请用户拍板的选项"));
        assert!(!bodies[9].contains("\"tools\""));
    }

    #[tokio::test]
    async fn downgrades_to_plain_chat_when_provider_rejects_tools_with_400() {
        let (url, seen) = spawn_mock(|_, body| {
            if body.contains("\"tools\"") {
                plain(
                    400,
                    "{\"error\":{\"message\":\"tools is not supported by this model\"}}",
                )
            } else {
                sse_ok(&[
                    "data: {\"choices\":[{\"delta\":{\"content\":\"纯对话也能聊\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ])
            }
        })
        .await;
        let (executor, calls) = RecordingExecutor::new();
        let outcome = stream_chat(request_with_tools(&url, executor), &mut |_| {})
            .await
            .unwrap();
        assert_eq!(outcome.content, "纯对话也能聊");
        assert_eq!(calls.lock().unwrap().len(), 0);
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].contains("\"tools\""));
        assert!(!bodies[1].contains("\"tools\""));
    }
    struct ScriptExecutor {
        calls: Arc<Mutex<Vec<ToolCallRequest>>>,
        handler: Box<dyn Fn(&ToolCallRequest) -> ToolExecutionResult + Send + Sync>,
    }

    impl ScriptExecutor {
        fn new<F>(handler: F) -> (Arc<Self>, Arc<Mutex<Vec<ToolCallRequest>>>)
        where
            F: Fn(&ToolCallRequest) -> ToolExecutionResult + Send + Sync + 'static,
        {
            let calls = Arc::new(Mutex::new(Vec::new()));
            (
                Arc::new(Self {
                    calls: calls.clone(),
                    handler: Box::new(handler),
                }),
                calls,
            )
        }
    }

    impl ToolExecutor for ScriptExecutor {
        fn execute<'a>(
            &'a self,
            call: ToolCallRequest,
        ) -> Pin<Box<dyn Future<Output = ToolExecutionResult> + Send + 'a>> {
            self.calls.lock().unwrap().push(call.clone());
            Box::pin(async move { (self.handler)(&call) })
        }
    }

    fn tool_exec(name: &str, path: &str, status: &str) -> ToolExecutionResult {
        ToolExecutionResult {
            tool_name: name.to_string(),
            target_path: path.to_string(),
            status: status.to_string(),
            summary: format!("{status} {path}"),
            detail_text: None,
            content: format!("{status} {path}"),
        }
    }

    fn msg(role: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role: role.to_string(),
            content: content.to_string(),
            attachments: Vec::new(),
        }
    }

    fn multi_tool_call_sse(calls: &[(&str, &str)]) -> Vec<u8> {
        let mut chunks: Vec<String> = Vec::new();
        for (idx, (call_id, name)) in calls.iter().enumerate() {
            chunks.push(format!(
                "data: {}\n\n",
                json!({"choices":[{"delta":{"tool_calls":[{"index": idx, "id": call_id, "type": "function", "function": {"name": name, "arguments": "{}"}}]}}]})
            ));
        }
        chunks.push(format!(
            "data: {}\n\n",
            json!({"choices":[{"delta":{}, "finish_reason":"tool_calls"}]})
        ));
        chunks.push("data: [DONE]\n\n".to_string());
        let refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
        sse_ok(&refs)
    }

    struct WaveExecutor {
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl ToolExecutor for WaveExecutor {
        fn is_parallel_safe(&self, name: &str) -> bool {
            name == "read_file"
        }

        fn execute<'a>(
            &'a self,
            call: ToolCallRequest,
        ) -> Pin<Box<dyn Future<Output = ToolExecutionResult> + Send + 'a>> {
            let active = self.active.clone();
            let max_active = self.max_active.clone();
            let calls = self.calls.clone();
            Box::pin(async move {
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_active.fetch_max(now, Ordering::SeqCst);
                // 让排队在后的调用先完成，验证结果写回仍按原始 calls 顺序。
                let delay = if call.id.ends_with('0') { 60 } else { 10 };
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                active.fetch_sub(1, Ordering::SeqCst);
                calls.lock().unwrap().push(call.id.clone());
                ToolExecutionResult {
                    tool_name: call.name.clone(),
                    target_path: "D:\\workspace\\notes.md".to_string(),
                    status: "ok".to_string(),
                    summary: format!("已执行 {}", call.name),
                    detail_text: None,
                    content: format!("结果-{}", call.id),
                }
            })
        }
    }

    #[tokio::test]
    async fn read_only_wave_runs_concurrently_and_keeps_original_call_order() {
        let (url, seen) = spawn_mock(|idx, _body| {
            if idx == 0 {
                multi_tool_call_sse(&[
                    ("call_0", "read_file"),
                    ("call_1", "read_file"),
                    ("call_2", "read_file"),
                ])
            } else {
                sse_ok(&[
                    "data: {\"choices\":[{\"delta\":{\"content\":\"都读完了\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ])
            }
        })
        .await;
        let executor = Arc::new(WaveExecutor {
            active: Arc::new(AtomicUsize::new(0)),
            max_active: Arc::new(AtomicUsize::new(0)),
            calls: Arc::new(Mutex::new(Vec::new())),
        });
        let mut req = request(&url, ReasoningEffort::None);
        req.tools = Some(ToolBridge(executor.clone()));
        let outcome = stream_chat(req, &mut |_| {}).await.unwrap();
        assert_eq!(outcome.content, "都读完了");
        let peak = executor.max_active.load(Ordering::SeqCst);
        assert!(peak >= 2, "expected concurrent execution, peak={peak}");
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        let body = &bodies[1];
        let first = body.find("结果-call_0").unwrap();
        let second = body.find("结果-call_1").unwrap();
        let third = body.find("结果-call_2").unwrap();
        assert!(first < second && second < third);
    }

    #[test]
    fn estimates_tokens_by_script_and_builds_attachment_cost() {
        assert_eq!(crate::budget::estimate_text_tokens("abcd"), 1);
        assert_eq!(crate::budget::estimate_text_tokens("abcde"), 2);
        assert_eq!(crate::budget::estimate_text_tokens("你好世"), 2);
        let plain = crate::budget::estimate_message_tokens(&msg("user", "abcd"));
        assert_eq!(plain, 9);
        let with_image = ChatMessage {
            role: "user".to_string(),
            content: "abcd".to_string(),
            attachments: vec![MessageAttachment {
                kind: "image".to_string(),
                name: "a.png".to_string(),
                mime_type: "image/png".to_string(),
                extracted_text: None,
                image_base64: Some("QUJD".to_string()),
            }],
        };
        assert!(crate::budget::estimate_message_tokens(&with_image) > plain);
    }

    #[test]
    fn window_keeps_system_and_latest_user_and_trims_old_history() {
        let mut messages = vec![msg("system", "SYS-PROMPT")];
        for idx in 0..6 {
            let role = if idx % 2 == 0 { "user" } else { "assistant" };
            messages.push(msg(role, &format!("HIST-{idx} {}", "x".repeat(400))));
        }
        messages.push(msg("user", "LATEST"));
        let window = window_messages(&messages, &[], 500, None);
        assert_eq!(window[0].role, "system");
        assert_eq!(window[0].content, "SYS-PROMPT");
        assert_eq!(window.last().unwrap().content, "LATEST");
        assert_eq!(window[1].role, "user");
        assert!(window.iter().all(|item| !item.content.contains("HIST-0")));
        assert!(window.iter().all(|item| !item.content.contains("HIST-1")));
        assert!(window.iter().any(|item| item.content.contains("HIST-4")));
        let estimated: usize = window
            .iter()
            .map(crate::budget::estimate_message_tokens)
            .sum();
        assert!(estimated <= 500);

        let mut with_latest = messages.clone();
        with_latest.push(msg("assistant", "旧回答"));
        with_latest.push(msg("user", "NEWEST"));
        let trimmed = window_messages(&with_latest, &[], 200, None);
        assert_eq!(trimmed[0].content, "SYS-PROMPT");
        assert_eq!(trimmed[1].role, "user");
        assert_eq!(trimmed.last().unwrap().content, "NEWEST");
        assert!(trimmed.iter().all(|item| !item.content.contains("HIST-0")));
        assert!(trimmed.len() < messages.len() + 2);
    }

    #[test]
    fn window_counts_tool_loop_extra_against_budget() {
        let mut messages = vec![msg("system", "SYS")];
        for idx in 0..4 {
            messages.push(msg("user", &format!("Q-{idx} {}", "y".repeat(200))));
            messages.push(msg("assistant", &format!("A-{idx} {}", "z".repeat(200))));
        }
        messages.push(msg("user", "LAST"));
        let extra = vec![json!({"role": "tool", "content": "t".repeat(4000)})];
        let plain = window_messages(&messages, &[], 700, None);
        let shorter = window_messages(&messages, &extra, 700, None);
        assert!(shorter.len() < plain.len());
        assert_eq!(shorter[0].role, "system");
        assert_eq!(shorter.last().unwrap().content, "LAST");
    }

    #[tokio::test]
    async fn halves_history_once_on_400_context_length_and_retries() {
        let (url, seen) = spawn_mock(|_, body| {
            if body.contains("HIST-0") {
                plain(
                    400,
                    "{\"error\":{\"message\":\"This model's maximum context length is 4096 tokens\"}}",
                )
            } else {
                sse_ok(&[
                    "data: {\"choices\":[{\"delta\":{\"content\":\"砍半成功\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ])
            }
        })
        .await;
        let mut req = request(&url, ReasoningEffort::None);
        req.engine.max_context_tokens = 1000;
        let mut messages = vec![msg("system", "SYS-PROMPT")];
        for idx in 0..7 {
            let role = if idx % 2 == 0 { "user" } else { "assistant" };
            messages.push(msg(role, &format!("HIST-{idx} {}", "x".repeat(400))));
        }
        messages.push(msg("user", "LATEST"));
        req.messages = messages;
        let outcome = stream_chat(req, &mut |_| {}).await.unwrap();
        assert_eq!(outcome.content, "砍半成功");
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].contains("HIST-0"));
        assert!(!bodies[1].contains("HIST-0"));
        assert!(bodies[1].contains("HIST-6"));
        assert!(bodies[1].contains("LATEST"));
        assert!(bodies[1].contains("SYS-PROMPT"));
    }

    #[tokio::test]
    async fn folds_old_tool_outputs_on_400_context_length_with_empty_history() {
        let (url, seen) = spawn_mock(|idx, body| {
            if idx < 7 {
                tool_call_sse(
                    &format!("call_{idx}"),
                    "read_file",
                    &[&format!("{{\"path\":\"f{idx}.md\"}}")],
                )
            } else if !body.contains("旧工具输出已折叠") {
                plain(
                    400,
                    "{\"error\":{\"message\":\"This model's maximum context length is 4096 tokens\"}}",
                )
            } else {
                sse_ok(&[
                    "data: {\"choices\":[{\"delta\":{\"content\":\"折叠成功\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ])
            }
        })
        .await;
        let big = format!("{}{}", "甲".repeat(1900), "尾部");
        let (executor, calls) = ScriptExecutor::new(move |call| {
            let mut result = tool_exec(&call.name, "D:\\notes\\big.txt", "ok");
            result.content = big.clone();
            result
        });
        let mut req = request(&url, ReasoningEffort::None);
        req.tools = Some(ToolBridge(executor));
        req.engine.max_tool_steps = 20;
        let outcome = stream_chat(req, &mut |_| {}).await.unwrap();
        assert_eq!(outcome.content, "折叠成功");
        assert_eq!(calls.lock().unwrap().len(), 7);
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 9);
        assert!(!bodies[7].contains("旧工具输出已折叠"));
        assert!(bodies[8].contains("旧工具输出已折叠，原长 "));
        assert!(bodies[8].contains("call_0"));
        assert!(bodies[8].contains("尾部"));
        assert!(bodies[8].len() < bodies[7].len());
    }

    #[tokio::test]
    async fn breaker_stops_after_three_consecutive_tool_failures() {
        let (url, seen) = spawn_mock(|idx, body| {
            if body.contains("\"tools\"") {
                tool_call_sse(
                    &format!("call_{idx}"),
                    "read_file",
                    &[&format!("{{\"path\":\"f{idx}.md\"}}")],
                )
            } else {
                sse_ok(&[
                    "data: {\"choices\":[{\"delta\":{\"content\":\"已收口汇报\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ])
            }
        })
        .await;
        let (executor, calls) =
            ScriptExecutor::new(|call| tool_exec(&call.name, "D:\\notes\\f.md", "failed"));
        let mut req = request(&url, ReasoningEffort::None);
        req.tools = Some(ToolBridge(executor));
        let outcome = stream_chat(req, &mut |_| {}).await.unwrap();
        assert_eq!(outcome.content, "已收口汇报");
        assert_eq!(calls.lock().unwrap().len(), 3);
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 4);
        assert!(bodies[3].contains("下一步请用户拍板的选项"));
        assert!(!bodies[3].contains("\"tools\""));
    }

    #[tokio::test]
    async fn breaker_stops_after_three_identical_calls_ignoring_key_order() {
        let (url, seen) = spawn_mock(|idx, body| {
            if body.contains("\"tools\"") {
                let args = match idx {
                    0 => "{\"path\":\"a.md\",\"limit\":1}",
                    1 => "{\"limit\":1,\"path\":\"a.md\"}",
                    _ => "{\"path\":\"a.md\",\"limit\":1}",
                };
                tool_call_sse(&format!("call_{idx}"), "read_file", &[args])
            } else {
                sse_ok(&[
                    "data: {\"choices\":[{\"delta\":{\"content\":\"原地打转已收口\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ])
            }
        })
        .await;
        let (executor, calls) =
            ScriptExecutor::new(|call| tool_exec(&call.name, "D:\\notes\\a.md", "ok"));
        let mut req = request(&url, ReasoningEffort::None);
        req.tools = Some(ToolBridge(executor));
        let outcome = stream_chat(req, &mut |_| {}).await.unwrap();
        assert_eq!(outcome.content, "原地打转已收口");
        assert_eq!(calls.lock().unwrap().len(), 3);
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 4);
        assert!(bodies[3].contains("下一步请用户拍板的选项"));
        assert!(!bodies[3].contains("\"tools\""));
    }

    #[tokio::test]
    async fn breaker_stops_repeated_write_to_same_file_after_a_failure() {
        let (url, seen) = spawn_mock(|idx, body| {
            if body.contains("\"tools\"") {
                if idx == 0 {
                    tool_call_sse(
                        &format!("call_{idx}"),
                        "read_file",
                        &["{\"path\":\"C:\\\\work\\\\note.md\"}"],
                    )
                } else {
                    let path = match idx {
                        1 => "C:\\\\Work\\\\Note.md",
                        2 => "\\\\\\\\?\\\\C:\\\\work\\\\note.md",
                        _ => "c:/work/note.md",
                    };
                    tool_call_sse(
                        &format!("call_{idx}"),
                        "write_file",
                        &[&format!("{{\"path\":\"{path}\",\"content\":\"v{idx}\"}}")],
                    )
                }
            } else {
                sse_ok(&[
                    "data: {\"choices\":[{\"delta\":{\"content\":\"拉锯已收口\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ])
            }
        })
        .await;
        let (executor, calls) = ScriptExecutor::new(|call| {
            if call.name == "read_file" {
                tool_exec(&call.name, "C:\\work\\note.md", "failed")
            } else {
                tool_exec(&call.name, "C:\\work\\note.md", "ok")
            }
        });
        let mut req = request(&url, ReasoningEffort::None);
        req.tools = Some(ToolBridge(executor));
        let outcome = stream_chat(req, &mut |_| {}).await.unwrap();
        assert_eq!(outcome.content, "拉锯已收口");
        assert_eq!(calls.lock().unwrap().len(), 4);
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 5);
        assert!(bodies[4].contains("下一步请用户拍板的选项"));
        assert!(!bodies[4].contains("\"tools\""));
    }

    #[tokio::test]
    async fn repeated_successful_writes_to_same_file_never_trip_breaker() {
        let (url, seen) = spawn_mock(|idx, body| {
            if body.contains("\"tools\"") && idx < 4 {
                let path = if idx % 2 == 0 {
                    "C:\\\\Work\\\\Note.md"
                } else {
                    "c:/work/note.md"
                };
                tool_call_sse(
                    &format!("call_{idx}"),
                    "write_file",
                    &[&format!("{{\"path\":\"{path}\",\"content\":\"v{idx}\"}}")],
                )
            } else {
                sse_ok(&[
                    "data: {\"choices\":[{\"delta\":{\"content\":\"写完收工\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ])
            }
        })
        .await;
        let (executor, calls) =
            ScriptExecutor::new(|call| tool_exec(&call.name, "C:\\work\\note.md", "ok"));
        let mut req = request(&url, ReasoningEffort::None);
        req.tools = Some(ToolBridge(executor));
        let outcome = stream_chat(req, &mut |_| {}).await.unwrap();
        assert_eq!(outcome.content, "写完收工");
        assert_eq!(calls.lock().unwrap().len(), 4);
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 5);
        assert!(!bodies[4].contains("下一步请用户拍板的选项"));
    }

    #[test]
    fn parse_usage_json_supports_openai_deepseek_and_gateway_shapes() {
        let openai = json!({
            "choices": [],
            "usage": {"prompt_tokens": 120, "completion_tokens": 34,
                      "prompt_tokens_details": {"cached_tokens": 80}}
        });
        assert_eq!(parse_usage_json(&openai), Some((120, 34, 80)));

        let deepseek = json!({
            "usage": {"prompt_tokens": 200, "completion_tokens": 40, "prompt_cache_hit_tokens": 150}
        });
        assert_eq!(parse_usage_json(&deepseek), Some((200, 40, 150)));

        let gateway = json!({
            "usage": {"input_tokens": 90, "output_tokens": 12, "cache_read_input_tokens": 60}
        });
        assert_eq!(parse_usage_json(&gateway), Some((90, 12, 60)));

        // cached 超过 prompt 时钳位。
        let clamped = json!({
            "usage": {"prompt_tokens": 10, "completion_tokens": 2, "prompt_cache_hit_tokens": 99}
        });
        assert_eq!(parse_usage_json(&clamped), Some((10, 2, 10)));

        // 无 usage 或全 0 时返回 None。
        assert_eq!(parse_usage_json(&json!({"choices": []})), None);
        assert_eq!(
            parse_usage_json(&json!({"usage": {"prompt_tokens": 0, "completion_tokens": 0}})),
            None
        );
    }

    #[tokio::test]
    async fn records_exact_usage_from_final_chunk_with_empty_choices() {
        let (url, seen) = spawn_mock(|_, _| {
            sse_ok(&[
                "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":34,\"prompt_tokens_details\":{\"cached_tokens\":80}}}\n\n",
                "data: [DONE]\n\n",
            ])
        })
        .await;
        let outcome = stream_chat(request(&url, ReasoningEffort::None), &mut |_| {})
            .await
            .unwrap();
        assert_eq!(outcome.content, "你好");
        assert_eq!(outcome.usage.prompt_tokens, 120);
        assert_eq!(outcome.usage.completion_tokens, 34);
        assert_eq!(outcome.usage.cached_tokens, 80);
        assert_eq!(outcome.usage.requests, 1);
        assert_eq!(outcome.usage.estimated_requests, 0);
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 1);
        assert!(bodies[0].contains("\"stream_options\""));
    }

    #[tokio::test]
    async fn records_deepseek_cache_hit_tokens_from_final_chunk() {
        let (url, _) = spawn_mock(|_, _| {
            sse_ok(&[
                "data: {\"choices\":[{\"delta\":{\"content\":\"收到\"}}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":300,\"completion_tokens\":50,\"prompt_cache_hit_tokens\":240}}\n\n",
                "data: [DONE]\n\n",
            ])
        })
        .await;
        let outcome = stream_chat(request(&url, ReasoningEffort::None), &mut |_| {})
            .await
            .unwrap();
        assert_eq!(outcome.usage.prompt_tokens, 300);
        assert_eq!(outcome.usage.completion_tokens, 50);
        assert_eq!(outcome.usage.cached_tokens, 240);
        assert_eq!(outcome.usage.requests, 1);
    }

    #[tokio::test]
    async fn retries_without_stream_options_on_400_and_falls_back_to_estimates() {
        let (url, seen) = spawn_mock(|_, body| {
            if body.contains("stream_options") {
                plain(
                    400,
                    "{\"error\":{\"message\":\"unknown field stream_options include_usage\"}}",
                )
            } else {
                sse_ok(&[
                    "data: {\"choices\":[{\"delta\":{\"content\":\"降级记账\"}}]}\n\n",
                    "data: [DONE]\n\n",
                ])
            }
        })
        .await;
        let outcome = stream_chat(request(&url, ReasoningEffort::None), &mut |_| {})
            .await
            .unwrap();
        assert_eq!(outcome.content, "降级记账");
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].contains("\"stream_options\""));
        assert!(!bodies[1].contains("stream_options"));
        assert_eq!(outcome.usage.requests, 1);
        assert_eq!(outcome.usage.estimated_requests, 1);
        assert!(outcome.usage.prompt_tokens > 0);
        assert!(outcome.usage.completion_tokens > 0);
    }

    #[tokio::test]
    async fn accumulates_exact_usage_across_tool_loop_steps() {
        let (url, seen) = spawn_mock(move |idx, _| {
            if idx == 0 {
                let chunks = [
                    format!(
                        "data: {}\n\n",
                        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_u","type":"function","function":{"name":"read_file","arguments":""}}]}}]})
                    ),
                    format!(
                        "data: {}\n\n",
                        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"path\":\"a.md\"}"}}]}}]})
                    ),
                    format!(
                        "data: {}\n\n",
                        json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]})
                    ),
                    format!(
                        "data: {}\n\n",
                        json!({"choices":[],"usage":{"prompt_tokens":500,"completion_tokens":20}})
                    ),
                    "data: [DONE]\n\n".to_string(),
                ];
                let refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
                sse_ok(&refs)
            } else {
                let chunks = [
                    "data: {\"choices\":[{\"delta\":{\"content\":\"读完了\"}}]}\n\n".to_string(),
                    format!(
                        "data: {}\n\n",
                        json!({"choices":[],"usage":{"prompt_tokens":320,"completion_tokens":9,"prompt_tokens_details":{"cached_tokens":100}}})
                    ),
                    "data: [DONE]\n\n".to_string(),
                ];
                let refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
                sse_ok(&refs)
            }
        })
        .await;
        let (executor, calls) = RecordingExecutor::new();
        let outcome = stream_chat(request_with_tools(&url, executor), &mut |_| {})
            .await
            .unwrap();
        assert_eq!(outcome.content, "读完了");
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert_eq!(outcome.usage.requests, 2);
        assert_eq!(outcome.usage.prompt_tokens, 820);
        assert_eq!(outcome.usage.completion_tokens, 29);
        assert_eq!(outcome.usage.cached_tokens, 100);
        assert_eq!(outcome.usage.estimated_requests, 0);
        let bodies = seen.lock().unwrap().clone();
        assert!(bodies.iter().all(|b| b.contains("stream_options")));
    }
}
