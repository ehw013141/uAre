use std::collections::HashSet;

use serde_json::Value;

use crate::client::ChatMessage;

const ASCII_CHARS_PER_TOKEN: f64 = 4.0;
const NON_ASCII_CHARS_PER_TOKEN: f64 = 1.5;
pub const MESSAGE_FRAME_TOKENS: usize = 8;
pub const INLINE_IMAGE_TOKENS: usize = 1_200;
pub const PLACEHOLDER_IMAGE_TOKENS: usize = 32;
pub const KEEP_RECENT_TOOL_RESULTS: usize = 6;
pub const FOLD_HEAD_CHARS: usize = 240;
pub const FOLD_TAIL_CHARS: usize = 120;
pub const WINDOW_LOW_WATER_RATIO: f64 = 0.70;
/// 始终内联真实图片的用户消息轮数（唯一事实源）。
pub const ACTIVE_IMAGE_USER_ROUNDS: usize = 3;

/// 返回最后 `ACTIVE_IMAGE_USER_ROUNDS` 条用户消息在 `items` 中的索引集合。
pub fn recent_user_indices<T>(items: &[T], is_user: impl Fn(&T) -> bool) -> HashSet<usize> {
    let mut indices: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| is_user(item))
        .map(|(idx, _)| idx)
        .collect();
    let active_from = indices.len().saturating_sub(ACTIVE_IMAGE_USER_ROUNDS);
    indices.drain(..active_from);
    indices.into_iter().collect()
}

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
pub fn estimate_request_tokens(messages: &[ChatMessage], extra: &[Value]) -> usize {
    messages.iter().map(estimate_message_tokens).sum::<usize>() + estimate_extra_tokens(extra)
}

fn fold_tool_content(content: &str) -> String {
    let chars: Vec<char> = content.chars().collect();
    if chars.len() <= FOLD_HEAD_CHARS + FOLD_TAIL_CHARS + 40 {
        return content.to_string();
    }
    let head: String = chars[..FOLD_HEAD_CHARS].iter().collect();
    let tail: String = chars[chars.len() - FOLD_TAIL_CHARS..].iter().collect();
    format!(
        "{head}\n…（旧工具输出已折叠，原长 {} 字）…\n{tail}",
        chars.len()
    )
}

/// 折叠较早的 `role: "tool"` 正文，保留最近 `keep_recent` 条原文与 `tool_call_id` 配对结构。
pub fn fold_old_tool_outputs(extra: &[Value], keep_recent: usize) -> Vec<Value> {
    let positions: Vec<usize> = extra
        .iter()
        .enumerate()
        .filter(|(_, value)| value.get("role").and_then(Value::as_str) == Some("tool"))
        .map(|(idx, _)| idx)
        .collect();
    let fold_until = positions.len().saturating_sub(keep_recent);
    let mut out = extra.to_vec();
    for &pos in &positions[..fold_until] {
        if let Some(Value::String(content)) = out[pos].get("content") {
            let folded = fold_tool_content(content);
            out[pos]["content"] = Value::String(folded);
        }
    }
    out
}

/// 历史消息在滑窗预算中的一条成本记录。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowEntry {
    pub id: i64,
    pub cost: usize,
    pub is_user: bool,
}

/// 单条历史消息的 token 估算：正文 + 非图片附件文本 + 图片（活跃窗口内按内联估算，否则按占位）。
pub fn estimate_history_entry_tokens(
    content: &str,
    attachment_text_cost: usize,
    image_attachments: usize,
    images_active: bool,
) -> usize {
    let per_image = if images_active {
        INLINE_IMAGE_TOKENS
    } else {
        PLACEHOLDER_IMAGE_TOKENS
    };
    estimate_text_tokens(content)
        + attachment_text_cost
        + image_attachments * per_image
        + MESSAGE_FRAME_TOKENS
}

/// 滞回滑窗锚点：未超出 `max_tokens` 时冻结锚点不变；超限时一次性前推至约 70% 低水位，
/// 再对齐到其后第一条 `is_user` 消息（不超过最后一条），避免窗口以工具结果开头。
pub fn resolve_window_anchor(
    entries: &[WindowEntry],
    anchor: Option<i64>,
    max_tokens: usize,
) -> Option<i64> {
    if entries.is_empty() {
        return anchor;
    }
    let start = anchor
        .and_then(|id| entries.iter().position(|entry| entry.id == id))
        .unwrap_or(0);
    let total: usize = entries[start..].iter().map(|entry| entry.cost).sum();
    if total <= max_tokens {
        return Some(entries[start].id);
    }
    let low = (max_tokens as f64 * WINDOW_LOW_WATER_RATIO).floor() as usize;
    let mut idx = start;
    let mut remaining = total;
    while remaining > low && idx + 1 < entries.len() {
        remaining -= entries[idx].cost;
        idx += 1;
    }
    let last = entries.len() - 1;
    while idx < last && !entries[idx].is_user {
        idx += 1;
    }
    Some(entries[idx].id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(id: i64, cost: usize, is_user: bool) -> WindowEntry {
        WindowEntry { id, cost, is_user }
    }

    #[test]
    fn window_anchor_freezes_until_high_water_then_drops_to_low_water_once() {
        let entries: Vec<WindowEntry> = (1..=10).map(|id| entry(id, 100, true)).collect();
        // 1000 tokens == 高水位 100%：未超出，冻结在 1。
        assert_eq!(resolve_window_anchor(&entries, Some(1), 1000), Some(1));
        assert_eq!(resolve_window_anchor(&entries, Some(3), 1000), Some(3));
        // 增加两条后 1200 > 1000：一次性前推到约 70%（700）低水位。
        let grown: Vec<WindowEntry> = (1..=12).map(|id| entry(id, 100, true)).collect();
        let anchor = resolve_window_anchor(&grown, Some(1), 1000).unwrap();
        assert_eq!(anchor, 6);
        let kept: usize = grown
            .iter()
            .filter(|item| item.id >= anchor)
            .map(|item| item.cost)
            .sum();
        assert_eq!(kept, 700);
        // 新锚点下未再触顶，保持不动。
        assert_eq!(resolve_window_anchor(&grown, Some(anchor), 1000), Some(6));
    }

    #[test]
    fn window_anchor_aligns_forward_to_next_user_message() {
        // 用户 1、3、5；id 2/4/6-8 属助手/工具等非用户消息。
        let roles = [true, false, true, false, true, false, false, false];
        let entries: Vec<WindowEntry> = (1..=8)
            .zip(roles)
            .map(|(id, is_user)| entry(id as i64, 100, is_user))
            .collect();
        // 790 * 0.7 = 553 → 剩 500 时停在 id 4（非 user）→ 对齐到下一个 user id 5。
        assert_eq!(resolve_window_anchor(&entries, Some(1), 790), Some(5));
        // 500 * 0.7 = 350 → 落在 id 6（非 user），其后无 user → 对齐到末尾 id 8。
        assert_eq!(resolve_window_anchor(&entries, Some(1), 500), Some(8));
        // 低水位推进不会越过最后一条，即便最后一条不是 user。
        let tail_non_user: Vec<WindowEntry> = vec![
            entry(1, 100, true),
            entry(2, 100, false),
            entry(3, 100, false),
        ];
        assert_eq!(resolve_window_anchor(&tail_non_user, Some(1), 150), Some(3));
        // 前面没有 user 时，低水位落到最后一条为止。
        let no_user_after: Vec<WindowEntry> = vec![
            entry(1, 100, false),
            entry(2, 100, false),
            entry(3, 100, false),
        ];
        assert_eq!(resolve_window_anchor(&no_user_after, Some(1), 150), Some(3));
    }

    #[test]
    fn history_entry_cost_counts_recent_images_inline_and_older_as_placeholder() {
        let content = "看图";
        let active = estimate_history_entry_tokens(content, 0, 2, true);
        let folded = estimate_history_entry_tokens(content, 0, 2, false);
        assert_eq!(
            active - folded,
            2 * (INLINE_IMAGE_TOKENS - PLACEHOLDER_IMAGE_TOKENS)
        );
        assert_eq!(
            estimate_history_entry_tokens(content, 40, 0, true),
            estimate_text_tokens(content) + 40 + MESSAGE_FRAME_TOKENS
        );
    }

    #[test]
    fn recent_user_indices_keeps_last_three_user_messages() {
        let roles = [
            "user",
            "assistant",
            "user",
            "assistant",
            "user",
            "assistant",
            "user",
        ];
        let items: Vec<&str> = roles.to_vec();
        let active = recent_user_indices(&items, |role| *role == "user");
        assert_eq!(active.len(), ACTIVE_IMAGE_USER_ROUNDS);
        assert_eq!(active, [2usize, 4, 6].into_iter().collect());
        assert!(
            recent_user_indices(&items[..2], |role| *role == "user")
                == [0usize].into_iter().collect()
        );
    }

    #[test]
    fn folds_only_older_tool_outputs_and_keeps_recent_six_and_call_ids() {
        let mut extra: Vec<Value> = Vec::new();
        for idx in 0..9 {
            extra.push(json!({"role": "assistant", "content": Value::Null, "tool_calls": [{"id": format!("call_{idx}")}]}));
            extra.push(json!({
                "role": "tool",
                "tool_call_id": format!("call_{idx}"),
                "content": format!("{}{}", "前".repeat(400), "后".repeat(400))
            }));
        }
        let folded = fold_old_tool_outputs(&extra, KEEP_RECENT_TOOL_RESULTS);
        let tools: Vec<&Value> = folded
            .iter()
            .filter(|value| value["role"] == "tool")
            .collect();
        assert_eq!(tools.len(), 9);
        for (idx, item) in tools.iter().enumerate() {
            let content = item["content"].as_str().unwrap();
            assert_eq!(item["tool_call_id"], format!("call_{idx}"));
            if idx < 3 {
                assert!(content.contains("旧工具输出已折叠，原长 800 字"));
                assert!(content.starts_with("前前前前前前"));
                assert!(content.ends_with("后后后后后后"));
                assert!(content.chars().count() < 800);
            } else {
                assert_eq!(content.chars().count(), 800);
            }
        }
    }
}
