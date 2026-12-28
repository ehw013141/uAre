mod breaker;
mod budget;
pub mod client;
pub mod dream;
pub mod memory_extractor;
pub mod prompt;
pub mod provider;
pub mod ptc;
pub mod runner;
pub mod sanitizer;
pub mod shell;
pub mod tools;
pub mod web;

pub use budget::{
    estimate_history_entry_tokens, estimate_text_tokens, recent_user_indices,
    resolve_window_anchor, WindowEntry, ACTIVE_IMAGE_USER_ROUNDS, WINDOW_LOW_WATER_RATIO,
};
pub use client::{
    parse_usage_json, stream_chat, ChatMessage, ChatRequest, EngineEvent, ErrorAction,
    ErrorGraceful, MessageAttachment, StreamError, StreamOutcome, TokenUsage, ToolBridge,
    ToolCallRequest, ToolExecutionResult, ToolExecutor,
};
pub use provider::{probe_provider, test_and_save_provider};
pub use tools::{ApprovalDecision, ToolExecution, ToolSession};

/// LLM 请求共用的全局 HTTP Client：复用连接池，避免每次请求新建 TLS/连接。
pub(crate) fn shared_llm_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .pool_idle_timeout(std::time::Duration::from_secs(90))
            .build()
            .expect("failed to build shared llm client")
    })
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("{0}")]
    Prompt(String),
}
