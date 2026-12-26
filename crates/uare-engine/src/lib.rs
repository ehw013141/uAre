mod breaker;
mod budget;
pub mod client;
pub mod memory_extractor;
pub mod prompt;
pub mod sanitizer;
pub mod shell;
pub mod tools;
pub mod web;

pub use client::{
    stream_chat, ChatMessage, ChatRequest, EngineEvent, ErrorAction, ErrorGraceful,
    MessageAttachment, StreamError, StreamOutcome, ToolBridge, ToolCallRequest,
    ToolExecutionResult, ToolExecutor,
};
pub use tools::{ApprovalDecision, ToolExecution, ToolSession};

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("{0}")]
    Prompt(String),
}
