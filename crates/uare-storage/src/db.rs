use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::StorageError;

pub const CHAT_DB_DIR: &str = "data";
pub const CHAT_DB_FILE: &str = "chat.db";
pub const TITLE_MAX_CHARS: usize = 14;
pub const PREVIEW_MAX_CHARS: usize = 40;
/// `file_audit_logs` 滚动保留上限。
pub const FILE_AUDIT_LOG_LIMIT: i64 = 500;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Conversation {
    pub id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub title: String,
    pub last_message_preview: String,
    pub pinned: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub unread_count: i64,
    #[serde(default)]
    pub parent_conversation_id: Option<String>,
    #[serde(default)]
    pub forked_from_message_id: Option<i64>,
    #[serde(default)]
    pub parent_title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Message {
    pub id: i64,
    pub conversation_id: String,
    pub role: String,
    pub content: String,
    pub created_at: i64,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attachment {
    pub id: String,
    pub message_id: i64,
    pub conversation_id: String,
    pub kind: String,
    pub original_name: String,
    pub mime_type: String,
    pub rel_path: String,
    pub byte_size: i64,
    pub extracted_text: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryRevision {
    pub id: String,
    pub agent_id: String,
    pub conversation_id: String,
    pub message_id: i64,
    pub summary: String,
    pub ops_json: String,
    pub before_markdown: String,
    pub after_markdown: String,
    /// 修订落点：`memory` 表示 MEMORY.md，`journal` / `lessons` / `ideas` 表示三页冷本子。
    #[serde(default = "default_revision_target")]
    pub target: String,
    pub undone: bool,
    pub created_at: i64,
}

fn default_revision_target() -> String {
    "memory".to_string()
}

/// 伙伴级历史检索命中（`recall` 工具使用）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HistorySearchHit {
    pub conversation_id: String,
    pub conversation_title: String,
    pub message_id: i64,
    pub role: String,
    pub created_at: i64,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageToolCall {
    pub id: String,
    pub conversation_id: String,
    pub message_id: Option<i64>,
    pub tool_name: String,
    pub target_path: String,
    pub status: String,
    pub summary: String,
    pub detail_text: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileAuditLog {
    pub id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub conversation_id: String,
    pub file_path: String,
    pub action: String,
    pub diff_summary: String,
    pub created_at: i64,
}

/// 桌面版 Dream 复盘游标：每个伙伴记录上次整理到的消息 ID、日期与总结。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamState {
    pub agent_id: String,
    pub last_message_id: i64,
    pub last_dream_day: String,
    pub last_summary: String,
    pub updated_at: i64,
}

/// Dream 复盘采集用到的对话消息行（含所属会话标题）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamMessageRow {
    pub id: i64,
    pub conversation_id: String,
    pub conversation_title: String,
    pub role: String,
    pub content: String,
    pub created_at: i64,
}

/// 单个统计窗口的用量桶（今日 / 近 7 天 / 累计共用同一结构）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UsageBucket {
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cached_tokens: i64,
    pub request_count: i64,
    pub estimated_count: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UsageSummary {
    pub today: UsageBucket,
    pub last_7_days: UsageBucket,
    pub total: UsageBucket,
}

#[derive(Clone)]
pub struct ChatDb {
    inner: Arc<Mutex<Connection>>,
    path: PathBuf,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(text: &str, max: usize) -> String {
    let flat = collapse_whitespace(text);
    let mut out: String = flat.chars().take(max).collect();
    if flat.chars().count() > max {
        out.push('…');
    }
    out
}

pub fn auto_title(text: &str) -> String {
    let title = truncate_chars(text, TITLE_MAX_CHARS);
    if title.is_empty() {
        "新对话".to_string()
    } else {
        title
    }
}

pub fn preview_text(text: &str) -> String {
    truncate_chars(text, PREVIEW_MAX_CHARS)
}

fn parse_link(chars: &[char], open: usize) -> Option<(String, usize)> {
    if chars.get(open) != Some(&'[') {
        return None;
    }
    let mut close = open + 1;
    while close < chars.len() && chars[close] != ']' {
        if chars[close] == '[' {
            return None;
        }
        close += 1;
    }
    if close >= chars.len() || chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let mut end = close + 2;
    while end < chars.len() && chars[end] != ')' {
        if chars[end] == '(' {
            return None;
        }
        end += 1;
    }
    if end >= chars.len() {
        return None;
    }
    let label: String = chars[open + 1..close].iter().collect();
    Some((label, end + 1))
}

fn strip_markdown_links(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut idx = 0;
    while idx < chars.len() {
        let is_image = chars[idx] == '!' && chars.get(idx + 1) == Some(&'[');
        if is_image {
            if let Some((_, end)) = parse_link(&chars, idx + 1) {
                out.push_str("[图片]");
                idx = end;
                continue;
            }
        }
        if chars[idx] == '[' {
            if let Some((label, end)) = parse_link(&chars, idx) {
                out.push_str(&label);
                idx = end;
                continue;
            }
        }
        out.push(chars[idx]);
        idx += 1;
    }
    out
}

fn strip_line_prefix(mut line: &str) -> &str {
    line = line.trim_start();
    loop {
        if let Some(rest) = line.strip_prefix('#') {
            line = rest.trim_start();
            continue;
        }
        if let Some(rest) = line.strip_prefix('>') {
            line = rest.trim_start();
            continue;
        }
        if let Some(rest) = line.strip_prefix("- ") {
            line = rest.trim_start();
            continue;
        }
        if let Some(rest) = line.strip_prefix("* ") {
            line = rest.trim_start();
            continue;
        }
        break;
    }
    line
}

fn strip_inline_markers(text: &str) -> String {
    let mut out = text
        .replace("**", "")
        .replace("__", "")
        .replace("~~", "")
        .replace('`', "");
    out.retain(|c| c != '*');
    out
}

pub fn sanitize_preview_text(text: &str) -> String {
    let lines: Vec<String> = text
        .lines()
        .map(|line| strip_inline_markers(&strip_markdown_links(strip_line_prefix(line))))
        .collect();
    let joined = lines.join(" ");
    truncate_chars(&joined, PREVIEW_MAX_CHARS)
}

fn preview_needs_sanitize(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\n' | '\r' | '#' | '`' | '*'))
}

fn map_conversation(row: &Row<'_>) -> rusqlite::Result<Conversation> {
    let preview: String = row.get(4)?;
    let last_message_preview = if preview_needs_sanitize(&preview) {
        sanitize_preview_text(&preview)
    } else {
        truncate_chars(&preview, PREVIEW_MAX_CHARS)
    };
    Ok(Conversation {
        id: row.get(0)?,
        agent_id: row.get(1)?,
        agent_name: row.get(2)?,
        title: row.get(3)?,
        last_message_preview,
        pinned: row.get::<_, i64>(5)? != 0,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
        unread_count: row.get(8)?,
        parent_conversation_id: row.get(9)?,
        forked_from_message_id: row.get(10)?,
        parent_title: row.get(11)?,
    })
}

fn map_message(row: &Row<'_>) -> rusqlite::Result<Message> {
    Ok(Message {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        role: row.get(2)?,
        content: row.get(3)?,
        created_at: row.get(4)?,
        attachments: Vec::new(),
    })
}

const ATTACHMENT_COLUMNS: &str =
    "id, message_id, conversation_id, kind, original_name, mime_type, rel_path, byte_size, extracted_text, width, height, created_at";

fn map_attachment(row: &Row<'_>) -> rusqlite::Result<Attachment> {
    Ok(Attachment {
        id: row.get(0)?,
        message_id: row.get(1)?,
        conversation_id: row.get(2)?,
        kind: row.get(3)?,
        original_name: row.get(4)?,
        mime_type: row.get(5)?,
        rel_path: row.get(6)?,
        byte_size: row.get(7)?,
        extracted_text: row.get(8)?,
        width: row.get(9)?,
        height: row.get(10)?,
        created_at: row.get(11)?,
    })
}

const REVISION_COLUMNS: &str = "id, agent_id, conversation_id, message_id, summary, ops_json, before_markdown, after_markdown, undone, created_at, target";

fn map_revision(row: &Row<'_>) -> rusqlite::Result<MemoryRevision> {
    Ok(MemoryRevision {
        id: row.get(0)?,
        agent_id: row.get(1)?,
        conversation_id: row.get(2)?,
        message_id: row.get(3)?,
        summary: row.get(4)?,
        ops_json: row.get(5)?,
        before_markdown: row.get(6)?,
        after_markdown: row.get(7)?,
        undone: row.get::<_, i64>(8)? != 0,
        created_at: row.get(9)?,
        target: row.get(10)?,
    })
}

const TOOL_CALL_COLUMNS: &str =
    "id, conversation_id, message_id, tool_name, target_path, status, summary, detail_text, created_at";

fn map_tool_call(row: &Row<'_>) -> rusqlite::Result<MessageToolCall> {
    Ok(MessageToolCall {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        message_id: row.get(2)?,
        tool_name: row.get(3)?,
        target_path: row.get(4)?,
        status: row.get(5)?,
        summary: row.get(6)?,
        detail_text: row.get(7)?,
        created_at: row.get(8)?,
    })
}

const AUDIT_COLUMNS: &str =
    "id, agent_id, agent_name, conversation_id, file_path, action, diff_summary, created_at";

fn map_file_audit(row: &Row<'_>) -> rusqlite::Result<FileAuditLog> {
    Ok(FileAuditLog {
        id: row.get(0)?,
        agent_id: row.get(1)?,
        agent_name: row.get(2)?,
        conversation_id: row.get(3)?,
        file_path: row.get(4)?,
        action: row.get(5)?,
        diff_summary: row.get(6)?,
        created_at: row.get(7)?,
    })
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS usage_daily (
    day TEXT NOT NULL,
    model TEXT NOT NULL,
    prompt_tokens INTEGER NOT NULL DEFAULT 0,
    completion_tokens INTEGER NOT NULL DEFAULT 0,
    cached_tokens INTEGER NOT NULL DEFAULT 0,
    request_count INTEGER NOT NULL DEFAULT 0,
    estimated_count INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (day, model)
);

CREATE TABLE IF NOT EXISTS conversations (
    id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL,
    agent_name TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL,
    last_message_preview TEXT NOT NULL,
    pinned INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    unread_count INTEGER NOT NULL DEFAULT 0,
    parent_conversation_id TEXT,
    forked_from_message_id INTEGER
);

CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_messages_conversation ON messages(conversation_id, id);

CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(content, tokenize='trigram');

CREATE TRIGGER IF NOT EXISTS messages_fts_ai AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
END;

CREATE TRIGGER IF NOT EXISTS messages_fts_ad AFTER DELETE ON messages BEGIN
    DELETE FROM messages_fts WHERE rowid = old.id;
END;

CREATE TRIGGER IF NOT EXISTS messages_fts_au AFTER UPDATE OF content ON messages BEGIN
    DELETE FROM messages_fts WHERE rowid = old.id;
    INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
END;

CREATE TABLE IF NOT EXISTS message_attachments (
    id TEXT PRIMARY KEY,
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    original_name TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    byte_size INTEGER NOT NULL,
    extracted_text TEXT,
    width INTEGER,
    height INTEGER,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_attachments_message ON message_attachments(message_id);
CREATE INDEX IF NOT EXISTS idx_attachments_conversation ON message_attachments(conversation_id);

CREATE TABLE IF NOT EXISTS memory_revisions (
    id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    summary TEXT NOT NULL,
    ops_json TEXT NOT NULL,
    before_markdown TEXT NOT NULL,
    after_markdown TEXT NOT NULL,
    undone INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    target TEXT NOT NULL DEFAULT 'memory'
);

CREATE INDEX IF NOT EXISTS idx_revisions_conversation ON memory_revisions(conversation_id);
CREATE INDEX IF NOT EXISTS idx_revisions_agent ON memory_revisions(agent_id, created_at);

CREATE TABLE IF NOT EXISTS message_tool_calls (
    id TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    message_id INTEGER REFERENCES messages(id) ON DELETE CASCADE,
    tool_name TEXT NOT NULL,
    target_path TEXT NOT NULL,
    status TEXT NOT NULL,
    summary TEXT NOT NULL,
    detail_text TEXT,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tool_calls_conversation ON message_tool_calls(conversation_id, created_at);
CREATE INDEX IF NOT EXISTS idx_tool_calls_message ON message_tool_calls(message_id);

CREATE TABLE IF NOT EXISTS file_audit_logs (
    id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL,
    agent_name TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    file_path TEXT NOT NULL,
    action TEXT NOT NULL,
    diff_summary TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_file_audit_path ON file_audit_logs(file_path, created_at);

CREATE TABLE IF NOT EXISTS dream_state (
    agent_id TEXT PRIMARY KEY,
    last_message_id INTEGER NOT NULL DEFAULT 0,
    last_dream_day TEXT NOT NULL DEFAULT '',
    last_summary TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL
);
"#;

const CONVERSATION_SELECT: &str = "SELECT c.id, c.agent_id, c.agent_name, c.title, c.last_message_preview, c.pinned, c.created_at, c.updated_at, c.unread_count, c.parent_conversation_id, c.forked_from_message_id, p.title FROM conversations c LEFT JOIN conversations p ON p.id = c.parent_conversation_id";

const SEARCH_LONG_SQL: &str = "SELECT c.id FROM conversations c
     WHERE c.title LIKE ?1 ESCAPE '\\'
        OR c.agent_name LIKE ?1 ESCAPE '\\'
        OR c.id IN (
            SELECT m.conversation_id FROM messages_fts
            JOIN messages m ON m.id = messages_fts.rowid
            WHERE messages_fts MATCH ?2
        )
     ORDER BY c.pinned DESC, c.updated_at DESC, c.created_at DESC";

pub const FORK_TITLE_SUFFIX: &str = " · 分支";

const HISTORY_SNIPPET_CHARS: usize = 120;

/// 把历史消息压成一段紧凑片段：折叠空白，过长时围绕命中位置截取窗口。
fn history_snippet(content: &str, query: &str, max_chars: usize) -> String {
    let flat = content.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = flat.chars().collect();
    let total = chars.len();
    if total <= max_chars {
        return flat;
    }
    let lower: Vec<char> = flat.to_lowercase().chars().collect();
    let needle: Vec<char> = query.to_lowercase().chars().collect();
    let mut hit = None;
    if !needle.is_empty() && lower.len() >= needle.len() {
        for start in 0..=(lower.len() - needle.len()) {
            if lower[start..start + needle.len()] == needle[..] {
                hit = Some(start);
                break;
            }
        }
    }
    let anchor = hit.unwrap_or(0);
    let from = anchor
        .saturating_sub(max_chars / 4)
        .min(total.saturating_sub(max_chars));
    let to = (from + max_chars).min(total);
    let mut out: String = chars[from..to].iter().collect();
    if from > 0 {
        out.insert(0, '…');
    }
    if to < total {
        out.push('…');
    }
    out
}

fn migrate_conversation_fork(conn: &Connection) -> Result<(), StorageError> {
    for (name, ddl) in [
        (
            "parent_conversation_id",
            "ALTER TABLE conversations ADD COLUMN parent_conversation_id TEXT",
        ),
        (
            "forked_from_message_id",
            "ALTER TABLE conversations ADD COLUMN forked_from_message_id INTEGER",
        ),
    ] {
        let has_column: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('conversations') WHERE name = ?1",
            params![name],
            |row| row.get(0),
        )?;
        if has_column == 0 {
            conn.execute(ddl, [])?;
        }
    }
    Ok(())
}

fn migrate_unread_count(conn: &Connection) -> Result<(), StorageError> {
    let has_column: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('conversations') WHERE name = 'unread_count'",
        [],
        |row| row.get(0),
    )?;
    if has_column == 0 {
        conn.execute(
            "ALTER TABLE conversations ADD COLUMN unread_count INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(())
}

fn migrate_revision_target(conn: &Connection) -> Result<(), StorageError> {
    let has_column: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('memory_revisions') WHERE name = 'target'",
        [],
        |row| row.get(0),
    )?;
    if has_column == 0 {
        conn.execute(
            "ALTER TABLE memory_revisions ADD COLUMN target TEXT NOT NULL DEFAULT 'memory'",
            [],
        )?;
    }
    Ok(())
}

fn migrate_agent_name(conn: &Connection) -> Result<(), StorageError> {
    let has_column: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('conversations') WHERE name = 'agent_name'",
        [],
        |row| row.get(0),
    )?;
    if has_column == 0 {
        conn.execute(
            "ALTER TABLE conversations ADD COLUMN agent_name TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    let mut stmt =
        conn.prepare("SELECT DISTINCT agent_id FROM conversations WHERE agent_name = ''")?;
    let ids: Vec<String> = stmt
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    drop(stmt);
    for id in ids {
        let name = crate::agents::read_preset_meta(&id)
            .map(|meta| meta.name)
            .unwrap_or_else(|_| id.clone());
        conn.execute(
            "UPDATE conversations SET agent_name = ?1 WHERE agent_id = ?2 AND agent_name = ''",
            params![name, id],
        )?;
    }
    Ok(())
}

impl ChatDb {
    pub fn open(data_dir: &Path) -> Result<Self, StorageError> {
        let dir = data_dir.join(CHAT_DB_DIR);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(CHAT_DB_FILE);
        let conn = Connection::open(&path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )?;
        conn.execute_batch(SCHEMA)?;
        migrate_agent_name(&conn)?;
        migrate_unread_count(&conn)?;
        migrate_conversation_fork(&conn)?;
        migrate_revision_target(&conn)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(conn)),
            path,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn conn(&self) -> Result<MutexGuard<'_, Connection>, StorageError> {
        self.inner
            .lock()
            .map_err(|_| StorageError::Database("本地数据库暂时被占用，请稍后再试。".to_string()))
    }

    pub fn create_conversation(
        &self,
        agent_id: &str,
        agent_name: &str,
        greeting: &str,
    ) -> Result<Conversation, StorageError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let now = now_ms();
        let conv = Conversation {
            id: uuid::Uuid::new_v4().to_string(),
            agent_id: agent_id.to_string(),
            agent_name: agent_name.to_string(),
            title: agent_name.to_string(),
            last_message_preview: sanitize_preview_text(greeting),
            pinned: false,
            created_at: now,
            updated_at: now,
            unread_count: 0,
            parent_conversation_id: None,
            forked_from_message_id: None,
            parent_title: None,
        };
        tx.execute(
            "INSERT INTO conversations (id, agent_id, agent_name, title, last_message_preview, pinned, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7)",
            params![
                conv.id,
                conv.agent_id,
                conv.agent_name,
                conv.title,
                conv.last_message_preview,
                conv.created_at,
                conv.updated_at
            ],
        )?;
        if !greeting.trim().is_empty() {
            tx.execute(
                "INSERT INTO messages (conversation_id, role, content, created_at)
                 VALUES (?1, 'assistant', ?2, ?3)",
                params![conv.id, greeting, now],
            )?;
        }
        tx.commit()?;
        Ok(conv)
    }

    pub fn list_conversations(&self) -> Result<Vec<Conversation>, StorageError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "{CONVERSATION_SELECT}
             ORDER BY c.pinned DESC, c.updated_at DESC, c.created_at DESC"
        ))?;
        let rows = stmt.query_map([], map_conversation)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_conversation(&self, id: &str) -> Result<Option<Conversation>, StorageError> {
        let conn = self.conn()?;
        let conv = conn
            .query_row(
                &format!("{CONVERSATION_SELECT} WHERE c.id = ?1"),
                params![id],
                map_conversation,
            )
            .optional()?;
        Ok(conv)
    }

    fn require_conversation(conn: &Connection, id: &str) -> Result<Conversation, StorageError> {
        conn.query_row(
            &format!("{CONVERSATION_SELECT} WHERE c.id = ?1"),
            params![id],
            map_conversation,
        )
        .optional()?
        .ok_or_else(|| StorageError::Database("找不到这个对话，可能已经被删除了。".to_string()))
    }

    pub fn rename_conversation(&self, id: &str, title: &str) -> Result<Conversation, StorageError> {
        let title = collapse_whitespace(title);
        if title.is_empty() {
            return Err(StorageError::Database("对话名称不能为空。".to_string()));
        }
        let conn = self.conn()?;
        Self::require_conversation(&conn, id)?;
        conn.execute(
            "UPDATE conversations SET title = ?1 WHERE id = ?2",
            params![title, id],
        )?;
        Self::require_conversation(&conn, id)
    }

    pub fn set_pinned(&self, id: &str, pinned: bool) -> Result<Conversation, StorageError> {
        let conn = self.conn()?;
        Self::require_conversation(&conn, id)?;
        conn.execute(
            "UPDATE conversations SET pinned = ?1 WHERE id = ?2",
            params![i64::from(pinned), id],
        )?;
        Self::require_conversation(&conn, id)
    }

    pub fn delete_conversation(&self, id: &str) -> Result<bool, StorageError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let touched_rel_paths: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT DISTINCT rel_path FROM message_attachments WHERE conversation_id = ?1",
            )?;
            let rows = stmt.query_map(params![id], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        tx.execute(
            "DELETE FROM message_attachments WHERE conversation_id = ?1",
            params![id],
        )?;
        tx.execute(
            "DELETE FROM memory_revisions WHERE conversation_id = ?1",
            params![id],
        )?;
        tx.execute(
            "DELETE FROM message_tool_calls WHERE conversation_id = ?1",
            params![id],
        )?;
        tx.execute(
            "DELETE FROM messages WHERE conversation_id = ?1",
            params![id],
        )?;
        let removed = tx.execute("DELETE FROM conversations WHERE id = ?1", params![id])?;
        tx.commit()?;
        if removed > 0 {
            if crate::is_safe_id(id) && id != crate::attachments::BLOBS_DIR {
                if let Some(data_dir) = self.path.parent() {
                    let dir = data_dir.join("attachments").join(id);
                    if dir.is_dir() {
                        let _ = std::fs::remove_dir_all(dir);
                    }
                }
            }
            self.cleanup_zero_ref_blobs(&conn, &touched_rel_paths)?;
        }
        Ok(removed > 0)
    }

    /// 删会话提交后：仅当 blob 已无任何 `message_attachments` 引用时才删物理文件。
    fn cleanup_zero_ref_blobs(
        &self,
        conn: &Connection,
        rel_paths: &[String],
    ) -> Result<(), StorageError> {
        let Some(data_dir) = self
            .path
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
        else {
            return Ok(());
        };
        for rel_path in rel_paths {
            if !crate::attachments::is_blob_rel_path(rel_path) {
                continue;
            }
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM message_attachments WHERE rel_path = ?1",
                params![rel_path],
                |row| row.get(0),
            )?;
            if count == 0 {
                crate::attachments::remove_rel_file(&data_dir, rel_path);
            }
        }
        Ok(())
    }

    pub fn fork_conversation(
        &self,
        conversation_id: &str,
        message_id: i64,
    ) -> Result<Conversation, StorageError> {
        let mut conn = self.conn()?;
        let data_dir = self
            .path
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .ok_or_else(|| StorageError::Database("找不到本地附件目录。".to_string()))?;
        let now = now_ms();
        let new_id = uuid::Uuid::new_v4().to_string();
        let tx = conn.transaction()?;
        let outcome = (|| -> Result<Conversation, StorageError> {
            let source = Self::require_conversation(&tx, conversation_id)?;
            let target: Option<(String, String)> = tx
                .query_row(
                    "SELECT role, content FROM messages WHERE id = ?1 AND conversation_id = ?2",
                    params![message_id, conversation_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let (_, target_content) = target.ok_or_else(|| {
                StorageError::Database("找不到要分叉的消息，可能已经被删除了。".to_string())
            })?;
            let title = if source.title.ends_with(FORK_TITLE_SUFFIX) {
                source.title.clone()
            } else {
                format!("{}{}", source.title, FORK_TITLE_SUFFIX)
            };
            let preview = sanitize_preview_text(&target_content);
            tx.execute(
                "INSERT INTO conversations (id, agent_id, agent_name, title, last_message_preview, pinned, created_at, updated_at, unread_count, parent_conversation_id, forked_from_message_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, 0, ?8, ?9)",
                params![
                    new_id,
                    source.agent_id,
                    source.agent_name,
                    title,
                    preview,
                    now,
                    now,
                    conversation_id,
                    message_id
                ],
            )?;
            let source_messages: Vec<(i64, String, String, i64)> = {
                let mut stmt = tx.prepare(
                    "SELECT id, role, content, created_at FROM messages
                     WHERE conversation_id = ?1 AND id <= ?2 ORDER BY id ASC",
                )?;
                let rows = stmt.query_map(params![conversation_id, message_id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            let mut id_map: HashMap<i64, i64> = HashMap::new();
            for (old_id, role, content, created_at) in &source_messages {
                tx.execute(
                    "INSERT INTO messages (conversation_id, role, content, created_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![new_id, role, content, created_at],
                )?;
                id_map.insert(*old_id, tx.last_insert_rowid());
            }
            let source_calls: Vec<MessageToolCall> = {
                let mut stmt = tx.prepare(&format!(
                    "SELECT {TOOL_CALL_COLUMNS} FROM message_tool_calls
                     WHERE conversation_id = ?1 AND message_id IS NOT NULL AND message_id <= ?2
                     ORDER BY created_at ASC, id ASC"
                ))?;
                let rows = stmt.query_map(params![conversation_id, message_id], map_tool_call)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            for call in &source_calls {
                let Some(old_message_id) = call.message_id else {
                    continue;
                };
                let Some(new_message_id) = id_map.get(&old_message_id) else {
                    continue;
                };
                tx.execute(
                    "INSERT INTO message_tool_calls (id, conversation_id, message_id, tool_name, target_path, status, summary, detail_text, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        uuid::Uuid::new_v4().to_string(),
                        new_id,
                        new_message_id,
                        call.tool_name,
                        call.target_path,
                        call.status,
                        call.summary,
                        call.detail_text,
                        call.created_at
                    ],
                )?;
            }
            let source_attachments: Vec<Attachment> = {
                let mut stmt = tx.prepare(&format!(
                    "SELECT {ATTACHMENT_COLUMNS} FROM message_attachments
                     WHERE conversation_id = ?1 AND message_id <= ?2
                     ORDER BY created_at ASC, id ASC"
                ))?;
                let rows = stmt.query_map(params![conversation_id, message_id], map_attachment)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            for item in &source_attachments {
                let Some(new_message_id) = id_map.get(&item.message_id) else {
                    return Err(StorageError::Database(
                        "附件和消息对不上，分叉已经取消。".to_string(),
                    ));
                };
                let new_attachment_id = uuid::Uuid::new_v4().to_string();
                let new_rel_path = if crate::attachments::is_blob_rel_path(&item.rel_path) {
                    // 新版内容寻址 blob：父子共享同一物理文件，零拷贝。
                    item.rel_path.clone()
                } else {
                    crate::attachments::copy_attachment_file(
                        &data_dir,
                        &item.rel_path,
                        &new_id,
                        &new_attachment_id,
                    )?
                };
                tx.execute(
                    "INSERT INTO message_attachments (id, message_id, conversation_id, kind, original_name, mime_type, rel_path, byte_size, extracted_text, width, height, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    params![
                        new_attachment_id,
                        new_message_id,
                        new_id,
                        item.kind,
                        item.original_name,
                        item.mime_type,
                        new_rel_path,
                        item.byte_size,
                        item.extracted_text,
                        item.width,
                        item.height,
                        item.created_at
                    ],
                )?;
            }
            Ok(Conversation {
                id: new_id.clone(),
                agent_id: source.agent_id.clone(),
                agent_name: source.agent_name.clone(),
                title,
                last_message_preview: preview,
                pinned: false,
                created_at: now,
                updated_at: now,
                unread_count: 0,
                parent_conversation_id: Some(conversation_id.to_string()),
                forked_from_message_id: Some(message_id),
                parent_title: Some(source.title.clone()),
            })
        })();
        let created = match outcome {
            Ok(created) => created,
            Err(err) => {
                drop(tx);
                crate::attachments::remove_conversation_attachments(&data_dir, &new_id);
                return Err(err);
            }
        };
        if let Err(err) = tx.commit() {
            crate::attachments::remove_conversation_attachments(&data_dir, &new_id);
            return Err(err.into());
        }
        Ok(created)
    }

    pub fn messages(&self, conversation_id: &str) -> Result<Vec<Message>, StorageError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, conversation_id, role, content, created_at
             FROM messages WHERE conversation_id = ?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![conversation_id], map_message)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        drop(stmt);
        let attachments = Self::attachments_for_conversation_with(&conn, conversation_id)?;
        for message in &mut out {
            message.attachments = attachments
                .iter()
                .filter(|item| item.message_id == message.id)
                .cloned()
                .collect();
        }
        Ok(out)
    }

    fn attachments_for_conversation_with(
        conn: &Connection,
        conversation_id: &str,
    ) -> Result<Vec<Attachment>, StorageError> {
        let mut stmt = conn.prepare(&format!(
            "SELECT {ATTACHMENT_COLUMNS} FROM message_attachments
             WHERE conversation_id = ?1 ORDER BY created_at ASC, id ASC"
        ))?;
        let rows = stmt.query_map(params![conversation_id], map_attachment)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn attachments_for_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<Vec<Attachment>, StorageError> {
        let conn = self.conn()?;
        Self::attachments_for_conversation_with(&conn, conversation_id)
    }

    pub fn get_attachment(&self, id: &str) -> Result<Option<Attachment>, StorageError> {
        let conn = self.conn()?;
        let item = conn
            .query_row(
                &format!("SELECT {ATTACHMENT_COLUMNS} FROM message_attachments WHERE id = ?1"),
                params![id],
                map_attachment,
            )
            .optional()?;
        Ok(item)
    }

    pub fn count_attachments(&self, message_id: i64) -> Result<i64, StorageError> {
        let conn = self.conn()?;
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM message_attachments WHERE message_id = ?1",
            params![message_id],
            |row| row.get(0),
        )?)
    }

    pub fn insert_attachment(&self, item: &Attachment) -> Result<(), StorageError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO message_attachments (id, message_id, conversation_id, kind, original_name, mime_type, rel_path, byte_size, extracted_text, width, height, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                item.id,
                item.message_id,
                item.conversation_id,
                item.kind,
                item.original_name,
                item.mime_type,
                item.rel_path,
                item.byte_size,
                item.extracted_text,
                item.width,
                item.height,
                item.created_at
            ],
        )?;
        Ok(())
    }

    pub fn insert_revision(&self, item: &MemoryRevision) -> Result<(), StorageError> {
        let conn = self.conn()?;
        // 工具调用期落盘的修订暂存为 message_id = 0（等助手消息落库后再 attach），
        // 此时不存在对应 messages 行，需临时关闭外键校验，插入后立刻恢复。
        let staged = item.message_id <= 0;
        if staged {
            conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
        }
        let inserted = conn.execute(
            "INSERT INTO memory_revisions (id, agent_id, conversation_id, message_id, summary, ops_json, before_markdown, after_markdown, undone, created_at, target)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                item.id,
                item.agent_id,
                item.conversation_id,
                item.message_id,
                item.summary,
                item.ops_json,
                item.before_markdown,
                item.after_markdown,
                i64::from(item.undone),
                item.created_at,
                item.target
            ],
        );
        if staged {
            let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
        }
        inserted?;
        let excess: Vec<String> = {
            let mut stmt = conn.prepare(
                "SELECT id FROM memory_revisions WHERE agent_id = ?1
                 ORDER BY created_at DESC, rowid DESC LIMIT -1 OFFSET 30",
            )?;
            let rows = stmt.query_map(params![item.agent_id], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<String>>>()?
        };
        for old in excess {
            conn.execute("DELETE FROM memory_revisions WHERE id = ?1", params![old])?;
        }
        Ok(())
    }

    /// 把工具调用期暂存的修订记录（message_id = 0）绑定到真实落库的助手消息。
    pub fn attach_memory_revisions_to_message(
        &self,
        revision_ids: &[String],
        message_id: i64,
    ) -> Result<(), StorageError> {
        let conn = self.conn()?;
        for id in revision_ids {
            conn.execute(
                "UPDATE memory_revisions SET message_id = ?1 WHERE id = ?2 AND message_id <= 0",
                params![message_id, id],
            )?;
        }
        Ok(())
    }

    /// 基于既有 FTS5（短词回退 LIKE）检索当前伙伴的历史消息，排除当前会话。
    pub fn search_agent_history(
        &self,
        agent_id: &str,
        exclude_conversation_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<HistorySearchHit>, StorageError> {
        let query = query.trim();
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let tokens: Vec<&str> = query.split_whitespace().collect();
        let conn = self.conn()?;
        let mut hits = Vec::new();
        let select_cols =
            "SELECT m.id, m.conversation_id, c.title, m.role, m.created_at, m.content";
        // 空格分隔多词：所有词都足够长时拼为 FTS5 多词 AND 查询（短语各自加引号），
        // 否则回退逐词 LIKE AND（ESCAPE 反斜杠），保证短词也能稳定命中。
        let all_long = tokens.iter().all(|token| token.chars().count() >= 3);
        if all_long {
            let phrase = tokens
                .iter()
                .map(|token| format!("\"{}\"", token.replace('"', "\"\"")))
                .collect::<Vec<_>>()
                .join(" ");
            let mut stmt = conn.prepare(&format!(
                "{select_cols}
                 FROM messages_fts
                 JOIN messages m ON m.id = messages_fts.rowid
                 JOIN conversations c ON c.id = m.conversation_id
                 WHERE messages_fts MATCH ?1
                   AND c.agent_id = ?2
                   AND m.conversation_id != ?3
                 ORDER BY m.created_at DESC, m.id DESC
                 LIMIT ?4"
            ))?;
            let rows = stmt.query_map(
                params![phrase, agent_id, exclude_conversation_id, limit as i64],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )?;
            for row in rows {
                let (id, conv_id, title, role, created_at, content) = row?;
                hits.push(HistorySearchHit {
                    conversation_id: conv_id,
                    conversation_title: title,
                    message_id: id,
                    role,
                    created_at,
                    snippet: history_snippet(&content, query, HISTORY_SNIPPET_CHARS),
                });
            }
        } else {
            let mut clauses = Vec::new();
            let mut values: Vec<rusqlite::types::Value> = vec![
                agent_id.to_string().into(),
                exclude_conversation_id.to_string().into(),
            ];
            for token in &tokens {
                let escaped = token
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                values.push(format!("%{escaped}%").into());
                clauses.push(format!("m.content LIKE ?{} ESCAPE '\\'", values.len()));
            }
            values.push((limit as i64).into());
            let sql = format!(
                "{select_cols}
                 FROM messages m
                 JOIN conversations c ON c.id = m.conversation_id
                 WHERE c.agent_id = ?1
                   AND m.conversation_id != ?2
                   AND {}
                 ORDER BY m.created_at DESC, m.id DESC
                 LIMIT ?{}",
                clauses.join(" AND "),
                values.len()
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })?;
            for row in rows {
                let (id, conv_id, title, role, created_at, content) = row?;
                hits.push(HistorySearchHit {
                    conversation_id: conv_id,
                    conversation_title: title,
                    message_id: id,
                    role,
                    created_at,
                    snippet: history_snippet(&content, query, HISTORY_SNIPPET_CHARS),
                });
            }
        }
        Ok(hits)
    }

    /// 读取伙伴的 Dream 复盘游标；无记录时返回默认值（`last_message_id = 0`）。
    pub fn get_dream_state(&self, agent_id: &str) -> Result<DreamState, StorageError> {
        let conn = self.conn()?;
        let found = conn
            .query_row(
                "SELECT agent_id, last_message_id, last_dream_day, last_summary, updated_at
                 FROM dream_state WHERE agent_id = ?1",
                params![agent_id],
                |row| {
                    Ok(DreamState {
                        agent_id: row.get(0)?,
                        last_message_id: row.get(1)?,
                        last_dream_day: row.get(2)?,
                        last_summary: row.get(3)?,
                        updated_at: row.get(4)?,
                    })
                },
            )
            .optional()?;
        Ok(found.unwrap_or_else(|| DreamState {
            agent_id: agent_id.to_string(),
            last_message_id: 0,
            last_dream_day: String::new(),
            last_summary: String::new(),
            updated_at: 0,
        }))
    }

    /// 写入或更新伙伴的 Dream 复盘游标。
    pub fn upsert_dream_state(
        &self,
        agent_id: &str,
        last_message_id: i64,
        last_dream_day: &str,
        last_summary: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO dream_state (agent_id, last_message_id, last_dream_day, last_summary, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(agent_id) DO UPDATE SET
                last_message_id = ?2,
                last_dream_day = ?3,
                last_summary = ?4,
                updated_at = ?5",
            params![agent_id, last_message_id, last_dream_day, last_summary, now_ms()],
        )?;
        Ok(())
    }

    /// 采集 Dream 候选消息：该伙伴 `id > after_message_id` 的 user/assistant 非空消息，
    /// 取最近 `limit` 条后翻转回时间正序（新对话优先且时间正序返回）。
    pub fn list_messages_for_dream(
        &self,
        agent_id: &str,
        after_message_id: i64,
        limit: usize,
    ) -> Result<Vec<DreamMessageRow>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT m.id, m.conversation_id, c.title, m.role, m.content, m.created_at
             FROM messages m
             JOIN conversations c ON c.id = m.conversation_id
             WHERE c.agent_id = ?1
               AND m.id > ?2
               AND m.role IN ('user', 'assistant')
               AND TRIM(m.content) != ''
             ORDER BY m.id DESC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![agent_id, after_message_id, limit as i64], |row| {
            Ok(DreamMessageRow {
                id: row.get(0)?,
                conversation_id: row.get(1)?,
                conversation_title: row.get(2)?,
                role: row.get(3)?,
                content: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;
        let mut out = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        out.reverse();
        Ok(out)
    }

    pub fn get_revision(&self, id: &str) -> Result<Option<MemoryRevision>, StorageError> {
        let conn = self.conn()?;
        let item = conn
            .query_row(
                &format!("SELECT {REVISION_COLUMNS} FROM memory_revisions WHERE id = ?1"),
                params![id],
                map_revision,
            )
            .optional()?;
        Ok(item)
    }

    pub fn mark_revision_undone(&self, id: &str) -> Result<(), StorageError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE memory_revisions SET undone = 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn conversation_revisions(
        &self,
        conversation_id: &str,
    ) -> Result<Vec<MemoryRevision>, StorageError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {REVISION_COLUMNS} FROM memory_revisions
             WHERE conversation_id = ?1 ORDER BY created_at ASC, id ASC"
        ))?;
        let rows = stmt.query_map(params![conversation_id], map_revision)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn add_user_message(
        &self,
        conversation_id: &str,
        content: &str,
        agent_name: &str,
    ) -> Result<(Message, Conversation), StorageError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let mut conv = Self::require_conversation(&tx, conversation_id)?;
        let prior_user_count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM messages WHERE conversation_id = ?1 AND role = 'user'",
            params![conversation_id],
            |row| row.get(0),
        )?;
        if prior_user_count == 0 && conv.title == agent_name {
            let next_title = auto_title(content);
            tx.execute(
                "UPDATE conversations SET title = ?1 WHERE id = ?2",
                params![next_title, conversation_id],
            )?;
            conv.title = next_title;
        }
        let now = now_ms();
        tx.execute(
            "INSERT INTO messages (conversation_id, role, content, created_at)
             VALUES (?1, 'user', ?2, ?3)",
            params![conversation_id, content, now],
        )?;
        let message_id = tx.last_insert_rowid();
        let preview = sanitize_preview_text(content);
        tx.execute(
            "UPDATE conversations
             SET last_message_preview = ?1, updated_at = ?2
             WHERE id = ?3",
            params![preview, now, conversation_id],
        )?;
        tx.commit()?;
        conv.last_message_preview = preview;
        conv.updated_at = now;
        Ok((
            Message {
                id: message_id,
                conversation_id: conversation_id.to_string(),
                role: "user".to_string(),
                content: content.to_string(),
                created_at: now,
                attachments: Vec::new(),
            },
            conv,
        ))
    }

    pub fn add_assistant_message(
        &self,
        conversation_id: &str,
        content: &str,
        increment_unread: bool,
    ) -> Result<(Message, Conversation, i64), StorageError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let mut conv = Self::require_conversation(&tx, conversation_id)?;
        let now = now_ms();
        tx.execute(
            "INSERT INTO messages (conversation_id, role, content, created_at)
             VALUES (?1, 'assistant', ?2, ?3)",
            params![conversation_id, content, now],
        )?;
        let message_id = tx.last_insert_rowid();
        let preview = sanitize_preview_text(content);
        let bump = i64::from(increment_unread);
        tx.execute(
            "UPDATE conversations
             SET last_message_preview = ?1, updated_at = ?2, unread_count = unread_count + ?3
             WHERE id = ?4",
            params![preview, now, bump, conversation_id],
        )?;
        let total_unread = Self::sum_unread(&tx)?;
        tx.commit()?;
        conv.last_message_preview = preview;
        conv.updated_at = now;
        conv.unread_count += bump;
        Ok((
            Message {
                id: message_id,
                conversation_id: conversation_id.to_string(),
                role: "assistant".to_string(),
                content: content.to_string(),
                created_at: now,
                attachments: Vec::new(),
            },
            conv,
            total_unread,
        ))
    }

    fn sum_unread(conn: &Connection) -> Result<i64, StorageError> {
        Ok(conn.query_row(
            "SELECT COALESCE(SUM(unread_count), 0) FROM conversations",
            [],
            |row| row.get(0),
        )?)
    }

    pub fn clear_unread(&self, conversation_id: &str) -> Result<i64, StorageError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE conversations SET unread_count = 0 WHERE id = ?1",
            params![conversation_id],
        )?;
        let total_unread = Self::sum_unread(&tx)?;
        tx.commit()?;
        Ok(total_unread)
    }

    pub fn total_unread_count(&self) -> Result<i64, StorageError> {
        let conn = self.conn()?;
        Self::sum_unread(&conn)
    }

    pub fn last_user_message(
        &self,
        conversation_id: &str,
    ) -> Result<Option<Message>, StorageError> {
        let conn = self.conn()?;
        let msg = conn
            .query_row(
                "SELECT id, conversation_id, role, content, created_at
                 FROM messages WHERE conversation_id = ?1 AND role = 'user'
                 ORDER BY id DESC LIMIT 1",
                params![conversation_id],
                map_message,
            )
            .optional()?;
        Ok(msg)
    }

    pub fn count_user_messages(&self, agent_id: &str) -> Result<i64, StorageError> {
        let conn = self.conn()?;
        let count = conn.query_row(
            "SELECT COUNT(*) FROM messages m
             JOIN conversations c ON c.id = m.conversation_id
             WHERE m.role = 'user' AND c.agent_id = ?1",
            params![agent_id],
            |row| row.get(0),
        )?;
        Ok(count)
    }

    pub fn search_conversations(&self, keyword: &str) -> Result<Vec<String>, StorageError> {
        let keyword = keyword.trim();
        if keyword.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn()?;
        let escaped = keyword
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        let mut out = Vec::new();
        if keyword.chars().count() >= 3 {
            let phrase = format!("\"{}\"", keyword.replace('"', "\"\""));
            let mut stmt = conn.prepare(SEARCH_LONG_SQL)?;
            let rows = stmt.query_map(params![pattern, phrase], |row| row.get::<_, String>(0))?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT c.id FROM conversations c
                 WHERE c.title LIKE ?1 ESCAPE '\\'
                    OR c.agent_name LIKE ?1 ESCAPE '\\'
                    OR c.id IN (
                        SELECT DISTINCT conversation_id FROM messages
                        WHERE content LIKE ?1 ESCAPE '\\'
                    )
                 ORDER BY c.pinned DESC, c.updated_at DESC, c.created_at DESC",
            )?;
            let rows = stmt.query_map(params![pattern], |row| row.get::<_, String>(0))?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn add_tool_call(
        &self,
        conversation_id: &str,
        tool_name: &str,
        target_path: &str,
        status: &str,
        summary: &str,
        detail_text: Option<&str>,
    ) -> Result<MessageToolCall, StorageError> {
        let conn = self.conn()?;
        Self::require_conversation(&conn, conversation_id)?;
        let call = MessageToolCall {
            id: uuid::Uuid::new_v4().to_string(),
            conversation_id: conversation_id.to_string(),
            message_id: None,
            tool_name: tool_name.to_string(),
            target_path: target_path.to_string(),
            status: status.to_string(),
            summary: summary.to_string(),
            detail_text: detail_text.map(|text| text.to_string()),
            created_at: now_ms(),
        };
        conn.execute(
            "INSERT INTO message_tool_calls
             (id, conversation_id, message_id, tool_name, target_path, status, summary, detail_text, created_at)
             VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                call.id,
                call.conversation_id,
                call.tool_name,
                call.target_path,
                call.status,
                call.summary,
                call.detail_text,
                call.created_at
            ],
        )?;
        Ok(call)
    }

    pub fn update_tool_call(
        &self,
        id: &str,
        status: &str,
        summary: &str,
        detail_text: Option<&str>,
    ) -> Result<(), StorageError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE message_tool_calls SET status = ?1, summary = ?2, detail_text = ?3 WHERE id = ?4",
            params![status, summary, detail_text, id],
        )?;
        Ok(())
    }

    pub fn attach_tool_calls_to_message(
        &self,
        conversation_id: &str,
        message_id: i64,
    ) -> Result<usize, StorageError> {
        let conn = self.conn()?;
        let changed = conn.execute(
            "UPDATE message_tool_calls SET message_id = ?1 WHERE conversation_id = ?2 AND message_id IS NULL",
            params![message_id, conversation_id],
        )?;
        Ok(changed)
    }

    pub fn tool_calls(&self, conversation_id: &str) -> Result<Vec<MessageToolCall>, StorageError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {TOOL_CALL_COLUMNS} FROM message_tool_calls
             WHERE conversation_id = ?1 ORDER BY created_at ASC, rowid ASC"
        ))?;
        let rows = stmt.query_map(params![conversation_id], map_tool_call)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn record_file_audit(
        &self,
        agent_id: &str,
        agent_name: &str,
        conversation_id: &str,
        file_path: &str,
        action: &str,
        diff_summary: &str,
    ) -> Result<FileAuditLog, StorageError> {
        let conn = self.conn()?;
        let log = FileAuditLog {
            id: uuid::Uuid::new_v4().to_string(),
            agent_id: agent_id.to_string(),
            agent_name: agent_name.to_string(),
            conversation_id: conversation_id.to_string(),
            file_path: file_path.to_string(),
            action: action.to_string(),
            diff_summary: diff_summary.to_string(),
            created_at: now_ms(),
        };
        conn.execute(
            "INSERT INTO file_audit_logs
             (id, agent_id, agent_name, conversation_id, file_path, action, diff_summary, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                log.id,
                log.agent_id,
                log.agent_name,
                log.conversation_id,
                log.file_path,
                log.action,
                log.diff_summary,
                log.created_at
            ],
        )?;
        // 滚动上限：只保留最近 FILE_AUDIT_LOG_LIMIT 条，防止表无限膨胀。
        conn.execute(
            "DELETE FROM file_audit_logs WHERE rowid NOT IN (
                 SELECT rowid FROM file_audit_logs ORDER BY rowid DESC LIMIT ?1
             )",
            params![FILE_AUDIT_LOG_LIMIT],
        )?;
        Ok(log)
    }

    pub fn find_recent_other_agent_edit(
        &self,
        file_path: &str,
        current_agent_id: &str,
        within_secs: i64,
    ) -> Result<Option<FileAuditLog>, StorageError> {
        let conn = self.conn()?;
        let since = now_ms() - within_secs.max(0) * 1000;
        let mut stmt = conn.prepare(&format!(
            "SELECT {AUDIT_COLUMNS} FROM file_audit_logs
             WHERE file_path = ?1 AND agent_id != ?2 AND created_at >= ?3
             ORDER BY created_at DESC, rowid DESC LIMIT 1"
        ))?;
        let mut rows =
            stmt.query_map(params![file_path, current_agent_id, since], map_file_audit)?;
        let found = rows.next().transpose()?;
        Ok(found)
    }

    /// 原子累加一条用量记录；全零输入直接跳过，`cached_tokens` 钳位到 `0..=prompt_tokens`。
    pub fn record_usage(
        &self,
        day: &str,
        model: &str,
        prompt_tokens: i64,
        completion_tokens: i64,
        cached_tokens: i64,
        request_count: i64,
        estimated_count: i64,
    ) -> Result<(), StorageError> {
        if prompt_tokens <= 0
            && completion_tokens <= 0
            && request_count <= 0
            && estimated_count <= 0
        {
            return Ok(());
        }
        let prompt = prompt_tokens.max(0);
        let completion = completion_tokens.max(0);
        let cached = cached_tokens.clamp(0, prompt);
        // 强制不变量：request_count 恒 >= estimated_count（纯估算请求同样计入总请求数）。
        let est = estimated_count.max(0);
        let req = request_count.max(est);
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO usage_daily
                (day, model, prompt_tokens, completion_tokens, cached_tokens, request_count, estimated_count, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(day, model) DO UPDATE SET
                prompt_tokens = prompt_tokens + ?3,
                completion_tokens = completion_tokens + ?4,
                cached_tokens = cached_tokens + ?5,
                request_count = request_count + ?6,
                estimated_count = estimated_count + ?7,
                updated_at = ?8",
            params![day, model, prompt, completion, cached, req, est, now_ms()],
        )?;
        Ok(())
    }

    /// 汇总三个窗口：`today`（`day = ?`）、`last_7_days`（`day >= ?`，含今日共 7 个自然日）与全表。
    pub fn get_usage_summary(
        &self,
        today: &str,
        seven_days_ago: &str,
    ) -> Result<UsageSummary, StorageError> {
        let conn = self.conn()?;
        const USAGE_SUM_SELECT: &str =
            "SELECT COALESCE(SUM(prompt_tokens), 0), COALESCE(SUM(completion_tokens), 0), \
             COALESCE(SUM(cached_tokens), 0), COALESCE(SUM(request_count), 0), \
             COALESCE(SUM(estimated_count), 0) FROM usage_daily";
        let map = |row: &Row<'_>| -> rusqlite::Result<UsageBucket> {
            Ok(UsageBucket {
                prompt_tokens: row.get(0)?,
                completion_tokens: row.get(1)?,
                cached_tokens: row.get(2)?,
                request_count: row.get(3)?,
                estimated_count: row.get(4)?,
            })
        };
        Ok(UsageSummary {
            today: conn.query_row(
                &format!("{USAGE_SUM_SELECT} WHERE day = ?1"),
                params![today],
                map,
            )?,
            last_7_days: conn.query_row(
                &format!("{USAGE_SUM_SELECT} WHERE day >= ?1"),
                params![seven_days_ago],
                map,
            )?,
            total: conn.query_row(&format!("{USAGE_SUM_SELECT}"), [], map)?,
        })
    }

    /// 清空全部本地用量记录（设置页「清零」按钮）。
    pub fn clear_usage(&self) -> Result<(), StorageError> {
        let conn = self.conn()?;
        conn.execute("DELETE FROM usage_daily", [])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-db-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn open_enables_wal_foreign_keys_and_creates_tables() {
        let dir = temp_dir("wal");
        let db = ChatDb::open(&dir).unwrap();
        assert!(dir.join("data/chat.db").is_file());
        let conn = db.conn().unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "wal");
        let fk: i64 = conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .unwrap();
        assert_eq!(fk, 1);
        for table in ["conversations", "messages", "messages_fts"] {
            let found: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE name = ?1",
                    params![table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(found, 1, "missing table {table}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn conversation_lifecycle_auto_title_preview_and_manual_rename() {
        let dir = temp_dir("lifecycle");
        let db = ChatDb::open(&dir).unwrap();

        let conv = db
            .create_conversation(
                "default",
                "小芽",
                "嗨，我是小芽！今天也来陪你一起把想做的事理清楚～",
            )
            .unwrap();
        assert_eq!(conv.title, "小芽");
        assert!(conv.last_message_preview.starts_with("嗨，我是小芽"));
        assert_eq!(db.messages(&conv.id).unwrap().len(), 1);

        let long_text = "  帮我   规划一下\n这个周末的两天短途行程，顺便看看天气  ";
        let (user_msg, updated) = db.add_user_message(&conv.id, long_text, "小芽").unwrap();
        assert_eq!(user_msg.role, "user");
        let expected_title: String = long_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(14)
            .collect();
        assert_eq!(updated.title, format!("{expected_title}…"));
        assert_eq!(updated.title.chars().count(), 15);
        assert!(!updated.last_message_preview.contains('\n'));

        let (_, after_reply, _) = db
            .add_assistant_message(&conv.id, "第一天去古镇，第二天去爬山。", false)
            .unwrap();
        assert_eq!(
            after_reply.last_message_preview,
            "第一天去古镇，第二天去爬山。"
        );
        assert!(after_reply.updated_at >= after_reply.created_at);

        db.rename_conversation(&conv.id, "周末计划").unwrap();
        let manual = db.create_conversation("default", "小芽", "你好").unwrap();
        db.rename_conversation(&manual.id, "我的专属对话").unwrap();
        let (_, manual_after) = db
            .add_user_message(&manual.id, "这是第一条消息，不应该覆盖手动标题", "小芽")
            .unwrap();
        assert_eq!(manual_after.title, "我的专属对话");

        let pinned = db.set_pinned(&conv.id, true).unwrap();
        assert!(pinned.pinned);
        let listed = db.list_conversations().unwrap();
        assert_eq!(listed[0].id, conv.id);
        assert_eq!(listed.len(), 2);
        assert!(db.get_conversation("missing").unwrap().is_none());
        assert!(matches!(
            db.rename_conversation(&conv.id, "   "),
            Err(StorageError::Database(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fts_matches_and_cascades_on_delete() {
        let dir = temp_dir("fts");
        let db = ChatDb::open(&dir).unwrap();
        let a = db.create_conversation("default", "小芽", "你好").unwrap();
        let b = db.create_conversation("default", "小芽", "你好").unwrap();
        db.add_user_message(&a.id, "周末想去杭州西湖边散步", "小芽")
            .unwrap();
        db.add_user_message(&b.id, "帮我写一份 Rust 项目清单", "小芽")
            .unwrap();

        assert_eq!(db.search_conversations("西湖").unwrap(), vec![a.id.clone()]);
        assert_eq!(db.search_conversations("Rust").unwrap(), vec![b.id.clone()]);
        assert_eq!(
            db.search_conversations("杭州西湖边").unwrap(),
            vec![a.id.clone()]
        );
        assert!(db
            .search_conversations("不存在的关键词")
            .unwrap()
            .is_empty());
        assert!(db.search_conversations("   ").unwrap().is_empty());

        db.rename_conversation(&b.id, "杭州周末计划").unwrap();
        let title_hits = db.search_conversations("周末").unwrap();
        assert_eq!(title_hits.len(), 2);
        assert!(title_hits.contains(&a.id));
        assert!(title_hits.contains(&b.id));
        assert_eq!(
            db.search_conversations("杭州周末计划").unwrap(),
            vec![b.id.clone()]
        );

        assert!(db.delete_conversation(&a.id).unwrap());
        assert!(db.messages(&a.id).unwrap().is_empty());
        assert!(db.search_conversations("西湖").unwrap().is_empty());
        let fts_rows: i64 = db
            .conn()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM messages_fts", [], |row| row.get(0))
            .unwrap();
        assert_eq!(fts_rows, 2);
        assert_eq!(db.count_user_messages("default").unwrap(), 1);

        let c = db.create_conversation("default", "小芽", "你好").unwrap();
        db.add_user_message(&c.id, "周末去公园玩", "小芽").unwrap();
        assert_eq!(db.search_conversations("公园").unwrap(), vec![c.id.clone()]);
        assert_eq!(
            db.search_conversations("去公园").unwrap(),
            vec![c.id.clone()]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_keyword_search_plan_uses_fts_instead_of_messages_like_scan() {
        let dir = temp_dir("fts-plan");
        let db = ChatDb::open(&dir).unwrap();
        let conv = db
            .create_conversation("default", "小芽", "杭州周末")
            .unwrap();
        db.add_user_message(&conv.id, "周末想去杭州西湖边散步", "小芽")
            .unwrap();

        let keyword = "杭州西湖边";
        let phrase = format!("\"{}\"", keyword.replace('"', "\"\""));
        let conn = db.conn().unwrap();
        let mut stmt = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {SEARCH_LONG_SQL}"))
            .unwrap();
        let details: Vec<String> = stmt
            .query_map(params![format!("%{keyword}%"), phrase], |row| {
                row.get::<_, String>(3)
            })
            .unwrap()
            .map(|row| row.unwrap())
            .collect();
        let joined = details.join("\n").to_lowercase();
        assert!(joined.contains("messages_fts"), "plan={joined}");
        for line in &details {
            let lower = line.to_lowercase();
            let scans_messages_table =
                lower.contains("scan messages") && !lower.contains("messages_fts");
            assert!(!scans_messages_table, "plan still scans messages: {line}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_returns_all_agents_ordered_by_pinned_then_updated() {
        let dir = temp_dir("all-agents");
        let db = ChatDb::open(&dir).unwrap();
        let a = db.create_conversation("default", "小芽", "你好").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = db.create_conversation("xiaoman", "小满", "你好").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let c = db.create_conversation("xiaoman", "小满", "你好").unwrap();
        assert_eq!(a.agent_name, "小芽");
        assert_eq!(b.agent_name, "小满");

        std::thread::sleep(std::time::Duration::from_millis(2));
        db.add_user_message(&a.id, "小芽这边的新消息", "小芽")
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        db.add_user_message(&c.id, "小满最新一条", "小满").unwrap();

        let list = db.list_conversations().unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].id, c.id);
        assert_eq!(list[1].id, a.id);
        assert_eq!(list[2].id, b.id);
        assert!(list.iter().any(|item| item.agent_id == "default"));
        assert!(list.iter().any(|item| item.agent_id == "xiaoman"));

        db.set_pinned(&b.id, true).unwrap();
        let pinned_first = db.list_conversations().unwrap();
        assert_eq!(pinned_first[0].id, b.id);
        assert_eq!(pinned_first.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_crosses_agents_for_short_words_and_partner_names() {
        let dir = temp_dir("cross-search");
        let db = ChatDb::open(&dir).unwrap();
        let a = db.create_conversation("default", "小芽", "你好").unwrap();
        let b = db.create_conversation("xiaoman", "小满", "你好").unwrap();
        db.add_user_message(&a.id, "今天天气不错", "小芽").unwrap();
        db.add_user_message(&b.id, "帮我看看代码", "小满").unwrap();

        assert_eq!(db.search_conversations("小满").unwrap(), vec![b.id.clone()]);
        assert_eq!(db.search_conversations("小芽").unwrap(), vec![a.id.clone()]);
        assert_eq!(db.search_conversations("代码").unwrap(), vec![b.id.clone()]);
        assert_eq!(db.search_conversations("天气").unwrap(), vec![a.id.clone()]);
        assert_eq!(
            db.search_conversations("帮我看看").unwrap(),
            vec![b.id.clone()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_preview_text_strips_markdown_markers_and_keeps_chinese_intact() {
        assert_eq!(
            sanitize_preview_text("一拳超人的男主角叫**埼玉**"),
            "一拳超人的男主角叫埼玉"
        );
        let messy = "# 标题\n**重点**内容带`行内代码`和[链接](https://example.com/a)\n- 列表项 ~~旧~~\n> 引用\n![图](https://x/y.png)";
        let cleaned = sanitize_preview_text(messy);
        assert_eq!(
            cleaned,
            "标题 重点内容带行内代码和链接 列表项 旧 引用 [图片]"
        );
        assert!(!cleaned.contains('#'));
        assert!(!cleaned.contains('*'));
        assert!(!cleaned.contains('`'));
        assert!(!cleaned.contains('\n'));
        assert!(!cleaned.contains("example.com"));

        let long = sanitize_preview_text(&"汉字".repeat(40));
        assert!(long.ends_with('…'));
        assert_eq!(long.chars().count(), PREVIEW_MAX_CHARS + 1);
        assert!(long
            .trim_end_matches('…')
            .chars()
            .all(|c| c == '汉' || c == '字'));
    }

    #[test]
    fn title_and_preview_truncate_by_chars() {
        assert_eq!(auto_title("   \n  "), "新对话");
        let exact = "字".repeat(14);
        assert_eq!(auto_title(&exact), exact);
        let over = "字".repeat(15);
        assert_eq!(auto_title(&over), format!("{}…", "字".repeat(14)));
        let p = preview_text(&"字".repeat(45));
        assert_eq!(p.chars().count(), 41);
        assert!(p.ends_with('…'));
    }

    #[test]
    fn legacy_database_gains_unread_count_with_idempotent_migration() {
        let dir = temp_dir("unread-migration");
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let path = data.join("chat.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE conversations (
                    id TEXT PRIMARY KEY,
                    agent_id TEXT NOT NULL,
                    agent_name TEXT NOT NULL DEFAULT '',
                    title TEXT NOT NULL,
                    last_message_preview TEXT NOT NULL,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                CREATE TABLE messages (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                    role TEXT NOT NULL,
                    content TEXT NOT NULL,
                    created_at INTEGER NOT NULL
                );
                INSERT INTO conversations (id, agent_id, agent_name, title, last_message_preview, pinned, created_at, updated_at)
                VALUES ('legacy', 'default', '小芽', '老对话', '你好', 0, 1, 1);",
            )
            .unwrap();
        }

        let db = ChatDb::open(&dir).unwrap();
        let conv = db.get_conversation("legacy").unwrap().unwrap();
        assert_eq!(conv.unread_count, 0);
        assert_eq!(db.total_unread_count().unwrap(), 0);
        drop(db);

        let reopened = ChatDb::open(&dir).unwrap();
        let again = reopened.get_conversation("legacy").unwrap().unwrap();
        assert_eq!(again.unread_count, 0);
        let columns: i64 = reopened
            .conn()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('conversations') WHERE name = 'unread_count'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn assistant_reply_unread_transaction_accumulates_and_reconciles() {
        let dir = temp_dir("unread-tx");
        let db = ChatDb::open(&dir).unwrap();
        let a = db.create_conversation("default", "小芽", "你好").unwrap();
        let b = db.create_conversation("default", "小芽", "你好").unwrap();
        assert_eq!(a.unread_count, 0);

        let (msg, conv_a, total) = db.add_assistant_message(&a.id, "后台回复一", true).unwrap();
        assert_eq!(msg.role, "assistant");
        assert_eq!(conv_a.unread_count, 1);
        assert_eq!(conv_a.last_message_preview, "后台回复一");
        assert_eq!(total, 1);

        let (_, conv_a, total) = db.add_assistant_message(&a.id, "后台回复二", true).unwrap();
        assert_eq!(conv_a.unread_count, 2);
        assert_eq!(total, 2);

        let (_, conv_b, total) = db.add_assistant_message(&b.id, "前台回复", false).unwrap();
        assert_eq!(conv_b.unread_count, 0);
        assert_eq!(total, 2);
        assert_eq!(db.total_unread_count().unwrap(), 2);
        assert_eq!(db.get_conversation(&a.id).unwrap().unwrap().unread_count, 2);
        assert_eq!(db.messages(&a.id).unwrap().len(), 3);

        let remaining = db.clear_unread(&a.id).unwrap();
        assert_eq!(remaining, 0);
        assert_eq!(db.get_conversation(&a.id).unwrap().unwrap().unread_count, 0);
        assert_eq!(db.total_unread_count().unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleting_unread_conversation_lowers_total_unread() {
        let dir = temp_dir("unread-delete");
        let db = ChatDb::open(&dir).unwrap();
        let a = db.create_conversation("default", "小芽", "你好").unwrap();
        let b = db.create_conversation("default", "小芽", "你好").unwrap();
        db.add_assistant_message(&a.id, "未读一", true).unwrap();
        db.add_assistant_message(&b.id, "未读二", true).unwrap();
        db.add_assistant_message(&b.id, "未读三", true).unwrap();
        assert_eq!(db.total_unread_count().unwrap(), 3);

        assert!(db.delete_conversation(&b.id).unwrap());
        assert_eq!(db.total_unread_count().unwrap(), 1);
        assert!(db.get_conversation(&b.id).unwrap().is_none());
        assert_eq!(db.get_conversation(&a.id).unwrap().unwrap().unread_count, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_calls_attach_to_message_and_cascade_on_conversation_delete() {
        let dir = temp_dir("tool-calls");
        let db = ChatDb::open(&dir).unwrap();
        let conv = db.create_conversation("xiaoman", "小满", "你好").unwrap();
        let row = db
            .add_tool_call(
                &conv.id,
                "read_file",
                r"workspaces\xiaoman\notes.md",
                "running",
                "正在查看",
                None,
            )
            .unwrap();
        assert_eq!(row.message_id, None);
        db.update_tool_call(&row.id, "ok", "已查看 notes.md", Some("第一行"))
            .unwrap();
        let (message, _, _) = db.add_assistant_message(&conv.id, "看过了", false).unwrap();
        let attached = db
            .attach_tool_calls_to_message(&conv.id, message.id)
            .unwrap();
        assert_eq!(attached, 1);
        let calls = db.tool_calls(&conv.id).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].message_id, Some(message.id));
        assert_eq!(calls[0].status, "ok");
        assert_eq!(calls[0].detail_text.as_deref(), Some("第一行"));

        assert!(db.delete_conversation(&conv.id).unwrap());
        assert!(db.tool_calls(&conv.id).unwrap().is_empty());
        let conn = db.conn().unwrap();
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM message_tool_calls", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(left, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_audit_logs_warn_about_other_agent_within_24_hours() {
        let dir = temp_dir("audit");
        let db = ChatDb::open(&dir).unwrap();
        let path = r"d:\notes\todo.md";
        db.record_file_audit("xiaoman", "小满", "conv-a", path, "write", "+1 -1")
            .unwrap();
        let hit = db
            .find_recent_other_agent_edit(path, "default", 86400)
            .unwrap()
            .expect("other agent edit should be found");
        assert_eq!(hit.agent_name, "小满");
        assert!(db
            .find_recent_other_agent_edit(path, "xiaoman", 86400)
            .unwrap()
            .is_none());
        assert!(db
            .find_recent_other_agent_edit(r"d:\notes\other.md", "default", 86400)
            .unwrap()
            .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_audit_ignores_edits_older_than_window() {
        let dir = temp_dir("audit-old");
        let db = ChatDb::open(&dir).unwrap();
        let path = r"d:\notes\todo.md";
        db.record_file_audit("xiaoman", "小满", "conv-a", path, "write", "+1")
            .unwrap();
        let conn = db.conn().unwrap();
        conn.execute(
            "UPDATE file_audit_logs SET created_at = created_at - 90000000",
            [],
        )
        .unwrap();
        drop(conn);
        assert!(db
            .find_recent_other_agent_edit(path, "default", 86400)
            .unwrap()
            .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn usage_daily_upserts_accumulate_and_window_summaries_work() {
        let dir = temp_dir("usage");
        let db = ChatDb::open(&dir).unwrap();
        // 空表返回全 0。
        let empty = db.get_usage_summary("2026-01-02", "2025-12-27").unwrap();
        assert_eq!(empty, UsageSummary::default());

        db.record_usage("2026-01-01", "m1", 100, 50, 20, 1, 0)
            .unwrap();
        // 同日同模型 UPSERT 累加。
        db.record_usage("2026-01-01", "m1", 30, 10, 5, 1, 0)
            .unwrap();
        db.record_usage("2026-01-02", "m2", 200, 80, 0, 2, 1)
            .unwrap();
        // 窗口外的旧日期不计入 last_7_days。
        db.record_usage("2025-12-20", "m3", 10, 2, 0, 1, 0).unwrap();
        // cached_tokens 钳位到 prompt_tokens。
        db.record_usage("2026-01-02", "m2", 40, 5, 999, 0, 0)
            .unwrap();
        // 全零输入是 no-op。
        db.record_usage("2026-01-03", "m1", 0, 0, 0, 0, 0).unwrap();

        let summary = db.get_usage_summary("2026-01-02", "2025-12-27").unwrap();
        assert_eq!(summary.today.prompt_tokens, 240);
        assert_eq!(summary.today.completion_tokens, 85);
        assert_eq!(summary.today.cached_tokens, 40);
        assert_eq!(summary.today.request_count, 2);
        assert_eq!(summary.today.estimated_count, 1);
        assert_eq!(summary.last_7_days.prompt_tokens, 370);
        assert_eq!(summary.last_7_days.cached_tokens, 65);
        assert_eq!(summary.last_7_days.request_count, 4);
        assert_eq!(summary.total.prompt_tokens, 380);
        assert_eq!(summary.total.completion_tokens, 147);
        assert_eq!(summary.total.request_count, 5);
        assert_eq!(summary.total.estimated_count, 1);

        // 纯估算记录：估算请求也计入 request_count，且恒 >= estimated_count。
        db.record_usage("2026-01-02", "m2", 0, 0, 0, 0, 1).unwrap();
        let est_summary = db.get_usage_summary("2026-01-02", "2025-12-27").unwrap();
        assert_eq!(est_summary.today.request_count, 3);
        assert_eq!(est_summary.today.estimated_count, 2);
        assert!(est_summary.today.request_count >= est_summary.today.estimated_count);

        db.clear_usage().unwrap();
        let cleared = db.get_usage_summary("2026-01-02", "2025-12-27").unwrap();
        assert_eq!(cleared, UsageSummary::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn legacy_conversations_table_gains_fork_columns_idempotently() {
        let dir = temp_dir("fork-migrate");
        std::fs::create_dir_all(dir.join("data")).unwrap();
        {
            let conn = Connection::open(dir.join("data/chat.db")).unwrap();
            conn.execute_batch(
                "CREATE TABLE conversations (
                    id TEXT PRIMARY KEY,
                    agent_id TEXT NOT NULL,
                    agent_name TEXT NOT NULL DEFAULT '',
                    title TEXT NOT NULL,
                    last_message_preview TEXT NOT NULL,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL,
                    unread_count INTEGER NOT NULL DEFAULT 0
                );
                INSERT INTO conversations (id, agent_id, agent_name, title, last_message_preview, pinned, created_at, updated_at, unread_count)
                VALUES ('legacy-1', 'default', '小芽', '旧对话', '旧内容', 0, 1000, 2000, 0);",
            )
            .unwrap();
        }
        let db = ChatDb::open(&dir).unwrap();
        {
            let conn = db.conn().unwrap();
            for column in ["parent_conversation_id", "forked_from_message_id"] {
                let count: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM pragma_table_info('conversations') WHERE name = ?1",
                        params![column],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(count, 1, "missing migrated column {column}");
            }
        }
        let legacy = db.get_conversation("legacy-1").unwrap().unwrap();
        assert_eq!(legacy.title, "旧对话");
        assert_eq!(legacy.last_message_preview, "旧内容");
        assert_eq!(legacy.created_at, 1000);
        assert_eq!(legacy.updated_at, 2000);
        assert!(legacy.parent_conversation_id.is_none());
        assert!(legacy.forked_from_message_id.is_none());
        assert!(legacy.parent_title.is_none());
        drop(db);

        let reopened = ChatDb::open(&dir).unwrap();
        assert_eq!(
            reopened
                .get_conversation("legacy-1")
                .unwrap()
                .unwrap()
                .title,
            "旧对话"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fork_conversation_clones_messages_tool_calls_and_attachments() {
        let dir = temp_dir("fork-clone");
        let db = ChatDb::open(&dir).unwrap();
        let conv = db.create_conversation("default", "小芽", "你好").unwrap();
        let (user_first, _) = db
            .add_user_message(&conv.id, "帮我看看这份笔记", "小芽")
            .unwrap();
        let att_dir = dir.join("data").join("attachments").join(&conv.id);
        std::fs::create_dir_all(&att_dir).unwrap();
        std::fs::write(att_dir.join("att-1.txt"), b"note body").unwrap();
        db.insert_attachment(&Attachment {
            id: "att-1".to_string(),
            message_id: user_first.id,
            conversation_id: conv.id.clone(),
            kind: "text_file".to_string(),
            original_name: "note.txt".to_string(),
            mime_type: "text/plain".to_string(),
            rel_path: format!("data/attachments/{}/att-1.txt", conv.id),
            byte_size: 9,
            extracted_text: Some("note body".to_string()),
            width: None,
            height: None,
            created_at: 1,
        })
        .unwrap();
        let (assistant_first, _, _) = db
            .add_assistant_message(&conv.id, "我看过笔记了", false)
            .unwrap();
        db.add_tool_call(
            &conv.id,
            "read_file",
            r"D:\notes\note.txt",
            "succeeded",
            "读取了 note.txt",
            Some(r#"{"ok":true}"#),
        )
        .unwrap();
        assert_eq!(
            db.attach_tool_calls_to_message(&conv.id, assistant_first.id)
                .unwrap(),
            1
        );
        let (user_second, _) = db.add_user_message(&conv.id, "第二个问题", "小芽").unwrap();
        db.add_assistant_message(&conv.id, "第二个回答", false)
            .unwrap();
        db.insert_revision(&MemoryRevision {
            id: "rev-1".to_string(),
            agent_id: "default".to_string(),
            conversation_id: conv.id.clone(),
            message_id: assistant_first.id,
            summary: "记住了一条偏好".to_string(),
            ops_json: "[]".to_string(),
            before_markdown: "".to_string(),
            after_markdown: "偏好".to_string(),
            undone: false,
            created_at: 2,
            target: "memory".to_string(),
        })
        .unwrap();
        db.rename_conversation(&conv.id, "周末计划").unwrap();

        let branch = db.fork_conversation(&conv.id, assistant_first.id).unwrap();
        assert_eq!(branch.title, "周末计划 · 分支");
        assert_eq!(branch.agent_id, "default");
        assert_eq!(
            branch.parent_conversation_id.as_deref(),
            Some(conv.id.as_str())
        );
        assert_eq!(branch.forked_from_message_id, Some(assistant_first.id));
        assert_eq!(branch.parent_title.as_deref(), Some("周末计划"));
        assert_eq!(branch.last_message_preview, "我看过笔记了");

        let source_messages = db.messages(&conv.id).unwrap();
        let expected: Vec<&Message> = source_messages
            .iter()
            .filter(|item| item.id <= assistant_first.id)
            .collect();
        let branch_messages = db.messages(&branch.id).unwrap();
        assert_eq!(branch_messages.len(), expected.len());
        assert!(branch_messages.len() >= 2);
        let last_two = &branch_messages[branch_messages.len() - 2..];
        assert_eq!(last_two[0].role, "user");
        assert_eq!(last_two[0].content, "帮我看看这份笔记");
        assert_eq!(last_two[1].role, "assistant");
        assert_eq!(last_two[1].content, "我看过笔记了");
        assert_ne!(last_two[0].id, user_first.id);
        assert_ne!(last_two[1].id, assistant_first.id);
        assert!(branch_messages.iter().all(|item| item.id != user_second.id));
        for (copied_msg, original) in branch_messages.iter().zip(expected.iter()) {
            assert_eq!(copied_msg.role, original.role);
            assert_eq!(copied_msg.content, original.content);
        }
        assert_eq!(
            branch_messages
                .iter()
                .filter(|item| item.content == "你好")
                .count(),
            1
        );
        let branch_fts_rows: i64 = {
            let conn = db.conn().unwrap();
            conn.query_row(
                "SELECT COUNT(*) FROM messages_fts
                 JOIN messages m ON m.id = messages_fts.rowid
                 WHERE m.conversation_id = ?1",
                params![branch.id],
                |row| row.get(0),
            )
            .unwrap()
        };
        assert_eq!(branch_fts_rows as usize, branch_messages.len());
        let hits = db.search_conversations("帮我看看这份笔记").unwrap();
        assert!(hits.contains(&branch.id));

        let branch_attachments = db.attachments_for_conversation(&branch.id).unwrap();
        assert_eq!(branch_attachments.len(), 1);
        let copied = &branch_attachments[0];
        assert_ne!(copied.id, "att-1");
        let copied_user = branch_messages
            .iter()
            .find(|item| item.content == "帮我看看这份笔记")
            .unwrap();
        assert_eq!(copied.message_id, copied_user.id);
        assert!(copied
            .rel_path
            .starts_with(&format!("data/attachments/{}/", branch.id)));
        let copied_path = dir.join(&copied.rel_path);
        assert_eq!(std::fs::read(&copied_path).unwrap(), b"note body");

        let branch_calls: Vec<MessageToolCall> = {
            let conn = db.conn().unwrap();
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {TOOL_CALL_COLUMNS} FROM message_tool_calls WHERE conversation_id = ?1"
                ))
                .unwrap();
            let rows = stmt.query_map(params![branch.id], map_tool_call).unwrap();
            rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
        };
        assert_eq!(branch_calls.len(), 1);
        assert_eq!(branch_calls[0].tool_name, "read_file");
        assert_eq!(branch_calls[0].target_path, r"D:\notes\note.txt");
        let branch_assistant = branch_messages.last().unwrap();
        assert_eq!(branch_calls[0].message_id, Some(branch_assistant.id));
        assert_eq!(branch_calls[0].status, "succeeded");
        assert_eq!(
            branch_calls[0].detail_text.as_deref(),
            Some(r#"{"ok":true}"#)
        );

        assert!(db.conversation_revisions(&branch.id).unwrap().is_empty());
        assert_eq!(db.conversation_revisions(&conv.id).unwrap().len(), 1);

        assert!(db.delete_conversation(&conv.id).unwrap());
        assert!(!att_dir.join("att-1.txt").exists());
        assert_eq!(std::fs::read(&copied_path).unwrap(), b"note body");
        assert_eq!(db.messages(&branch.id).unwrap().len(), expected.len());
        let branch_after = db.get_conversation(&branch.id).unwrap().unwrap();
        assert_eq!(
            branch_after.parent_conversation_id.as_deref(),
            Some(conv.id.as_str())
        );
        assert!(branch_after.parent_title.is_none());

        let nested = db
            .fork_conversation(&branch.id, branch_messages[0].id)
            .unwrap();
        assert_eq!(nested.title, "周末计划 · 分支");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fork_rejects_missing_or_foreign_messages() {
        let dir = temp_dir("fork-invalid");
        let db = ChatDb::open(&dir).unwrap();
        let first = db.create_conversation("default", "小芽", "你好").unwrap();
        let second = db.create_conversation("default", "小芽", "你好").unwrap();
        let (message, _) = db.add_user_message(&first.id, "问题", "小芽").unwrap();
        assert!(db.fork_conversation(&first.id, 999_999).is_err());
        assert!(db.fork_conversation(&second.id, message.id).is_err());
        assert!(db.fork_conversation("missing", message.id).is_err());
        assert_eq!(db.list_conversations().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_audit_logs_rolls_to_latest_500() {
        let dir = temp_dir("audit-roll");
        let db = ChatDb::open(&dir).unwrap();
        for idx in 0..520 {
            db.record_file_audit(
                "default",
                "小芽",
                "conv-1",
                &format!("C:/notes/{idx}.txt"),
                "write_file",
                "追加 1 行",
            )
            .unwrap();
        }
        let conn = db.conn().unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM file_audit_logs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, FILE_AUDIT_LOG_LIMIT);
        let oldest_path: String = conn
            .query_row(
                "SELECT file_path FROM file_audit_logs ORDER BY rowid ASC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(oldest_path, "C:/notes/20.txt");
        drop(conn);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blob_attachment_survives_fork_and_dies_with_last_reference() {
        let dir = temp_dir("blob-fork");
        std::fs::create_dir_all(dir.join("data")).unwrap();
        let db = ChatDb::open(&dir).unwrap();
        let conv = db.create_conversation("default", "小芽", "看图").unwrap();
        let (msg, _) = db.add_user_message(&conv.id, "看这张图", "小芽").unwrap();
        let blob_dir = dir.join("data/attachments/blobs");
        std::fs::create_dir_all(&blob_dir).unwrap();
        let blob_rel = "data/attachments/blobs/deadbeef.png".to_string();
        let blob_path = dir.join(&blob_rel);
        std::fs::write(&blob_path, b"png body").unwrap();
        let item = Attachment {
            id: "blob-att-1".to_string(),
            message_id: msg.id,
            conversation_id: conv.id.clone(),
            kind: "image".to_string(),
            original_name: "pic.png".to_string(),
            mime_type: "image/png".to_string(),
            rel_path: blob_rel.clone(),
            byte_size: 8,
            extracted_text: None,
            width: Some(1),
            height: Some(1),
            created_at: now_ms(),
        };
        db.insert_attachment(&item).unwrap();

        let branch = db.fork_conversation(&conv.id, msg.id).unwrap();
        let branch_attachments = db.attachments_for_conversation(&branch.id).unwrap();
        assert_eq!(branch_attachments.len(), 1);
        assert_eq!(branch_attachments[0].rel_path, blob_rel);
        assert_ne!(branch_attachments[0].id, item.id);
        let blob_count = std::fs::read_dir(&blob_dir).unwrap().count();
        assert_eq!(blob_count, 1);

        assert!(db.delete_conversation(&conv.id).unwrap());
        assert!(blob_path.is_file(), "仍有分支引用时 blob 不能被删");

        assert!(db.delete_conversation(&branch.id).unwrap());
        assert!(!blob_path.exists(), "最后一个引用删除后 blob 应自动清理");
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn conversation_preview_only_resanitized_when_markers_remain() {
        let dir = temp_dir("preview-fast-path");
        let db = ChatDb::open(&dir).unwrap();
        let conv = db.create_conversation("default", "小芽", "你好").unwrap();
        {
            let conn = db.conn().unwrap();
            conn.execute(
                "UPDATE conversations SET last_message_preview = ?1 WHERE id = ?2",
                params!["已经洗干净的预览", conv.id],
            )
            .unwrap();
        }
        assert_eq!(
            db.get_conversation(&conv.id)
                .unwrap()
                .unwrap()
                .last_message_preview,
            "已经洗干净的预览"
        );
        {
            let conn = db.conn().unwrap();
            conn.execute(
                "UPDATE conversations SET last_message_preview = ?1 WHERE id = ?2",
                params!["## 标题 `代码`", conv.id],
            )
            .unwrap();
        }
        let cleaned = db
            .get_conversation(&conv.id)
            .unwrap()
            .unwrap()
            .last_message_preview;
        assert_eq!(cleaned, "标题 代码");
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn revision_target_column_is_added_idempotently_to_legacy_db() {
        let dir = temp_dir("target-migration");
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        {
            let conn = Connection::open(data.join("chat.db")).unwrap();
            conn.execute_batch(
                "CREATE TABLE conversations (
                    id TEXT PRIMARY KEY,
                    agent_id TEXT NOT NULL,
                    agent_name TEXT NOT NULL DEFAULT '',
                    title TEXT NOT NULL,
                    last_message_preview TEXT NOT NULL,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                CREATE TABLE messages (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                    role TEXT NOT NULL,
                    content TEXT NOT NULL,
                    created_at INTEGER NOT NULL
                );
                CREATE TABLE memory_revisions (
                    id TEXT PRIMARY KEY,
                    agent_id TEXT NOT NULL,
                    conversation_id TEXT NOT NULL,
                    message_id INTEGER NOT NULL,
                    summary TEXT NOT NULL,
                    ops_json TEXT NOT NULL,
                    before_markdown TEXT NOT NULL,
                    after_markdown TEXT NOT NULL,
                    undone INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL
                );
                INSERT INTO memory_revisions VALUES ('old-1', 'default', 'conv-old', 0, '旧修订', '[]', '', '偏好', 0, 1);",
            )
            .unwrap();
        }
        let db = ChatDb::open(&dir).unwrap();
        let old = db.get_revision("old-1").unwrap().unwrap();
        assert_eq!(old.target, "memory");
        drop(db);

        // 二次打开幂等，不会因为列已存在而失败，旧行仍是默认 memory。
        let reopened = ChatDb::open(&dir).unwrap();
        let again = reopened.get_revision("old-1").unwrap().unwrap();
        assert_eq!(again.target, "memory");
        let columns: i64 = reopened
            .conn()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('memory_revisions') WHERE name = 'target'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 1);
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_agent_history_finds_other_conversations_only() {
        let dir = temp_dir("history-search");
        let db = ChatDb::open(&dir).unwrap();
        let old = db.create_conversation("default", "小芽", "你好").unwrap();
        db.rename_conversation(&old.id, "旧计划").unwrap();
        db.add_user_message(&old.id, "下周三去做牙医复查", "小芽")
            .unwrap();
        db.add_assistant_message(&old.id, "好，我记着了", false)
            .unwrap();
        let other_agent = db.create_conversation("other", "别人", "别的伙伴").unwrap();
        db.add_user_message(&other_agent.id, "下周三去做牙医复查", "别人")
            .unwrap();
        let current = db.create_conversation("default", "小芽", "新对话").unwrap();
        db.add_user_message(&current.id, "下周三去做牙医复查", "小芽")
            .unwrap();

        let hits = db
            .search_agent_history("default", &current.id, "牙医复查", 8)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].conversation_id, old.id);
        assert_eq!(hits[0].conversation_title, "旧计划");
        assert_eq!(hits[0].role, "user");
        assert!(hits[0].snippet.contains("牙医复查"));
        assert!(hits[0].created_at > 0);

        let none = db
            .search_agent_history("default", &current.id, "不存在的词", 8)
            .unwrap();
        assert!(none.is_empty());
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_agent_history_supports_multi_word_queries() {
        let dir = temp_dir("history-multiword");
        let db = ChatDb::open(&dir).unwrap();
        let old = db.create_conversation("default", "小芽", "").unwrap();
        db.add_user_message(&old.id, "下周三去做牙医复查，记得带白色病历本", "小芽")
            .unwrap();
        db.add_user_message(&old.id, "下周三去公园散步", "小芽")
            .unwrap();
        let current = db.create_conversation("default", "小芽", "新对话").unwrap();

        // 所有词都不少于 3 字符：拼成 FTS5 多词 AND 查询。
        let hits = db
            .search_agent_history("default", &current.id, "牙医复查 白色病历", 8)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet.contains("牙医复查"));
        assert!(db
            .search_agent_history("default", &current.id, "牙医复查 绿色病历", 8)
            .unwrap()
            .is_empty());

        // 含短词（< 3 字符）：回退逐词 LIKE AND 查询。
        let short_hits = db
            .search_agent_history("default", &current.id, "牙医 白色", 8)
            .unwrap();
        assert_eq!(short_hits.len(), 1);
        assert!(db
            .search_agent_history("default", &current.id, "牙医 绿色", 8)
            .unwrap()
            .is_empty());
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dream_state_round_trips_with_defaults() {
        let dir = temp_dir("dream-state");
        let db = ChatDb::open(&dir).unwrap();
        let initial = db.get_dream_state("default").unwrap();
        assert_eq!(initial.agent_id, "default");
        assert_eq!(initial.last_message_id, 0);
        assert_eq!(initial.last_dream_day, "");
        assert_eq!(initial.last_summary, "");
        assert_eq!(initial.updated_at, 0);

        db.upsert_dream_state("default", 42, "2026-12-27", "整理完成")
            .unwrap();
        let saved = db.get_dream_state("default").unwrap();
        assert_eq!(saved.last_message_id, 42);
        assert_eq!(saved.last_dream_day, "2026-12-27");
        assert_eq!(saved.last_summary, "整理完成");
        assert!(saved.updated_at > 0);

        db.upsert_dream_state("default", 77, "2026-12-28", "第二次")
            .unwrap();
        let updated = db.get_dream_state("default").unwrap();
        assert_eq!(updated.last_message_id, 77);
        assert_eq!(updated.last_dream_day, "2026-12-28");
        assert_eq!(updated.last_summary, "第二次");
        // 其他伙伴互不影响。
        assert_eq!(db.get_dream_state("other").unwrap().last_message_id, 0);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_messages_for_dream_filters_and_orders() {
        let dir = temp_dir("dream-msgs");
        let db = ChatDb::open(&dir).unwrap();
        let old = db.create_conversation("default", "小芽", "").unwrap();
        let (m1, _) = db.add_user_message(&old.id, "旧消息", "小芽").unwrap();
        let other = db.create_conversation("other", "别人", "").unwrap();
        db.add_user_message(&other.id, "别的伙伴的消息", "别人")
            .unwrap();
        let later = db.create_conversation("default", "小芽", "").unwrap();
        let (m2, _) = db.add_user_message(&later.id, "新消息", "小芽").unwrap();
        let (m3, _, _) = db
            .add_assistant_message(&later.id, "助手回复", false)
            .unwrap();
        {
            let conn = db.conn().unwrap();
            conn.execute(
                "INSERT INTO messages (conversation_id, role, content, created_at) VALUES (?1, 'tool', '{\"tool\":true}', 1)",
                params![later.id],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO messages (conversation_id, role, content, created_at) VALUES (?1, 'user', '   ', 1)",
                params![later.id],
            )
            .unwrap();
        }

        let all = db.list_messages_for_dream("default", 0, 50).unwrap();
        let ids: Vec<i64> = all.iter().map(|row| row.id).collect();
        assert_eq!(ids, vec![m1.id, m2.id, m3.id]);
        assert!(all
            .iter()
            .all(|row| row.role == "user" || row.role == "assistant"));
        assert_eq!(all[0].conversation_title, "旧消息");
        assert_eq!(all[2].conversation_title, "新消息");
        assert!(all.iter().all(|row| row.created_at > 0));

        let limited = db.list_messages_for_dream("default", 0, 2).unwrap();
        assert_eq!(
            limited.iter().map(|row| row.id).collect::<Vec<_>>(),
            vec![m2.id, m3.id]
        );
        let after = db.list_messages_for_dream("default", m1.id, 50).unwrap();
        assert_eq!(
            after.iter().map(|row| row.id).collect::<Vec<_>>(),
            vec![m2.id, m3.id]
        );
        assert!(db
            .list_messages_for_dream("default", m3.id, 50)
            .unwrap()
            .is_empty());
        assert!(db
            .list_messages_for_dream("default", 0, 0)
            .unwrap()
            .is_empty());
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
