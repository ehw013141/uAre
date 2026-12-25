use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use uare_storage::policy::{is_protected_data_path, AgentPolicy};
use uare_storage::workspace::{
    compare_key, display_path, ensure_workspace, resolve_tool_path, strip_verbatim,
};

use crate::client::ToolExecutionResult;

pub const MAX_TOOL_STEPS: usize = 8;
pub const MAX_LIST_DEPTH: usize = 2;
pub const MAX_LIST_ENTRIES: usize = 200;
pub const MAX_READ_CHARS: usize = 16_000;
pub const MAX_SEARCH_HITS: usize = 50;
pub const MAX_SEARCH_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_DIFF_LINES: usize = 40;
const IGNORED_DIRS: [&str; 3] = [".git", "node_modules", "target"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    AllowOnce,
    AllowSessionWrite,
    Deny,
}

#[derive(Default)]
pub struct PathLocks {
    held: Mutex<HashSet<String>>,
}

pub struct PathLockGuard<'a> {
    locks: &'a PathLocks,
    key: String,
}

impl Drop for PathLockGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut held) = self.locks.held.lock() {
            held.remove(&self.key);
        }
    }
}

impl PathLocks {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn acquire(&self, key: &str) -> Option<PathLockGuard<'_>> {
        let mut held = self.held.lock().ok()?;
        if !held.insert(key.to_string()) {
            return None;
        }
        Some(PathLockGuard {
            locks: self,
            key: key.to_string(),
        })
    }

    pub fn is_held(&self, key: &str) -> bool {
        self.held
            .lock()
            .map(|held| held.contains(key))
            .unwrap_or(false)
    }
}

pub trait FileTrasher: Send + Sync {
    fn trash(&self, path: &Path) -> Result<(), String>;
}

pub struct SystemTrasher;

const TRASH_ERROR_TEXT: &str = "无法移入回收站，请检查该磁盘是否关闭了回收站或文件正被占用。";

impl FileTrasher for SystemTrasher {
    fn trash(&self, path: &Path) -> Result<(), String> {
        trash::delete(strip_verbatim(path)).map_err(|_| TRASH_ERROR_TEXT.to_string())
    }
}

pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "list_dir",
                "description": "查看一个文件夹里有哪些文件和子文件夹。不传路径时默认查看当前伙伴的专属空间。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "要查看的文件夹路径，可省略"},
                        "max_depth": {"type": "integer", "description": "往下看几层，默认 1，最多 2"}
                    },
                    "required": []
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "读取一个文本或代码文件的内容，可以按行号分段读取。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "要读取的文件路径"},
                        "start_line": {"type": "integer", "description": "从第几行开始读，从 1 计数，可省略"},
                        "end_line": {"type": "integer", "description": "读到第几行（包含这一行），可省略"}
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "search_text",
                "description": "在文件夹里搜索包含某个关键词的行。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "要搜索的文件夹路径，可省略"},
                        "query": {"type": "string", "description": "要找的关键词"}
                    },
                    "required": ["query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "写入或修改一个文本文件。可以给出完整内容，也可以给出 old_text 和 new_text 做精准片段替换（old_text 必须在文件里只出现一次）。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "要写入的文件路径"},
                        "content": {"type": "string", "description": "文件的完整新内容"},
                        "old_text": {"type": "string", "description": "要被替换的原文片段"},
                        "new_text": {"type": "string", "description": "替换成的新片段"}
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "delete_file",
                "description": "删除一个文件或空文件夹，删除后会移入系统回收站。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "要删除的文件或空文件夹路径"}
                    },
                    "required": ["path"]
                }
            }
        }),
    ]
}

pub struct PlannedTool {
    pub tool_name: String,
    pub target_path: String,
    pub canonical_key: Option<String>,
    pub blocked: Option<String>,
    pub needs_approval: bool,
    pub diff_preview: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ToolAudit {
    pub action: String,
    pub file_path: String,
    pub diff_summary: String,
}

pub struct ToolExecution {
    pub tool_name: String,
    pub target_path: String,
    pub status: String,
    pub summary: String,
    pub detail_text: Option<String>,
    pub content: String,
    pub audit: Option<ToolAudit>,
}

struct Success {
    target_path: String,
    summary: String,
    detail: Option<String>,
    content: String,
    audit: Option<ToolAudit>,
}

struct Failure {
    denied: bool,
    message: String,
}

impl Failure {
    fn failed(message: String) -> Self {
        Self {
            denied: false,
            message,
        }
    }

    fn denied(message: &str) -> Self {
        Self {
            denied: true,
            message: message.to_string(),
        }
    }
}

struct DiffOut {
    text: String,
    added: usize,
    removed: usize,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn ignored_name(name: &str) -> bool {
    IGNORED_DIRS.contains(&name)
}

fn str_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(|s| s.to_string())
}

fn non_empty_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn int_arg(args: &Value, key: &str) -> Option<i64> {
    args.get(key).and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
    })
}

fn relative_display(base: &Path, path: &Path) -> String {
    match path.strip_prefix(base) {
        Ok(rel) => rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => display_path(path),
    }
}

fn build_diff(old: Option<&str>, new: &str) -> DiffOut {
    let new_lines: Vec<&str> = new.lines().collect();
    let Some(old) = old else {
        let added = new_lines.len();
        let mut lines: Vec<String> = new_lines
            .iter()
            .take(MAX_DIFF_LINES)
            .map(|line| format!("+{line}"))
            .collect();
        if new_lines.len() > MAX_DIFF_LINES {
            lines.push(format!("…（还有 {} 行）", new_lines.len() - MAX_DIFF_LINES));
        }
        return DiffOut {
            text: lines.join("\n"),
            added,
            removed: 0,
        };
    };
    let old_lines: Vec<&str> = old.lines().collect();
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len() - prefix
        && suffix < new_lines.len() - prefix
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let removed_slice = &old_lines[prefix..old_lines.len() - suffix];
    let added_slice = &new_lines[prefix..new_lines.len() - suffix];
    let shown_removed = removed_slice.len().min(MAX_DIFF_LINES);
    let remain = MAX_DIFF_LINES - shown_removed;
    let shown_added = added_slice.len().min(remain);
    let mut lines: Vec<String> = Vec::new();
    for line in &removed_slice[..shown_removed] {
        lines.push(format!("-{line}"));
    }
    for line in &added_slice[..shown_added] {
        lines.push(format!("+{line}"));
    }
    let hidden = (removed_slice.len() - shown_removed) + (added_slice.len() - shown_added);
    if hidden > 0 {
        lines.push(format!("…（还有 {hidden} 行变化）"));
    }
    DiffOut {
        text: lines.join("\n"),
        added: added_slice.len(),
        removed: removed_slice.len(),
    }
}

pub struct ToolSession {
    data_dir: PathBuf,
    agent_id: String,
    policy: AgentPolicy,
    hashes: HashMap<String, String>,
    locks: Arc<PathLocks>,
    trasher: Arc<dyn FileTrasher>,
}

impl ToolSession {
    pub fn new(
        data_dir: PathBuf,
        agent_id: &str,
        policy: AgentPolicy,
        locks: Arc<PathLocks>,
    ) -> Self {
        Self {
            data_dir,
            agent_id: agent_id.to_string(),
            policy,
            hashes: HashMap::new(),
            locks,
            trasher: Arc::new(SystemTrasher),
        }
    }

    pub fn with_trasher(mut self, trasher: Arc<dyn FileTrasher>) -> Self {
        self.trasher = trasher;
        self
    }

    pub fn policy(&self) -> &AgentPolicy {
        &self.policy
    }

    pub fn recorded_hash(&self, path: &Path) -> Option<String> {
        self.hashes.get(&compare_key(path)).cloned()
    }

    fn resolve(&self, args: &Value) -> Result<PathBuf, String> {
        ensure_workspace(&self.data_dir, &self.agent_id).map_err(|err| err.to_string())?;
        let raw = non_empty_arg(args, "path").unwrap_or_else(|| ".".to_string());
        resolve_tool_path(&self.data_dir, &self.agent_id, self.policy.scope, &raw)
            .map_err(|err| err.to_string())
    }

    fn compute_write(
        &self,
        canonical: &Path,
        args: &Value,
    ) -> Result<(Option<String>, String), String> {
        if canonical.is_dir() {
            return Err("这是一个文件夹，不能当文件来写。".to_string());
        }
        let old = if canonical.is_file() {
            let bytes = fs::read(canonical).map_err(|err| format!("读取原文件失败：{err}"))?;
            Some(String::from_utf8(bytes).map_err(|_| "这个文件不是文本，没法修改。".to_string())?)
        } else {
            None
        };
        match (str_arg(args, "old_text"), str_arg(args, "new_text")) {
            (Some(old_text), Some(new_text)) => {
                let base = old.as_deref().ok_or_else(|| {
                    "文件还不存在，不能用片段替换，请改成提供完整内容。".to_string()
                })?;
                if old_text.is_empty() {
                    return Err("要替换的原文不能是空的。".to_string());
                }
                let hits = base.matches(&old_text).count();
                if hits == 0 {
                    return Err("没有找到要替换的原文，请先读取文件确认内容。".to_string());
                }
                if hits > 1 {
                    return Err(format!(
                        "要替换的原文出现了 {hits} 次，请带上更多上下文让它只匹配一次。"
                    ));
                }
                Ok((old.clone(), base.replacen(&old_text, &new_text, 1)))
            }
            _ => {
                let content = str_arg(args, "content").ok_or_else(|| {
                    "没有提供要写入的内容，请提供 content，或者同时提供 old_text 和 new_text。"
                        .to_string()
                })?;
                Ok((old, content))
            }
        }
    }

    fn stale_hash(&self, canonical: &Path) -> Option<String> {
        let key = compare_key(canonical);
        let recorded = self.hashes.get(&key)?;
        let bytes = fs::read(canonical).ok()?;
        if sha256_hex(&bytes) != *recorded {
            return Some(
                "这个文件在你上次读取之后已经被改动过，请重新读取确认后再修改。".to_string(),
            );
        }
        None
    }

    pub fn plan(&self, name: &str, args: &Value) -> PlannedTool {
        let mut planned = PlannedTool {
            tool_name: name.to_string(),
            target_path: String::new(),
            canonical_key: None,
            blocked: None,
            needs_approval: false,
            diff_preview: None,
        };
        match name {
            "list_dir" | "read_file" | "search_text" => match self.resolve(args) {
                Ok(path) => {
                    planned.target_path = display_path(&path);
                    planned.canonical_key = Some(compare_key(&path));
                    planned.needs_approval = self.policy.needs_approval(name);
                }
                Err(err) => planned.blocked = Some(err),
            },
            "write_file" | "delete_file" => {
                let path = match self.resolve(args) {
                    Ok(path) => path,
                    Err(err) => {
                        planned.blocked = Some(err);
                        return planned;
                    }
                };
                planned.target_path = display_path(&path);
                planned.canonical_key = Some(compare_key(&path));
                if is_protected_data_path(&self.data_dir, &path) {
                    planned.blocked = Some(
                        "这个位置是 uAre 的核心数据文件，受保护，不能修改或删除。".to_string(),
                    );
                    return planned;
                }
                if name == "write_file" {
                    if let Some(conflict) = self.stale_hash(&path) {
                        planned.blocked = Some(conflict);
                        return planned;
                    }
                    match self.compute_write(&path, args) {
                        Ok((old, new_text)) => {
                            let diff = build_diff(old.as_deref(), &new_text);
                            if !diff.text.is_empty() {
                                planned.diff_preview = Some(diff.text);
                            }
                        }
                        Err(err) => {
                            planned.blocked = Some(err);
                            return planned;
                        }
                    }
                }
                planned.needs_approval = self.policy.needs_approval(name);
            }
            _ => planned.blocked = Some(format!("没有这个工具：{name}")),
        }
        planned
    }

    pub fn execute(&mut self, name: &str, args: &Value) -> ToolExecution {
        let outcome: Result<Success, Failure> = match name {
            "list_dir" => self.exec_list_dir(args),
            "read_file" => self.exec_read_file(args),
            "search_text" => self.exec_search_text(args),
            "write_file" => self.exec_write_file(args),
            "delete_file" => self.exec_delete_file(args),
            _ => Err(Failure::failed(format!("没有这个工具：{name}"))),
        };
        match outcome {
            Ok(success) => ToolExecution {
                tool_name: name.to_string(),
                target_path: success.target_path,
                status: "ok".to_string(),
                summary: success.summary,
                detail_text: success.detail,
                content: success.content,
                audit: success.audit,
            },
            Err(failure) => ToolExecution {
                tool_name: name.to_string(),
                target_path: String::new(),
                status: if failure.denied {
                    "denied".to_string()
                } else {
                    "failed".to_string()
                },
                summary: failure.message.clone(),
                detail_text: None,
                content: failure.message,
                audit: None,
            },
        }
    }

    pub fn execution_result(&self, execution: ToolExecution) -> ToolExecutionResult {
        ToolExecutionResult {
            content: execution.content,
            status: execution.status,
            summary: execution.summary,
            detail_text: execution.detail_text,
            target_path: execution.target_path,
            tool_name: execution.tool_name,
        }
    }

    fn exec_list_dir(&self, args: &Value) -> Result<Success, Failure> {
        let base = self.resolve(args).map_err(Failure::failed)?;
        if !base.is_dir() {
            return Err(Failure::failed("这个路径不是文件夹。".to_string()));
        }
        let max_depth = int_arg(args, "max_depth")
            .unwrap_or(1)
            .clamp(1, MAX_LIST_DEPTH as i64) as usize;
        let mut entries: Vec<String> = Vec::new();
        let mut truncated = false;
        collect_entries(&base, &base, 1, max_depth, &mut entries, &mut truncated);
        let display = display_path(&base);
        let count = entries.len();
        let joined = entries.join("\n");
        let mut content = format!("文件夹：{display}\n共 {count} 项\n{joined}");
        if truncated {
            content.push_str(&format!("\n（仅显示前 {MAX_LIST_ENTRIES} 项）"));
        }
        let summary = format!("已查看 {display}（{count} 项）");
        Ok(Success {
            target_path: display,
            summary,
            detail: if joined.is_empty() {
                None
            } else {
                Some(joined)
            },
            content,
            audit: None,
        })
    }

    fn exec_read_file(&mut self, args: &Value) -> Result<Success, Failure> {
        let path = self.resolve(args).map_err(Failure::failed)?;
        if !path.is_file() {
            return Err(Failure::failed(
                "找不到这个文件，或者它不是普通文件。".to_string(),
            ));
        }
        let display = display_path(&path);
        let bytes =
            fs::read(&path).map_err(|err| Failure::failed(format!("读取文件失败：{err}")))?;
        let text = String::from_utf8(bytes.clone())
            .map_err(|_| Failure::failed("这个文件不是文本，暂时没法读取。".to_string()))?;
        let lines: Vec<&str> = text.lines().collect();
        let total_lines = lines.len();
        let key = compare_key(&path);
        self.hashes.insert(key, sha256_hex(&bytes));
        if total_lines == 0 {
            return Ok(Success {
                target_path: display.clone(),
                summary: format!("已读取 {display}（空文件）"),
                detail: None,
                content: format!("文件：{display}\n这个文件是空的，一共 0 行。"),
                audit: None,
            });
        }
        let start = (int_arg(args, "start_line").unwrap_or(1).max(1) as usize).min(total_lines);
        let end = int_arg(args, "end_line")
            .map(|v| v.max(1) as usize)
            .unwrap_or(total_lines)
            .min(total_lines)
            .max(start);
        let mut budget = MAX_READ_CHARS;
        let mut body = String::new();
        let mut used_chars = 0usize;
        let mut shown_end = start - 1;
        let mut truncated = false;
        for (offset, line) in lines[start - 1..end].iter().enumerate() {
            let line_no = start + offset;
            let piece = if body.is_empty() {
                format!("{line_no}: {line}")
            } else {
                format!("\n{line_no}: {line}")
            };
            let chars = piece.chars().count();
            if chars > budget {
                truncated = true;
                break;
            }
            budget -= chars;
            used_chars += chars;
            body.push_str(&piece);
            shown_end = line_no;
        }
        let _ = used_chars;
        let mut content = format!("文件：{display}\n总行数：{total_lines}\n");
        if truncated {
            content.push_str(&format!(
                "（内容过长，已截断到第 {shown_end} 行，可把 start_line 设为 {} 继续读取）\n",
                shown_end + 1
            ));
        }
        if body.is_empty() {
            content.push_str("（这一页没有可显示的内容）");
        } else {
            content.push_str(&format!("第 {start}-{shown_end} 行：\n{body}"));
        }
        let summary = format!("已读取 {display}（第 {start}-{shown_end} 行，共 {total_lines} 行）");
        Ok(Success {
            target_path: display,
            summary,
            detail: if truncated {
                Some(format!("已截断到第 {shown_end} 行（共 {total_lines} 行）"))
            } else {
                None
            },
            content,
            audit: None,
        })
    }

    fn exec_search_text(&self, args: &Value) -> Result<Success, Failure> {
        let base = self.resolve(args).map_err(Failure::failed)?;
        if !base.is_dir() {
            return Err(Failure::failed("搜索需要提供一个文件夹路径。".to_string()));
        }
        let query = non_empty_arg(args, "query")
            .ok_or_else(|| Failure::failed("请提供要搜索的关键词。".to_string()))?;
        let query_lower = query.to_lowercase();
        let mut hits: Vec<String> = Vec::new();
        let mut truncated = false;
        collect_search(&base, &base, &query_lower, &mut hits, &mut truncated);
        let display = display_path(&base);
        let count = hits.len();
        let joined = hits.join("\n");
        let mut content = format!("搜索：{query}\n范围：{display}\n命中 {count} 条\n{joined}");
        if truncated {
            content.push_str(&format!("\n（仅显示前 {MAX_SEARCH_HITS} 条）"));
        }
        let summary = format!("已搜索「{query}」（{count} 处匹配）");
        Ok(Success {
            target_path: display,
            summary,
            detail: if joined.is_empty() {
                None
            } else {
                Some(joined)
            },
            content,
            audit: None,
        })
    }

    fn exec_write_file(&mut self, args: &Value) -> Result<Success, Failure> {
        let path = self.resolve(args).map_err(Failure::failed)?;
        if is_protected_data_path(&self.data_dir, &path) {
            return Err(Failure::denied(
                "这个位置是 uAre 的核心数据文件，受保护，不能修改。",
            ));
        }
        let key = compare_key(&path);
        let display = display_path(&path);
        let _guard = self
            .locks
            .acquire(&key)
            .ok_or_else(|| Failure::failed("这个文件正在被另一处写入，请稍后再试。".to_string()))?;
        if let Some(conflict) = self.stale_hash(&path) {
            return Err(Failure::failed(conflict));
        }
        let (old, new_text) = self.compute_write(&path, args).map_err(Failure::failed)?;
        if old.as_deref() == Some(new_text.as_str()) {
            return Ok(Success {
                target_path: display.clone(),
                summary: format!("无需修改 {display}（内容没有变化）"),
                detail: None,
                content: "文件内容没有变化，无需写入。".to_string(),
                audit: None,
            });
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| Failure::failed(format!("创建文件夹失败：{err}")))?;
        }
        fs::write(&path, new_text.as_bytes())
            .map_err(|err| Failure::failed(format!("写入文件失败：{err}")))?;
        self.hashes
            .insert(key.clone(), sha256_hex(new_text.as_bytes()));
        let diff = build_diff(old.as_deref(), &new_text);
        let summary = match old {
            None => format!("已新建 {display}（{} 行）", new_text.lines().count()),
            Some(_) => format!(
                "已修改 {display}（新增 {} 行，删除 {} 行）",
                diff.added, diff.removed
            ),
        };
        let detail = if diff.text.is_empty() {
            None
        } else {
            Some(diff.text.clone())
        };
        let content = format!(
            "操作成功：{summary}\n路径：{display}\n变更内容：\n{}",
            diff.text
        );
        Ok(Success {
            target_path: display,
            summary,
            detail,
            content,
            audit: Some(ToolAudit {
                action: "write".to_string(),
                file_path: key,
                diff_summary: diff.text,
            }),
        })
    }

    fn trash_file(&mut self, path: &Path) -> Result<(), String> {
        let target = strip_verbatim(path);
        self.trasher
            .trash(&target)
            .map_err(|_| TRASH_ERROR_TEXT.to_string())
    }

    fn exec_delete_file(&mut self, args: &Value) -> Result<Success, Failure> {
        let path = self.resolve(args).map_err(Failure::failed)?;
        if is_protected_data_path(&self.data_dir, &path) {
            return Err(Failure::denied(
                "这个位置是 uAre 的核心数据文件，受保护，不能删除。",
            ));
        }
        let key = compare_key(&path);
        let workspace = ensure_workspace(&self.data_dir, &self.agent_id)
            .map_err(|err| Failure::failed(err.to_string()))?;
        if key == compare_key(&workspace) {
            return Err(Failure::denied("不能删除伙伴的专属空间本身。"));
        }
        if !path.exists() {
            return Err(Failure::failed("找不到要删除的文件或文件夹。".to_string()));
        }
        if path.is_dir() {
            let mut entries = fs::read_dir(&path)
                .map_err(|err| Failure::failed(format!("读取文件夹失败：{err}")))?;
            if entries.next().is_some() {
                return Err(Failure::failed(
                    "只能删除单个文件或空文件夹，非空文件夹请先清理里面的内容。".to_string(),
                ));
            }
        }
        let display = display_path(&path);
        self.trash_file(&path).map_err(Failure::failed)?;
        self.hashes.remove(&key);
        Ok(Success {
            target_path: display.clone(),
            summary: format!("已移入回收站：{display}"),
            detail: None,
            content: format!("操作成功：已把 {display} 移入系统回收站，可随时从回收站恢复。"),
            audit: Some(ToolAudit {
                action: "delete".to_string(),
                file_path: key,
                diff_summary: "已移入回收站".to_string(),
            }),
        })
    }
}

fn collect_entries(
    dir: &Path,
    base: &Path,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<String>,
    truncated: &mut bool,
) {
    if *truncated {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    items.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    for path in items {
        if *truncated {
            return;
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        if ignored_name(&name) {
            continue;
        }
        if out.len() >= MAX_LIST_ENTRIES {
            *truncated = true;
            return;
        }
        let rel = relative_display(base, &path);
        if path.is_dir() {
            out.push(format!("{rel}/"));
            if depth < max_depth {
                collect_entries(&path, base, depth + 1, max_depth, out, truncated);
            }
        } else {
            out.push(rel);
        }
    }
}

fn collect_search(
    dir: &Path,
    base: &Path,
    query_lower: &str,
    hits: &mut Vec<String>,
    truncated: &mut bool,
) {
    if *truncated {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    items.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    for path in items {
        if *truncated {
            return;
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        if ignored_name(&name) {
            continue;
        }
        if path.is_dir() {
            collect_search(&path, base, query_lower, hits, truncated);
            continue;
        }
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.len() > MAX_SEARCH_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.iter().take(8192).any(|byte| *byte == 0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let rel = relative_display(base, &path);
        for (idx, line) in text.lines().enumerate() {
            if !line.to_lowercase().contains(query_lower) {
                continue;
            }
            if hits.len() >= MAX_SEARCH_HITS {
                *truncated = true;
                return;
            }
            let trimmed: String = line.trim().chars().take(200).collect();
            hits.push(format!("{rel}:{}: {trimmed}", idx + 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use uare_storage::policy::{PermissionScope, ToolPolicyAction};
    use uare_storage::workspace::workspace_dir;

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_data_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-tools-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn session(data_dir: &Path, policy: AgentPolicy) -> ToolSession {
        ensure_workspace(data_dir, "xiaoman").unwrap();
        ToolSession::new(
            data_dir.to_path_buf(),
            "xiaoman",
            policy,
            Arc::new(PathLocks::new()),
        )
    }

    fn write(root: &Path, rel: &str, content: &str) {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    #[test]
    fn list_dir_respects_depth_cap_and_ignores_noise_dirs() {
        let data = temp_data_dir("list");
        let root = workspace_dir(&data, "xiaoman");
        fs::create_dir_all(root.join("a/b")).unwrap();
        write(&root, "top.txt", "top");
        write(&root, "a/one.txt", "one");
        write(&root, "a/b/deep.txt", "deep");
        write(&root, ".git/config", "git");
        write(&root, "node_modules/pkg/index.js", "js");
        write(&root, "target/debug/x", "bin");
        let mut tool = session(&data, AgentPolicy::default());

        let shallow = tool.execute("list_dir", &json!({}));
        assert_eq!(shallow.status, "ok");
        assert!(shallow.content.contains("top.txt"));
        assert!(shallow.content.contains("a/"));
        assert!(!shallow.content.contains("one.txt"));
        assert!(!shallow.content.contains(".git"));
        assert!(!shallow.content.contains("node_modules"));
        assert!(!shallow.content.contains("target/"));
        assert!(shallow.summary.contains("已查看"));

        let deeper = tool.execute("list_dir", &json!({"max_depth": 9}));
        assert!(deeper.content.contains("a/one.txt"));
        assert!(deeper.content.contains("a/b/"));
        assert!(!deeper.content.contains("deep.txt"));
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn read_file_paginates_truncates_and_records_hash() {
        let data = temp_data_dir("read");
        let root = workspace_dir(&data, "xiaoman");
        write(&root, "notes.md", "line1\nline2\nline3\nline4\nline5\n");
        let mut tool = session(&data, AgentPolicy::default());
        let page = tool.execute(
            "read_file",
            &json!({"path": "notes.md", "start_line": 2, "end_line": 3}),
        );
        assert_eq!(page.status, "ok");
        assert!(page.content.contains("2: line2"));
        assert!(page.content.contains("3: line3"));
        assert!(!page.content.contains("line4"));
        let full_path = root.join("notes.md");
        let recorded = tool.recorded_hash(&full_path).expect("hash recorded");
        let expected = sha256_hex(&fs::read(&full_path).unwrap());
        assert_eq!(recorded, expected);

        let big_line = "x".repeat(200);
        let big: String = (0..300)
            .map(|i| format!("{i} {big_line}"))
            .collect::<Vec<_>>()
            .join("\n");
        write(&root, "big.txt", &big);
        let capped = tool.execute("read_file", &json!({"path": "big.txt"}));
        assert_eq!(capped.status, "ok");
        assert!(capped.content.contains("内容过长"));
        assert!(capped.content.contains("总行数：300"));
        let body_len = capped.content.chars().count();
        assert!(body_len < MAX_READ_CHARS + 400, "body too long: {body_len}");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn search_text_skips_binary_and_ignored_dirs() {
        let data = temp_data_dir("search");
        let root = workspace_dir(&data, "xiaoman");
        write(&root, "docs/guide.md", "alpha\nneedle here\nbeta\n");
        write(&root, ".git/notes.txt", "needle inside git\n");
        fs::create_dir_all(root.join("sub")).unwrap();
        let mut binary = vec![0u8, 1, 2];
        binary.extend_from_slice(b"needle in binary");
        fs::write(root.join("sub/data.bin"), binary).unwrap();
        let mut tool = session(&data, AgentPolicy::default());
        let found = tool.execute("search_text", &json!({"query": "needle"}));
        assert_eq!(found.status, "ok");
        assert!(found.content.contains("docs/guide.md:2: needle here"));
        assert!(!found.content.contains(".git"));
        assert!(!found.content.contains("data.bin"));
        assert!(found.summary.contains("1 处匹配"));
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn write_file_precise_replace_then_rejects_stale_hash_until_reread() {
        let data = temp_data_dir("write");
        let root = workspace_dir(&data, "xiaoman");
        write(&root, "todo.md", "first line\nsecond line\nthird line\n");
        let mut tool = session(&data, AgentPolicy::default());
        assert_eq!(
            tool.execute("read_file", &json!({"path": "todo.md"}))
                .status,
            "ok"
        );
        let replaced = tool.execute(
            "write_file",
            &json!({"path": "todo.md", "old_text": "second line", "new_text": "changed line"}),
        );
        assert_eq!(replaced.status, "ok");
        assert_eq!(
            fs::read_to_string(root.join("todo.md")).unwrap(),
            "first line\nchanged line\nthird line\n"
        );
        assert!(replaced.summary.contains("新增 1 行，删除 1 行"));
        assert!(replaced
            .detail_text
            .as_deref()
            .unwrap_or("")
            .contains("-second line"));
        assert!(replaced
            .detail_text
            .as_deref()
            .unwrap_or("")
            .contains("+changed line"));

        fs::write(root.join("todo.md"), "changed by someone else\n").unwrap();
        let conflict = tool.execute(
            "write_file",
            &json!({"path": "todo.md", "content": "overwrite"}),
        );
        assert_eq!(conflict.status, "failed");
        assert!(conflict.content.contains("已经被改动过"));
        assert_eq!(
            fs::read_to_string(root.join("todo.md")).unwrap(),
            "changed by someone else\n"
        );

        assert_eq!(
            tool.execute("read_file", &json!({"path": "todo.md"}))
                .status,
            "ok"
        );
        let ok = tool.execute(
            "write_file",
            &json!({"path": "todo.md", "content": "fresh\n"}),
        );
        assert_eq!(ok.status, "ok");
        assert_eq!(fs::read_to_string(root.join("todo.md")).unwrap(), "fresh\n");

        write(&root, "amb.md", "aa\naa\n");
        let ambiguous = tool.execute(
            "write_file",
            &json!({"path": "amb.md", "old_text": "aa", "new_text": "bb"}),
        );
        assert_eq!(ambiguous.status, "failed");
        assert!(ambiguous.content.contains("2 次"));
        let _ = fs::remove_dir_all(&data);
    }

    struct RecordingTrasher {
        trashed: Mutex<Vec<PathBuf>>,
    }

    impl RecordingTrasher {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                trashed: Mutex::new(Vec::new()),
            })
        }

        fn count(&self) -> usize {
            self.trashed.lock().unwrap().len()
        }
    }

    impl FileTrasher for RecordingTrasher {
        fn trash(&self, path: &Path) -> Result<(), String> {
            if path.is_dir() {
                fs::remove_dir(path).map_err(|err| err.to_string())?;
            } else {
                fs::remove_file(path).map_err(|err| err.to_string())?;
            }
            self.trashed.lock().unwrap().push(path.to_path_buf());
            Ok(())
        }
    }

    #[test]
    fn delete_file_strips_verbatim_prefix_and_hides_raw_trash_error() {
        let data = temp_data_dir("trash");
        let root = workspace_dir(&data, "xiaoman");
        write(&root, "verbatim.txt", "bye");
        write(&root, "locked.txt", "keep");
        struct SilentTrasher {
            last: Mutex<Option<PathBuf>>,
        }
        impl FileTrasher for SilentTrasher {
            fn trash(&self, path: &Path) -> Result<(), String> {
                if path.is_dir() {
                    fs::remove_dir(path).map_err(|err| err.to_string())?;
                } else {
                    fs::remove_file(path).map_err(|err| err.to_string())?;
                }
                *self.last.lock().unwrap() = Some(path.to_path_buf());
                Ok(())
            }
        }
        struct FailingTrasher;
        impl FileTrasher for FailingTrasher {
            fn trash(&self, _: &Path) -> Result<(), String> {
                Err(
                    "Error during a 'trash' operation: Os { code: 5, kind: PermissionDenied }"
                        .to_string(),
                )
            }
        }
        let trasher = Arc::new(SilentTrasher {
            last: Mutex::new(None),
        });
        let mut tool = session(&data, AgentPolicy::default()).with_trasher(trasher.clone());
        let verbatim = PathBuf::from(format!(r"\\?\{}", root.join("verbatim.txt").display()));
        tool.trash_file(&verbatim).unwrap();
        let recorded = trasher.last.lock().unwrap().clone().unwrap();
        assert!(!recorded.to_string_lossy().starts_with(r"\\?\"));

        let mut failing =
            session(&data, AgentPolicy::default()).with_trasher(Arc::new(FailingTrasher));
        let result = failing.execute("delete_file", &json!({"path": "locked.txt"}));
        assert_eq!(result.status, "failed");
        assert!(!result.content.contains("Os {"));
        assert!(result.content.contains("回收站"));
        assert!(root.join("locked.txt").is_file());
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn delete_file_rejects_non_empty_dir_and_uses_isolation_trasher() {
        let data = temp_data_dir("delete");
        let root = workspace_dir(&data, "xiaoman");
        write(&root, "file.txt", "bye");
        write(&root, "nonempty/keep.txt", "keep");
        fs::create_dir_all(root.join("empty")).unwrap();
        let trasher = RecordingTrasher::new();
        let mut tool = session(&data, AgentPolicy::default()).with_trasher(trasher.clone());

        let refused = tool.execute("delete_file", &json!({"path": "nonempty"}));
        assert_eq!(refused.status, "failed");
        assert!(refused.content.contains("空文件夹"));
        assert!(root.join("nonempty/keep.txt").is_file());
        assert_eq!(trasher.count(), 0);

        let removed_file = tool.execute("delete_file", &json!({"path": "file.txt"}));
        assert_eq!(removed_file.status, "ok");
        assert!(!root.join("file.txt").exists());
        assert!(removed_file.summary.contains("已移入回收站"));

        let removed_dir = tool.execute("delete_file", &json!({"path": "empty"}));
        assert_eq!(removed_dir.status, "ok");
        assert!(!root.join("empty").exists());
        assert_eq!(trasher.count(), 2);
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn global_scope_write_and_delete_never_touch_core_data_files() {
        let data = temp_data_dir("protect");
        ensure_workspace(&data, "xiaoman").unwrap();
        fs::write(data.join("config.toml"), "keep").unwrap();
        fs::create_dir_all(data.join("data")).unwrap();
        fs::write(data.join("data/chat.db"), "db").unwrap();
        fs::create_dir_all(data.join("agents/xiaoman")).unwrap();
        fs::write(
            data.join("agents/xiaoman/policy.toml"),
            "scope = \"workspace\"",
        )
        .unwrap();
        let mut policy = AgentPolicy::default();
        policy.scope = PermissionScope::Global;
        policy.global_policy = uare_storage::policy::GlobalPolicy {
            list_dir: ToolPolicyAction::Auto,
            read_file: ToolPolicyAction::Auto,
            search_text: ToolPolicyAction::Auto,
            write_file: ToolPolicyAction::Auto,
            delete_file: ToolPolicyAction::Auto,
        };
        let trasher = RecordingTrasher::new();
        let mut tool =
            ToolSession::new(data.clone(), "xiaoman", policy, Arc::new(PathLocks::new()))
                .with_trasher(trasher.clone());
        for rel in ["config.toml", "data/chat.db", "agents/xiaoman/policy.toml"] {
            let full = data.join(rel);
            let plan = tool.plan(
                "write_file",
                &json!({"path": full.to_string_lossy(), "content": "hack"}),
            );
            assert!(
                plan.blocked.is_some(),
                "write plan should be blocked for {rel}"
            );
            let write = tool.execute(
                "write_file",
                &json!({"path": full.to_string_lossy(), "content": "hack"}),
            );
            assert_eq!(write.status, "denied");
            let delete = tool.execute("delete_file", &json!({"path": full.to_string_lossy()}));
            assert_eq!(delete.status, "denied");
            assert!(full.is_file());
        }
        assert_eq!(trasher.count(), 0);
        assert_eq!(
            fs::read_to_string(data.join("config.toml")).unwrap(),
            "keep"
        );
        let _ = fs::remove_dir_all(&data);
    }
}
