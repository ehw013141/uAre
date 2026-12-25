use std::time::Duration;

use serde::Deserialize;
use uare_storage::chat_completions_url;
use uare_storage::memory::{MemoryOp, COMPACT_TARGET, COMPACT_TRIGGER, MEMORY_SOFT_LIMIT};

pub const CLUE_WORDS: [&str; 9] = [
    "记住",
    "我叫",
    "以后",
    "我喜欢",
    "我不喜欢",
    "别再",
    "习惯",
    "我是",
    "叫我",
];

pub const MIN_ROUNDS_FOR_PERIODIC: usize = 4;
pub const MIN_USER_CHARS_FOR_PERIODIC: usize = 8;

pub fn has_clue_word(user_text: &str) -> bool {
    CLUE_WORDS.iter().any(|word| user_text.contains(word))
}

pub fn should_extract(user_text: &str, rounds_since_last: usize) -> bool {
    if has_clue_word(user_text) {
        return true;
    }
    rounds_since_last >= MIN_ROUNDS_FOR_PERIODIC
        && user_text.chars().count() >= MIN_USER_CHARS_FOR_PERIODIC
}

pub fn compaction_directive(used_chars: usize) -> Option<String> {
    if used_chars < COMPACT_TRIGGER {
        return None;
    }
    let percent = used_chars * 100 / MEMORY_SOFT_LIMIT;
    Some(format!(
        "【记忆空间紧张】当前占用 {used_chars} / {MEMORY_SOFT_LIMIT} 字符（{percent}%）。请优先用 replace 和 remove 合并、精简旧条目，把总占用压回 {COMPACT_TARGET} 字符（85%）以内；不要删除对方的身份信息和明确偏好。"
    ))
}

const BASE_SYSTEM: &str = "你负责整理长期记忆。只输出 JSON，格式为 {\"ops\": [{\"op\": \"add\"|\"replace\"|\"remove\", \"category\"?: \"about\"|\"preference\"|\"recent\", \"target\"?: 编号, \"text\"?: \"内容\"}]}。只记录用户主动透露、以后用得上的稳定信息；不要记录一次性闲聊；不要记录密码、密钥、令牌、身份证号、银行卡号。单条不超过 120 字，最多 3 条 ops；没有值得记的就返回 {\"ops\": []}。";

pub fn build_extractor_messages(memory_markdown: &str, dialogue: &str) -> (String, String) {
    let trimmed = memory_markdown.trim();
    let used = trimmed.chars().count();
    let mut system = String::from(BASE_SYSTEM);
    if let Some(directive) = compaction_directive(used) {
        system.push_str("\n\n");
        system.push_str(&directive);
    }
    let numbered = if trimmed.is_empty() {
        "（当前记忆为空）".to_string()
    } else {
        trimmed.to_string()
    };
    let user = format!(
        "当前 MEMORY.md：\n{numbered}\n\n当前占用 {used} / {MEMORY_SOFT_LIMIT} 字符（{}%）\n\n最近对话：\n{dialogue}",
        used * 100 / MEMORY_SOFT_LIMIT
    );
    (system, user)
}

#[derive(Debug, Deserialize)]
struct ExtractPayload {
    #[serde(default)]
    ops: Vec<MemoryOp>,
}

pub fn strip_code_fence(raw: &str) -> &str {
    let text = raw.trim();
    if !text.starts_with("```") {
        return text;
    }
    let after_first = match text.find('\n') {
        Some(pos) => &text[pos + 1..],
        None => "",
    };
    let trimmed = after_first.trim_end();
    if let Some(rest) = trimmed.strip_suffix("```") {
        rest.trim()
    } else {
        trimmed
    }
}

pub fn parse_ops(raw: &str) -> Vec<MemoryOp> {
    let cleaned = strip_code_fence(raw);
    let (Some(start), Some(end)) = (cleaned.find('{'), cleaned.rfind('}')) else {
        return Vec::new();
    };
    if end <= start {
        return Vec::new();
    }
    let json_text = &cleaned[start..=end];
    serde_json::from_str::<ExtractPayload>(json_text)
        .map(|payload| payload.ops)
        .unwrap_or_default()
}

fn extraction_body(
    model: &str,
    system: &str,
    user: &str,
    effort: Option<&str>,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "model": model,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": user},
        ],
        "stream": false,
        "max_tokens": 400,
    });
    if let Some(value) = effort {
        body["reasoning_effort"] = serde_json::json!(value);
    }
    body
}

pub async fn extract_ops(
    base_url: &str,
    model: &str,
    api_key: &str,
    memory_markdown: &str,
    dialogue: &str,
) -> Option<Vec<MemoryOp>> {
    let (system, user) = build_extractor_messages(memory_markdown, dialogue);
    let url = chat_completions_url(base_url);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(8))
        .build()
        .ok()?;

    let mut body = extraction_body(model, &system, &user, None);
    let mut response = client
        .post(&url)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", api_key.trim()),
        )
        .json(&body)
        .send()
        .await
        .ok()?;

    if matches!(response.status().as_u16(), 400 | 422) {
        body = extraction_body(model, &system, &user, Some("none"));
        response = client
            .post(&url)
            .header(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {}", api_key.trim()),
            )
            .json(&body)
            .send()
            .await
            .ok()?;
    }

    if !response.status().is_success() {
        return None;
    }
    let value: serde_json::Value = response.json().await.ok()?;
    let content = value["choices"][0]["message"]["content"].as_str()?;
    Some(parse_ops(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clue_words_trigger_extraction() {
        assert!(should_extract("我叫阿泽，记住一下", 0));
        assert!(should_extract("以后别再用敬语了", 0));
        assert!(!should_extract("今天天气不错", 1));
    }

    #[test]
    fn periodic_gate_requires_four_rounds_and_enough_text() {
        assert!(!should_extract("这句刚好有八个字", 3));
        assert!(!should_extract("短短", 4));
        assert!(should_extract("这句刚好有八个字", 4));
    }

    #[test]
    fn parses_ops_with_markdown_code_fence() {
        let raw = "```json\n{\"ops\":[{\"op\":\"add\",\"category\":\"preference\",\"text\":\"喜欢喝美式\"},{\"op\":\"remove\",\"category\":\"recent\",\"target\":2}]}\n```";
        let ops = parse_ops(raw);
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].op, "add");
        assert_eq!(ops[0].text.as_deref(), Some("喜欢喝美式"));
        assert_eq!(ops[1].target, Some(2));
    }

    #[test]
    fn invalid_json_yields_no_ops() {
        assert!(parse_ops("随便说点什么").is_empty());
        assert!(parse_ops("{\"ops\": 3}").is_empty());
    }

    #[test]
    fn injects_compaction_directive_at_ninety_percent() {
        let low = "## 关于你\n- 我叫阿泽\n";
        let (system_low, user_low) = build_extractor_messages(low, "用户：你好");
        assert!(!system_low.contains("记忆空间紧张"));
        assert!(user_low.contains("当前占用"));

        let mut lines = String::from("## 偏好与习惯\n");
        while lines.chars().count() < COMPACT_TRIGGER {
            lines.push_str("- 这是一条足够长的偏好记录用来把记忆空间顶到阈值\n");
        }
        let (system_high, _) = build_extractor_messages(&lines, "用户：你好");
        assert!(system_high.contains("记忆空间紧张"));
        assert!(system_high.contains("replace"));
        assert!(system_high.contains("1870"));
    }

    #[test]
    fn extraction_body_omits_temperature_and_caps_tokens() {
        let body = extraction_body("deepseek-flash", "sys", "usr", None);
        assert_eq!(body["max_tokens"], 400);
        assert!(body.get("temperature").is_none());
        assert!(body.get("reasoning_effort").is_none());
    }
}
