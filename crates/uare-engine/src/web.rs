use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::Url;
use tokio_util::sync::CancellationToken;

pub const FETCH_TIMEOUT_SECS: u64 = 15;
pub const MAX_REDIRECTS: usize = 5;
pub const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_CONTENT_CHARS: usize = 12_000;

#[derive(Debug, Clone)]
pub struct FetchedPage {
    pub url: String,
    pub host: String,
    pub text: String,
    pub truncated: bool,
}

fn blocked_v4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    ip.is_loopback()
        || octets[0] == 0
        || octets[0] == 10
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168)
        || (octets[0] == 169 && octets[1] == 254)
}

fn blocked_v6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return blocked_v4(mapped);
    }
    if ip.is_loopback() || ip.is_unspecified() {
        return true;
    }
    let segments = ip.segments();
    if segments[0] & 0xfe00 == 0xfc00 {
        return true;
    }
    if segments[0] & 0xffc0 == 0xfe80 {
        return true;
    }
    false
}

pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => blocked_v4(v4),
        IpAddr::V6(v6) => blocked_v6(v6),
    }
}

fn blocked_host_error() -> String {
    "这个地址指向本机或内网，不能访问。".to_string()
}

pub fn validate_url(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw.trim()).map_err(|_| "这个网址格式不对，请检查后再试。".to_string())?;
    match url.scheme() {
        "http" | "https" => {}
        _ => return Err("只支持 http:// 或 https:// 开头的网址。".to_string()),
    }
    if url.host().is_none() {
        return Err("这个网址里没有填写网站地址。".to_string());
    }
    Ok(url)
}

fn resolve_public_addrs(url: &Url) -> Result<(String, Vec<SocketAddr>), String> {
    let host_raw = url.host_str().ok_or_else(blocked_host_error)?;
    let host_text = host_raw
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let port = url.port_or_known_default().unwrap_or(80);
    if let Ok(ip) = host_text.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err(blocked_host_error());
        }
        return Ok((host_text, vec![SocketAddr::new(ip, port)]));
    }
    let addrs: Vec<SocketAddr> = (host_text.as_str(), port)
        .to_socket_addrs()
        .map_err(|_| "找不到这个网站的服务器，请检查网址后重试。".to_string())?
        .collect();
    if addrs.is_empty() {
        return Err("找不到这个网站的服务器，请检查网址后重试。".to_string());
    }
    if addrs.iter().any(|addr| is_blocked_ip(addr.ip())) {
        return Err(blocked_host_error());
    }
    Ok((host_text, addrs))
}

fn remove_blocks(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut idx = 0;
    while idx < html.len() {
        let mut skip_to: Option<usize> = None;
        for tag in ["script", "style", "noscript"] {
            let open = format!("<{tag}");
            if lower[idx..].starts_with(&open) {
                let after_open = match lower[idx..].find('>') {
                    Some(gt) => idx + gt + 1,
                    None => html.len(),
                };
                let close = format!("</{tag}");
                let end = lower[after_open..]
                    .find(&close)
                    .and_then(|rel| {
                        let close_start = after_open + rel;
                        lower[close_start..]
                            .find('>')
                            .map(|gt| close_start + gt + 1)
                    })
                    .unwrap_or(html.len());
                skip_to = Some(end);
                break;
            }
        }
        if let Some(next) = skip_to {
            idx = next;
            continue;
        }
        let Some(ch) = html[idx..].chars().next() else {
            break;
        };
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

fn decode_entities(text: &str) -> String {
    text.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub fn extract_text_from_html(html: &str) -> String {
    let stripped = remove_blocks(html);
    let mut text = String::with_capacity(stripped.len());
    let mut in_tag = false;
    for ch in stripped.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                text.push(' ');
            }
            _ if !in_tag => text.push(ch),
            _ => {}
        }
    }
    let decoded = decode_entities(&text);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_text_content(content_type: &str) -> bool {
    if content_type.is_empty() {
        return true;
    }
    content_type.starts_with("text/")
        || content_type.contains("json")
        || content_type.contains("xml")
        || content_type.contains("markdown")
        || content_type.contains("javascript")
}

fn truncate_content(text: &str) -> (String, bool) {
    if text.chars().count() <= MAX_CONTENT_CHARS {
        return (text.to_string(), false);
    }
    let cut: String = text.chars().take(MAX_CONTENT_CHARS).collect();
    (format!("{cut}\n（内容过长，已截断）"), true)
}

fn cancel_error() -> String {
    "已停止抓取网页。".to_string()
}

async fn fetch_page(start: &str, cancel: &CancellationToken) -> Result<FetchedPage, String> {
    let mut current = validate_url(start)?;
    for hop in 0..=MAX_REDIRECTS {
        let (host_text, addrs) = resolve_public_addrs(&current)?;
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(FETCH_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(FETCH_TIMEOUT_SECS));
        if host_text.parse::<IpAddr>().is_err() {
            builder = builder.resolve(&host_text, addrs[0]);
        }
        let client = builder
            .build()
            .map_err(|_| "网页抓取准备失败，请稍后再试。".to_string())?;
        let response = tokio::select! {
            _ = cancel.cancelled() => return Err(cancel_error()),
            result = client
                .get(current.clone())
                .header(reqwest::header::USER_AGENT, "uAre/0.1")
                .send() => result.map_err(|err| {
                    if err.is_timeout() {
                        "网页打开超时了，请稍后再试。".to_string()
                    } else {
                        "网页打不开，请检查网络或网址后重试。".to_string()
                    }
                })?,
        };
        let status = response.status();
        if status.is_redirection() {
            if hop == MAX_REDIRECTS {
                return Err("这个网页跳转次数太多，看不了。".to_string());
            }
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| "网页跳转地址缺失。".to_string())?;
            let next = current
                .join(location)
                .map_err(|_| "网页跳转地址无效。".to_string())?;
            current = validate_url(next.as_str())?;
            continue;
        }
        if !status.is_success() {
            return Err(format!("网页返回了 {}，打不开。", status.as_u16()));
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_html = content_type.contains("html");
        if !is_html && !is_text_content(&content_type) {
            return Err("这个链接不是文字网页，暂时看不了。".to_string());
        }
        let mut bytes: Vec<u8> = Vec::new();
        let mut stream = response.bytes_stream();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(cancel_error()),
                next = stream.next() => next,
            };
            match chunk {
                Some(Ok(data)) => {
                    if bytes.len() + data.len() > MAX_BODY_BYTES {
                        let take = MAX_BODY_BYTES - bytes.len();
                        bytes.extend_from_slice(&data[..take]);
                        break;
                    }
                    bytes.extend_from_slice(&data);
                }
                Some(Err(_)) => break,
                None => break,
            }
        }
        let raw_text = String::from_utf8_lossy(&bytes).to_string();
        let cleaned = if is_html {
            extract_text_from_html(&raw_text)
        } else {
            raw_text.trim().to_string()
        };
        let (text, truncated) = truncate_content(&cleaned);
        return Ok(FetchedPage {
            url: current.to_string(),
            host: host_text,
            text,
            truncated,
        });
    }
    Err("这个网页跳转次数太多，看不了。".to_string())
}

pub fn fetch_url(url: &str, cancel: Option<&CancellationToken>) -> Result<FetchedPage, String> {
    let url = url.to_string();
    let cancel = cancel.cloned().unwrap_or_default();
    std::thread::scope(|scope| {
        let handle = scope.spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "网页抓取启动失败，请稍后再试。".to_string())?;
            runtime.block_on(fetch_page(&url, &cancel))
        });
        handle
            .join()
            .unwrap_or_else(|_| Err("网页抓取意外中断，请稍后再试。".to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocked(text: &str) -> bool {
        is_blocked_ip(text.parse::<IpAddr>().unwrap())
    }

    #[test]
    fn blocks_loopback_private_link_local_and_mapped_addresses() {
        for addr in [
            "127.0.0.1",
            "127.8.8.8",
            "10.0.0.1",
            "10.255.255.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "::1",
            "::",
            "fc00::1",
            "fd12:3456:789a::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.1.1",
        ] {
            assert!(blocked(addr), "{addr} should be blocked");
        }
        for addr in [
            "8.8.8.8",
            "1.1.1.1",
            "172.32.0.1",
            "93.184.216.34",
            "2606:4700::1",
        ] {
            assert!(!blocked(addr), "{addr} should be allowed");
        }
    }

    #[test]
    fn validate_url_only_allows_http_and_https() {
        assert!(validate_url("https://example.com/a").is_ok());
        assert!(validate_url("http://example.com").is_ok());
        assert!(validate_url("ftp://example.com").is_err());
        assert!(validate_url("file:///C:/Windows/win.ini").is_err());
        assert!(validate_url("not a url").is_err());
        assert!(validate_url("javascript:alert(1)").is_err());
    }

    #[test]
    fn extract_text_strips_script_style_noscript_and_collapses_space() {
        let html = "<html><head><title>标题</title><style>body{color:red}</style>\
            <script>alert('x')</script></head><body><h1>你好</h1><p>第一段 &amp; \
            第二段</p><noscript>请开启脚本</noscript><div>end</div></body></html>";
        let text = extract_text_from_html(html);
        assert!(!text.contains("alert"));
        assert!(!text.contains("color:red"));
        assert!(!text.contains("请开启脚本"));
        assert!(text.contains("标题"));
        assert!(text.contains("你好"));
        assert!(text.contains("第一段 & 第二段"));
        assert!(text.contains("end"));
        assert!(!text.contains("  "));
        assert!(!text.contains('<'));
    }

    #[test]
    fn content_truncates_at_char_limit_with_marker() {
        let long = "字".repeat(MAX_CONTENT_CHARS + 50);
        let (cut, truncated) = truncate_content(&long);
        assert!(truncated);
        assert!(cut.contains("已截断"));
        assert!(cut.chars().count() < MAX_CONTENT_CHARS + 30);
        let (same, truncated) = truncate_content("short");
        assert!(!truncated);
        assert_eq!(same, "short");
    }
}
