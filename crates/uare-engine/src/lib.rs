pub mod client;
pub mod memory_extractor;
pub mod prompt;
pub mod sanitizer;

pub use client::{
    stream_chat, ChatMessage, ChatRequest, EngineEvent, ErrorAction, ErrorGraceful,
    MessageAttachment, StreamError, StreamOutcome,
};

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("{0}")]
    Prompt(String),
}
