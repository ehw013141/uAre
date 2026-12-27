use std::time::Duration;

use serde::Deserialize;
use uare_storage::chat_completions_url;
use uare_storage::memory::{
    MemoryDoc, MemoryOp, COMPACT_TARGET, COMPACT_TRIGGER, MEMORY_SOFT_LIMIT,
};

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

/// 周期触发门禁：连续 6 轮没有新记忆时才做一次例行抽取（用户拍板的测试节奏）。
pub const PERIODIC_ROUNDS: usize = 6;
pub const MIN_USER_CHARS_FOR_PERIODIC: usize = 8;

pub fn has_clue_word(user_text: &str) -> bool {
    CLUE_WORDS.iter().any(|word| user_text.contains(word))
}

pub fn should_extract(user_text: &str, rounds_since_last: usize) -> bool {
    if has_clue_word(user_text) {
        return true;
    }
    rounds_since_last >= PERIODIC_ROUNDS && user_text.chars().count() >= MIN_USER_CHARS_FOR_PERIODIC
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

const BASE_SYSTEM: &str = "你负责整理长期记忆。只输出 JSON，格式为 {\"ops\": [{\"op\": \"add\"|\"replace\"|\"remove\", \"category\"?: \"about\"|\"preference\"|\"recent\", \"target\"?: 编号, \"text\"?: \"内容\"}]}。只记录用户主动透露、以后用得上的稳定信息；严禁记录一次性执行结果、测试过程、工具用法细节；不要记录一次性闲聊；不要记录密码、密钥、令牌、身份证号、银行卡号。recent 分区的每条记录必须以 [YYYY-MM-DD] 日期前缀开头；发现已经完结或超过 30 天的 recent 条目时，要主动输出 remove 把它清理掉。单条不超过 120 字，最多 3 条 ops；没有值得记的就返回 {\"ops\": []}。";

pub fn build_extractor_messages(
    memory_markdown: &str,
    dialogue: &str,
    today: &str,
) -> (String, String) {
    let doc = MemoryDoc::from_markdown(memory_markdown);
    let (numbered, used) = if doc.total_items() == 0 {
        ("（当前记忆为空）".to_string(), 0)
    } else {
        // 展示带分区与 1-based 编号的条目，与 apply_single 的 target 对齐；
        // 占用字数仍按真实 MEMORY.md 字符数计算，不被编号前缀撑大。
        (doc.numbered(), doc.char_count())
    };
    let mut system = String::from(BASE_SYSTEM);
    if let Some(directive) = compaction_directive(used) {
        system.push_str("\n\n");
        system.push_str(&directive);
    }
    let user = format!(
        "今天是 {today}。\n\n当前 MEMORY.md：\n{numbered}\n\n当前占用 {used} / {MEMORY_SOFT_LIMIT} 字符（{}%）\n\n最近对话：\n{dialogue}",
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
    max_completion_tokens: bool,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "model": model,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": user},
        ],
        "stream": false,
    });
    // GPT-6 / o 系列等新模型拒收 max_tokens，只认 max_completion_tokens。
    if max_completion_tokens {
        body["max_completion_tokens"] = serde_json::json!(400);
    } else {
        body["max_tokens"] = serde_json::json!(400);
    }
    if let Some(value) = effort {
        body["reasoning_effort"] = serde_json::json!(value);
    }
    body
}

pub async fn extract_ops_with_usage(
    base_url: &str,
    model: &str,
    api_key: &str,
    memory_markdown: &str,
    dialogue: &str,
) -> Option<(Vec<MemoryOp>, crate::client::TokenUsage)> {
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let (system, user) = build_extractor_messages(memory_markdown, dialogue, &today);
    let url = chat_completions_url(base_url);
    let client = crate::shared_llm_client();

    // 首包显式关闭思考，避免推理模型把 token 预算耗在思考阶段把 JSON 截断；
    // 服务端不认 reasoning_effort（400/422）时省略该字段重试；
    // 仍被拒（典型是 GPT-6 / o 系列不认 max_tokens）时改用 max_completion_tokens 再试一次。
    let variants: [(Option<&str>, bool); 3] = [(Some("none"), false), (None, false), (None, true)];
    let mut success = None;
    for (effort, max_completion_tokens) in variants {
        let body = extraction_body(model, &system, &user, effort, max_completion_tokens);
        let response = tokio::time::timeout(
            Duration::from_secs(20),
            client
                .post(&url)
                .header(
                    reqwest::header::AUTHORIZATION,
                    format!("Bearer {}", api_key.trim()),
                )
                .json(&body)
                .send(),
        )
        .await
        .ok()?
        .ok()?;
        if response.status().is_success() {
            success = Some(response);
            break;
        }
        if !matches!(response.status().as_u16(), 400 | 422) {
            return None;
        }
    }
    let response = success?;
    let value: serde_json::Value = response.json().await.ok()?;
    let content = value["choices"][0]["message"]["content"].as_str()?;
    let mut usage = crate::client::TokenUsage::default();
    match crate::client::parse_usage_json(&value) {
        Some((prompt, completion, cached)) => {
            usage.requests = 1;
            usage.prompt_tokens = prompt;
            usage.completion_tokens = completion;
            usage.cached_tokens = cached;
        }
        None => {
            // 上游未返回 usage：按字数估算兜底记账（requests 口径 = 精确 + 估算）。
            usage.requests = 1;
            usage.estimated_requests = 1;
            usage.prompt_tokens =
                (crate::estimate_text_tokens(&system) + crate::estimate_text_tokens(&user)) as i64;
            usage.completion_tokens = crate::estimate_text_tokens(content) as i64;
        }
    }
    Some((parse_ops(content), usage))
}

pub async fn extract_ops(
    base_url: &str,
    model: &str,
    api_key: &str,
    memory_markdown: &str,
    dialogue: &str,
) -> Option<Vec<MemoryOp>> {
    extract_ops_with_usage(base_url, model, api_key, memory_markdown, dialogue)
        .await
        .map(|(ops, _)| ops)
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
    fn periodic_gate_requires_six_rounds_and_enough_text() {
        assert_eq!(PERIODIC_ROUNDS, 6);
        assert!(!should_extract("这句刚好有八个字", 4));
        assert!(!should_extract("这句刚好有八个字", 5));
        assert!(!should_extract("短短", 6));
        assert!(should_extract("这句刚好有八个字", 6));
    }

    #[test]
    fn today_is_injected_and_recent_items_require_date_prefix() {
        let (system, user) =
            build_extractor_messages("## 关于你\n- 我叫阿泽\n", "用户：你好", "2026-12-27");
        assert!(system.contains("[YYYY-MM-DD]"));
        assert!(system.contains("30 天"));
        assert!(system.contains("一次性执行结果"));
        assert!(system.contains("工具用法细节"));
        assert!(user.starts_with("今天是 2026-12-27。"), "{user}");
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
        let (system_low, user_low) = build_extractor_messages(low, "用户：你好", "2026-12-27");
        assert!(!system_low.contains("记忆空间紧张"));
        assert!(user_low.contains("当前占用"));

        let mut lines = String::from("## 偏好与习惯\n");
        while lines.chars().count() < COMPACT_TRIGGER {
            lines.push_str("- 这是一条足够长的偏好记录用来把记忆空间顶到阈值\n");
        }
        let (system_high, _) = build_extractor_messages(&lines, "用户：你好", "2026-12-27");
        assert!(system_high.contains("记忆空间紧张"));
        assert!(system_high.contains("replace"));
        assert!(system_high.contains("1870"));
    }

    #[test]
    fn extraction_body_omits_temperature_and_caps_tokens() {
        let body = extraction_body("deepseek-flash", "sys", "usr", None, false);
        assert_eq!(body["max_tokens"], 400);
        assert!(body.get("max_completion_tokens").is_none());
        assert!(body.get("temperature").is_none());
        assert!(body.get("reasoning_effort").is_none());

        let new_body = extraction_body("gpt-6-luna", "sys", "usr", None, true);
        assert_eq!(new_body["max_completion_tokens"], 400);
        assert!(new_body.get("max_tokens").is_none());
    }

    #[tokio::test]
    async fn extract_ops_falls_back_to_max_completion_tokens_when_max_tokens_rejected() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::mpsc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel::<String>();
        let server = std::thread::spawn(move || {
            for attempt in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let body = read_http_body(&mut stream);
                tx.send(body).unwrap();
                if attempt < 2 {
                    let payload = "{\"error\":{\"message\":\"Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.\"}}";
                    let response = format!(
                        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    stream.write_all(response.as_bytes()).unwrap();
                } else {
                    let content =
                        "{\"ops\":[{\"op\":\"add\",\"category\":\"about\",\"text\":\"我叫阿泽\"}]}";
                    let payload =
                        serde_json::json!({"choices": [{"message": {"content": content}}]})
                            .to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    stream.write_all(response.as_bytes()).unwrap();
                }
            }
        });

        let ops = extract_ops(
            &format!("http://{addr}"),
            "gpt-6-luna",
            "test-key",
            "## 关于你\n- 我叫阿泽\n",
            "用户：我叫阿泽",
        )
        .await
        .unwrap();
        assert_eq!(ops.len(), 1);
        let first = rx.recv().unwrap();
        let second = rx.recv().unwrap();
        let third = rx.recv().unwrap();
        server.join().unwrap();
        assert!(first.contains("\"max_tokens\":400"), "{first}");
        assert!(second.contains("\"max_tokens\":400"), "{second}");
        assert!(!second.contains("reasoning_effort"), "{second}");
        assert!(third.contains("\"max_completion_tokens\":400"), "{third}");
        assert!(!third.contains("\"max_tokens\""), "{third}");
    }

    #[test]
    fn build_messages_numbers_items_and_reports_real_char_count() {
        let memory = "## 关于你\n- 我叫阿泽\n\n## 偏好与习惯\n- 喜欢简洁的回答\n";
        let (_, user) = build_extractor_messages(memory, "用户：你好", "2026-12-27");
        assert!(user.contains("1. 我叫阿泽"), "{user}");
        assert!(user.contains("(category: about)"), "{user}");
        assert!(user.contains("(category: preference)"), "{user}");
        assert!(user.contains("1. 喜欢简洁的回答"), "{user}");
        let used = MemoryDoc::from_markdown(memory).char_count();
        assert!(
            user.contains(&format!("当前占用 {used} / {MEMORY_SOFT_LIMIT}")),
            "{user}"
        );

        let (_, empty) =
            build_extractor_messages("## 关于你\n\n## 偏好与习惯\n", "用户：你好", "2026-12-27");
        assert!(empty.contains("（当前记忆为空）"), "{empty}");
        assert!(
            empty.contains(&format!("当前占用 0 / {MEMORY_SOFT_LIMIT}")),
            "{empty}"
        );
    }

    fn read_http_body(stream: &mut std::net::TcpStream) -> String {
        use std::io::Read;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut chunk).unwrap();
            assert!(n > 0, "connection closed before header end");
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let headers = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
        let content_length: usize = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0);
        while buf.len() < header_end + content_length {
            let n = stream.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        String::from_utf8_lossy(&buf[header_end..header_end + content_length]).to_string()
    }

    #[tokio::test]
    async fn extract_ops_sends_none_effort_then_drops_it_after_400() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::mpsc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel::<String>();
        let server = std::thread::spawn(move || {
            for attempt in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let body = read_http_body(&mut stream);
                tx.send(body).unwrap();
                if attempt == 0 {
                    stream
                        .write_all(
                            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .unwrap();
                } else {
                    let content =
                        "{\"ops\":[{\"op\":\"add\",\"category\":\"about\",\"text\":\"我叫阿泽\"}]}";
                    let payload = serde_json::json!({
                        "choices": [{"message": {"content": content}}]
                    })
                    .to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    stream.write_all(response.as_bytes()).unwrap();
                }
            }
        });

        let ops = extract_ops(
            &format!("http://{addr}"),
            "deepseek-flash",
            "test-key",
            "## 关于你\n- 我叫阿泽\n",
            "用户：我叫阿泽",
        )
        .await
        .unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].op, "add");
        assert_eq!(ops[0].text.as_deref(), Some("我叫阿泽"));

        let first = rx.recv().unwrap();
        let second = rx.recv().unwrap();
        server.join().unwrap();
        assert!(first.contains("\"reasoning_effort\":\"none\""), "{first}");
        assert!(!second.contains("reasoning_effort"), "{second}");
    }

    #[tokio::test]
    async fn extract_ops_with_usage_records_exact_usage_and_estimate_fallback() {
        use std::io::Write;
        use std::net::TcpListener;

        fn serve_once(payload: String) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                read_http_body(&mut stream);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                stream.write_all(response.as_bytes()).unwrap();
            });
            format!("http://{addr}")
        }

        // (a) 上游带 usage：按精确值记账。
        let payload = serde_json::json!({
            "choices": [{"message": {"content": r#"{"ops":[]}"#}}],
            "usage": {"prompt_tokens": 210, "completion_tokens": 18,
                      "prompt_cache_hit_tokens": 90}
        })
        .to_string();
        let url = serve_once(payload);
        let (_, usage) = extract_ops_with_usage(
            &url,
            "deepseek-flash",
            "test-key",
            "## 关于你\n- 我叫阿泽\n",
            "用户：你好",
        )
        .await
        .unwrap();
        assert_eq!(usage.requests, 1);
        assert_eq!(usage.prompt_tokens, 210);
        assert_eq!(usage.completion_tokens, 18);
        assert_eq!(usage.cached_tokens, 90);

        // (b) 上游缺 usage：按字数估算兜底。
        let payload = serde_json::json!({
            "choices": [{"message": {"content": r#"{"ops":[{"op":"add","text":"一句话"}]}"#}}]
        })
        .to_string();
        let url = serve_once(payload);
        let (ops, usage) = extract_ops_with_usage(
            &url,
            "deepseek-flash",
            "test-key",
            "## 关于你\n- 我叫阿泽\n",
            "用户：你好",
        )
        .await
        .unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(usage.requests, 1);
        assert_eq!(usage.estimated_requests, 1);
        assert!(usage.prompt_tokens > 0);
        assert!(usage.completion_tokens > 0);
    }
}
