use serde_json::Value;

use crate::client::ChatMessage;

const ASCII_CHARS_PER_TOKEN: f64 = 4.0;
const NON_ASCII_CHARS_PER_TOKEN: f64 = 1.5;
const MESSAGE_FRAME_TOKENS: usize = 8;
const INLINE_IMAGE_TOKENS: usize = 1_200;
const PLACEHOLDER_IMAGE_TOKENS: usize = 32;

pub fn estimate_text_tokens(text: &str) -> usize {
    let mut ascii = 0usize;
    let mut other = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            other += 1;
        }
    }
    ((ascii as f64) / ASCII_CHARS_PER_TOKEN).ceil() as usize
        + ((other as f64) / NON_ASCII_CHARS_PER_TOKEN).ceil() as usize
}

pub fn estimate_message_tokens(message: &ChatMessage) -> usize {
    let mut tokens = estimate_text_tokens(&message.content) + MESSAGE_FRAME_TOKENS;
    for item in &message.attachments {
        tokens += match item.kind.as_str() {
            "image" if item.image_base64.is_some() => INLINE_IMAGE_TOKENS,
            "image" => PLACEHOLDER_IMAGE_TOKENS,
            _ => {
                item.extracted_text
                    .as_deref()
                    .map(estimate_text_tokens)
                    .unwrap_or(0)
                    + MESSAGE_FRAME_TOKENS
            }
        };
    }
    tokens
}

fn estimate_extra_tokens(extra: &[Value]) -> usize {
    extra
        .iter()
        .map(|value| estimate_text_tokens(&value.to_string()) + MESSAGE_FRAME_TOKENS)
        .sum()
}

pub fn history_len_in_window(window: &[ChatMessage]) -> usize {
    let system_count = window
        .iter()
        .take_while(|item| item.role == "system")
        .count();
    let latest_user = window
        .iter()
        .rposition(|item| item.role == "user")
        .unwrap_or(window.len());
    latest_user.saturating_sub(system_count)
}

pub fn window_messages(
    messages: &[ChatMessage],
    extra: &[Value],
    max_tokens: usize,
    history_cap: Option<usize>,
) -> Vec<ChatMessage> {
    let system_count = messages
        .iter()
        .take_while(|item| item.role == "system")
        .count();
    let Some(latest_user) = messages.iter().rposition(|item| item.role == "user") else {
        return messages.to_vec();
    };
    if latest_user < system_count {
        return messages.to_vec();
    }

    let protected: usize = messages[..system_count]
        .iter()
        .map(estimate_message_tokens)
        .sum::<usize>()
        + messages[latest_user..]
            .iter()
            .map(estimate_message_tokens)
            .sum::<usize>()
        + estimate_extra_tokens(extra);
    let mut budget = max_tokens.saturating_sub(protected);
    if let Some(cap) = history_cap {
        if cap == 0 {
            budget = 0;
        }
    }

    let history = &messages[system_count..latest_user];
    let mut keep_from = history.len();
    let mut used = 0usize;
    let mut cap_left = history_cap.unwrap_or(usize::MAX);
    for (idx, message) in history.iter().enumerate().rev() {
        let cost = estimate_message_tokens(message);
        if used + cost > budget || cap_left == 0 {
            keep_from = idx + 1;
            break;
        }
        used += cost;
        cap_left -= 1;
        keep_from = idx;
    }

    let mut out: Vec<ChatMessage> = Vec::new();
    out.extend_from_slice(&messages[..system_count]);
    let mut start = keep_from;
    while start < history.len() && history[start].role != "user" {
        start += 1;
    }
    out.extend_from_slice(&history[start..]);
    out.extend_from_slice(&messages[latest_user..]);
    out
}
