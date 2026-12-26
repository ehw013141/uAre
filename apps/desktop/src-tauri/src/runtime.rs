use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uare_engine::tools::PathLocks;
use uare_engine::{ApprovalDecision, ErrorGraceful};
use uare_storage::attachments::{StagedBlob, MAX_ATTACHMENTS, MAX_STAGED_BLOBS};
use uare_storage::db::ChatDb;

pub const DEFAULT_MAX_CONCURRENT: usize = 4;
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);
pub const SESSION_WRITE_TOOL: &str = "write_file";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GenerationPhase {
    Thinking,
    DeepThinking,
    Typing,
}

#[derive(Debug, Clone)]
pub struct ActiveGeneration {
    pub generation_id: u64,
    pub cancel_token: CancellationToken,
    pub phase: GenerationPhase,
    pub started_at_ms: i64,
    pub partial_text: String,
    pub deleting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeSnapshot {
    pub conversation_id: String,
    pub generation_id: u64,
    pub phase: GenerationPhase,
    pub started_at_ms: i64,
    pub partial_text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReserveError {
    SameConversation,
    TooMany,
}

#[derive(Debug)]
pub struct Reservation {
    pub generation_id: u64,
    pub cancel_token: CancellationToken,
}

pub struct GenerationRegistry {
    next_id: AtomicU64,
    max_concurrent: usize,
    tasks: Mutex<HashMap<String, ActiveGeneration>>,
}

impl GenerationRegistry {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            next_id: AtomicU64::new(0),
            max_concurrent: max_concurrent.max(1),
            tasks: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, ActiveGeneration>> {
        self.tasks.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub fn try_start(&self, conversation_id: &str) -> Result<Reservation, ReserveError> {
        let mut tasks = self.lock();
        if tasks.contains_key(conversation_id) {
            return Err(ReserveError::SameConversation);
        }
        if tasks.len() >= self.max_concurrent {
            return Err(ReserveError::TooMany);
        }
        let generation_id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let cancel_token = CancellationToken::new();
        tasks.insert(
            conversation_id.to_string(),
            ActiveGeneration {
                generation_id,
                cancel_token: cancel_token.clone(),
                phase: GenerationPhase::Thinking,
                started_at_ms: now_ms(),
                partial_text: String::new(),
                deleting: false,
            },
        );
        Ok(Reservation {
            generation_id,
            cancel_token,
        })
    }

    pub fn finish(&self, conversation_id: &str, generation_id: u64) -> Option<ActiveGeneration> {
        let mut tasks = self.lock();
        let matches = tasks
            .get(conversation_id)
            .map(|entry| entry.generation_id == generation_id)
            .unwrap_or(false);
        if !matches {
            return None;
        }
        tasks.remove(conversation_id)
    }

    pub fn is_deleting(&self, conversation_id: &str, generation_id: u64) -> bool {
        self.lock()
            .get(conversation_id)
            .map(|entry| entry.generation_id == generation_id && entry.deleting)
            .unwrap_or(false)
    }

    pub fn set_phase(
        &self,
        conversation_id: &str,
        generation_id: u64,
        phase: GenerationPhase,
    ) -> bool {
        let mut tasks = self.lock();
        match tasks.get_mut(conversation_id) {
            Some(entry)
                if entry.generation_id == generation_id
                    && !entry.deleting
                    && entry.phase != phase =>
            {
                entry.phase = phase;
                true
            }
            _ => false,
        }
    }

    pub fn advance_to_deep_thinking(&self, conversation_id: &str, generation_id: u64) -> bool {
        let mut tasks = self.lock();
        match tasks.get_mut(conversation_id) {
            Some(entry)
                if entry.generation_id == generation_id
                    && !entry.deleting
                    && entry.phase == GenerationPhase::Thinking =>
            {
                entry.phase = GenerationPhase::DeepThinking;
                true
            }
            _ => false,
        }
    }

    pub fn append_partial(&self, conversation_id: &str, generation_id: u64, text: &str) -> bool {
        let mut tasks = self.lock();
        match tasks.get_mut(conversation_id) {
            Some(entry) if entry.generation_id == generation_id => {
                entry.partial_text.push_str(text);
                true
            }
            _ => false,
        }
    }

    pub fn stop(&self, conversation_id: &str) -> bool {
        let tasks = self.lock();
        match tasks.get(conversation_id) {
            Some(entry) => {
                entry.cancel_token.cancel();
                true
            }
            None => false,
        }
    }

    pub fn mark_deleting(&self, conversation_id: &str) -> bool {
        let mut tasks = self.lock();
        match tasks.get_mut(conversation_id) {
            Some(entry) => {
                entry.deleting = true;
                entry.cancel_token.cancel();
                true
            }
            None => false,
        }
    }

    pub fn cancel_all(&self) {
        for entry in self.lock().values() {
            entry.cancel_token.cancel();
        }
    }

    #[cfg(test)]
    pub fn is_running(&self, conversation_id: &str) -> bool {
        self.lock().contains_key(conversation_id)
    }

    #[cfg(test)]
    pub fn active_count(&self) -> usize {
        self.lock().len()
    }

    pub fn snapshots(&self) -> Vec<RuntimeSnapshot> {
        let mut out: Vec<RuntimeSnapshot> = self
            .lock()
            .iter()
            .map(|(conversation_id, entry)| RuntimeSnapshot {
                conversation_id: conversation_id.clone(),
                generation_id: entry.generation_id,
                phase: entry.phase,
                started_at_ms: entry.started_at_ms,
                partial_text: entry.partial_text.clone(),
            })
            .collect();
        out.sort_by_key(|item| item.generation_id);
        out
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiPresenceState {
    pub viewing_conversation_id: Option<String>,
    pub window_focused: bool,
    pub window_visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionNotice {
    pub increment_unread: bool,
    pub flash: bool,
    pub sound: bool,
}

impl UiPresenceState {
    pub fn is_actively_viewing(&self, conversation_id: &str) -> bool {
        self.window_visible
            && self.window_focused
            && self.viewing_conversation_id.as_deref() == Some(conversation_id)
    }

    pub fn completion_notice(
        &self,
        conversation_id: &str,
        flash_enabled: bool,
        sound_enabled: bool,
    ) -> CompletionNotice {
        if self.is_actively_viewing(conversation_id) {
            CompletionNotice {
                increment_unread: false,
                flash: false,
                sound: sound_enabled,
            }
        } else if self.window_visible && self.window_focused {
            CompletionNotice {
                increment_unread: true,
                flash: false,
                sound: sound_enabled,
            }
        } else {
            CompletionNotice {
                increment_unread: true,
                flash: flash_enabled,
                sound: sound_enabled,
            }
        }
    }
}

/// 后台提醒的分流结果：窗口可见时闪任务栏，藏进托盘时闪托盘图标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundAlert {
    None,
    Taskbar,
    Tray,
}

impl UiPresenceState {
    pub fn background_alert(&self, flash_enabled: bool) -> BackgroundAlert {
        if !flash_enabled || (self.window_visible && self.window_focused) {
            return BackgroundAlert::None;
        }
        if self.window_visible {
            BackgroundAlert::Taskbar
        } else {
            BackgroundAlert::Tray
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamEventKind {
    Started,
    PhaseChanged,
    Delta,
    ToolStarted,
    ApprovalRequired,
    ToolFinished,
    Completed,
    Aborted,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolEvent {
    pub call_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    pub tool_name: String,
    pub target_path: String,
    pub status: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamEvent {
    pub kind: StreamEventKind,
    pub conversation_id: String,
    pub generation_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<GenerationPhase>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unread_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_unread: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorGraceful>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolEvent>,
}

impl StreamEvent {
    fn base(kind: StreamEventKind, conversation_id: &str, generation_id: u64) -> Self {
        Self {
            kind,
            conversation_id: conversation_id.to_string(),
            generation_id,
            phase: None,
            text: None,
            message_id: None,
            final_content: None,
            updated_at: None,
            last_message_preview: None,
            unread_count: None,
            total_unread: None,
            error: None,
            partial: None,
            tool: None,
        }
    }

    pub fn tool_started(conversation_id: &str, generation_id: u64, tool: ToolEvent) -> Self {
        Self {
            tool: Some(tool),
            ..Self::base(StreamEventKind::ToolStarted, conversation_id, generation_id)
        }
    }

    pub fn approval_required(conversation_id: &str, generation_id: u64, tool: ToolEvent) -> Self {
        Self {
            tool: Some(tool),
            ..Self::base(
                StreamEventKind::ApprovalRequired,
                conversation_id,
                generation_id,
            )
        }
    }

    pub fn tool_finished(conversation_id: &str, generation_id: u64, tool: ToolEvent) -> Self {
        Self {
            tool: Some(tool),
            ..Self::base(
                StreamEventKind::ToolFinished,
                conversation_id,
                generation_id,
            )
        }
    }

    pub fn started(conversation_id: &str, generation_id: u64) -> Self {
        Self {
            phase: Some(GenerationPhase::Thinking),
            ..Self::base(StreamEventKind::Started, conversation_id, generation_id)
        }
    }

    pub fn phase_changed(
        conversation_id: &str,
        generation_id: u64,
        phase: GenerationPhase,
    ) -> Self {
        Self {
            phase: Some(phase),
            ..Self::base(
                StreamEventKind::PhaseChanged,
                conversation_id,
                generation_id,
            )
        }
    }

    pub fn delta(conversation_id: &str, generation_id: u64, text: &str) -> Self {
        Self {
            text: Some(text.to_string()),
            ..Self::base(StreamEventKind::Delta, conversation_id, generation_id)
        }
    }

    pub fn completed(
        conversation_id: &str,
        generation_id: u64,
        message_id: Option<i64>,
        final_content: &str,
        updated_at: i64,
        last_message_preview: &str,
        unread_count: i64,
        total_unread: i64,
    ) -> Self {
        Self {
            message_id,
            final_content: Some(final_content.to_string()),
            updated_at: Some(updated_at),
            last_message_preview: Some(last_message_preview.to_string()),
            unread_count: Some(unread_count),
            total_unread: Some(total_unread),
            ..Self::base(StreamEventKind::Completed, conversation_id, generation_id)
        }
    }

    pub fn aborted(
        conversation_id: &str,
        generation_id: u64,
        message_id: Option<i64>,
        final_content: &str,
        updated_at: Option<i64>,
        last_message_preview: Option<&str>,
        unread_count: Option<i64>,
        total_unread: Option<i64>,
    ) -> Self {
        Self {
            message_id,
            final_content: Some(final_content.to_string()),
            updated_at,
            last_message_preview: last_message_preview.map(|item| item.to_string()),
            unread_count,
            total_unread,
            ..Self::base(StreamEventKind::Aborted, conversation_id, generation_id)
        }
    }

    pub fn failed(
        conversation_id: &str,
        generation_id: u64,
        error: ErrorGraceful,
        partial: &str,
    ) -> Self {
        Self {
            error: Some(error),
            partial: Some(partial.to_string()),
            ..Self::base(StreamEventKind::Failed, conversation_id, generation_id)
        }
    }
}

pub struct AppState {
    pub db: ChatDb,
    pub registry: Arc<GenerationRegistry>,
    pub presence: Arc<Mutex<UiPresenceState>>,
    pub approvals: Arc<ApprovalRegistry>,
    pub path_locks: Arc<PathLocks>,
    /// 会话上下文滑动窗口锚点：conversation_id -> 首条保留消息 id。
    pub window_anchors: Mutex<HashMap<String, i64>>,
    /// 进程内附件暂存队列（FIFO，上限 MAX_STAGED_BLOBS）。
    pub staged_attachments: Mutex<VecDeque<StagedBlob>>,
}

impl AppState {
    fn staged_lock(&self) -> std::sync::MutexGuard<'_, VecDeque<StagedBlob>> {
        self.staged_attachments
            .lock()
            .unwrap_or_else(|err| err.into_inner())
    }

    /// 入队暂存附件，超出上限时淘汰最旧一条。
    pub fn push_staged(&self, blob: StagedBlob) {
        let mut queue = self.staged_lock();
        while queue.len() >= MAX_STAGED_BLOBS {
            queue.pop_front();
        }
        queue.push_back(blob);
    }

    /// 按 id 顺序取出暂存数据副本（不移除；真正发送成功后再 drop_staged）。
    pub fn staged_blobs(&self, ids: &[String]) -> Result<Vec<StagedBlob>, String> {
        if ids.len() > MAX_ATTACHMENTS {
            return Err(format!(
                "每条消息最多带 {MAX_ATTACHMENTS} 个附件，分几条发吧。"
            ));
        }
        let queue = self.staged_lock();
        let mut out: Vec<StagedBlob> = Vec::new();
        for id in ids {
            if out.iter().any(|blob| &blob.meta.id == id) {
                return Err("同一个附件重复带了，检查一下再发。".to_string());
            }
            let Some(blob) = queue.iter().find(|blob| &blob.meta.id == id) else {
                return Err("这个附件已失效，重新拖进来试试。".to_string());
            };
            out.push(blob.clone());
        }
        Ok(out)
    }

    /// 发送成功或前端移除后，把已消费的暂存项从队列里摘掉。
    pub fn drop_staged(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let mut queue = self.staged_lock();
        queue.retain(|blob| !ids.iter().any(|id| id == &blob.meta.id));
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PendingApprovalView {
    pub approval_id: String,
    pub conversation_id: String,
    pub generation_id: u64,
    pub tool_name: String,
    pub target_path: String,
    pub summary: String,
    pub diff_preview: Option<String>,
    pub warning: Option<String>,
    pub created_at_ms: i64,
}

struct PendingApproval {
    view: PendingApprovalView,
    sender: oneshot::Sender<ApprovalDecision>,
}

#[derive(Default)]
pub struct ApprovalRegistry {
    next_id: AtomicU64,
    pending: Mutex<HashMap<String, PendingApproval>>,
}

pub fn normalize_decision(tool_name: &str, decision: ApprovalDecision) -> ApprovalDecision {
    if decision == ApprovalDecision::AllowSessionWrite && tool_name != SESSION_WRITE_TOOL {
        return ApprovalDecision::AllowOnce;
    }
    if decision == ApprovalDecision::AllowAlways
        && !uare_storage::policy::is_askable_tool(tool_name)
    {
        return ApprovalDecision::AllowOnce;
    }
    decision
}

// 供桌面壳兼容保留；引擎 `runner` 已直接使用 `uare_storage::policy::allow_tool_always`。
#[allow(dead_code)]
pub fn persist_allow_always(
    data_dir: &Path,
    agent_id: &str,
    tool_name: &str,
) -> Result<bool, String> {
    if !uare_storage::policy::is_askable_tool(tool_name) {
        return Ok(false);
    }
    uare_storage::policy::allow_tool_always(data_dir, agent_id, tool_name)
        .map(|_| true)
        .map_err(|err| err.to_string())
}

fn approval_summary(tool_name: &str, target_path: &str) -> String {
    match tool_name {
        "write_file" => format!("想修改 {target_path}"),
        "delete_file" => format!("想删除 {target_path}"),
        "run_shell" => format!("想在 {target_path} 执行命令"),
        "fetch_url" => format!("想查看网页 {target_path}"),
        "read_skill" => format!("想查阅技能 {target_path}"),
        _ => format!("想访问 {target_path}"),
    }
}

impl ApprovalRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, PendingApproval>> {
        self.pending.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub fn register(
        &self,
        conversation_id: &str,
        generation_id: u64,
        tool_name: &str,
        target_path: &str,
        diff_preview: Option<String>,
        warning: Option<String>,
    ) -> (PendingApprovalView, oneshot::Receiver<ApprovalDecision>) {
        let approval_id = format!("ap-{}", self.next_id.fetch_add(1, Ordering::SeqCst) + 1);
        let view = PendingApprovalView {
            approval_id: approval_id.clone(),
            conversation_id: conversation_id.to_string(),
            generation_id,
            tool_name: tool_name.to_string(),
            target_path: target_path.to_string(),
            summary: approval_summary(tool_name, target_path),
            diff_preview,
            warning,
            created_at_ms: now_ms(),
        };
        let (sender, receiver) = oneshot::channel();
        self.lock().insert(
            approval_id,
            PendingApproval {
                view: view.clone(),
                sender,
            },
        );
        (view, receiver)
    }

    pub fn resolve(&self, approval_id: &str, decision: ApprovalDecision) -> bool {
        let removed = self.lock().remove(approval_id);
        match removed {
            Some(entry) => {
                let effective = normalize_decision(&entry.view.tool_name, decision);
                let _ = entry.sender.send(effective);
                true
            }
            None => false,
        }
    }

    pub fn discard(&self, approval_id: &str) -> bool {
        self.lock().remove(approval_id).is_some()
    }

    pub fn deny_conversation(&self, conversation_id: &str) -> usize {
        let mut pending = self.lock();
        let ids: Vec<String> = pending
            .iter()
            .filter(|(_, item)| item.view.conversation_id == conversation_id)
            .map(|(id, _)| id.clone())
            .collect();
        let mut count = 0;
        for id in ids {
            if let Some(entry) = pending.remove(&id) {
                let _ = entry.sender.send(ApprovalDecision::Deny);
                count += 1;
            }
        }
        count
    }

    pub fn deny_all(&self) -> usize {
        let mut pending = self.lock();
        let ids: Vec<String> = pending.keys().cloned().collect();
        let mut count = 0;
        for id in ids {
            if let Some(entry) = pending.remove(&id) {
                let _ = entry.sender.send(ApprovalDecision::Deny);
                count += 1;
            }
        }
        count
    }

    pub fn pending(&self) -> Vec<PendingApprovalView> {
        let mut out: Vec<PendingApprovalView> =
            self.lock().values().map(|item| item.view.clone()).collect();
        out.sort_by_key(|item| item.created_at_ms);
        out
    }
}

pub async fn await_approval(
    receiver: oneshot::Receiver<ApprovalDecision>,
    cancel: CancellationToken,
    timeout: Duration,
) -> ApprovalDecision {
    tokio::select! {
        _ = cancel.cancelled() => ApprovalDecision::Deny,
        _ = tokio::time::sleep(timeout) => ApprovalDecision::Deny,
        decision = receiver => decision.unwrap_or(ApprovalDecision::Deny),
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    use std::thread;

    #[test]
    fn registry_runs_four_conversations_concurrently_and_blocks_fifth() {
        let registry = Arc::new(GenerationRegistry::new(DEFAULT_MAX_CONCURRENT));
        let barrier = Arc::new(Barrier::new(DEFAULT_MAX_CONCURRENT));
        let mut handles = Vec::new();
        for index in 0..DEFAULT_MAX_CONCURRENT {
            let registry = Arc::clone(&registry);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                let id = format!("conv-{index}");
                let reservation = registry.try_start(&id).unwrap();
                barrier.wait();
                assert!(registry.is_running(&id));
                assert!(registry.finish(&id, reservation.generation_id).is_some());
                assert!(!registry.is_running(&id));
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(registry.active_count(), 0);

        let mut reservations = Vec::new();
        for index in 0..DEFAULT_MAX_CONCURRENT {
            let id = format!("full-{index}");
            reservations.push((id.clone(), registry.try_start(&id).unwrap().generation_id));
        }
        assert_eq!(registry.active_count(), 4);
        assert_eq!(
            registry.try_start("overflow").unwrap_err(),
            ReserveError::TooMany
        );
        for (id, generation_id) in reservations {
            assert!(registry.finish(&id, generation_id).is_some());
        }
        assert_eq!(registry.active_count(), 0);
    }

    #[test]
    fn registry_rejects_same_conversation_reentry() {
        let registry = GenerationRegistry::new(DEFAULT_MAX_CONCURRENT);
        let first = registry.try_start("conv-a").unwrap();
        assert_eq!(
            registry.try_start("conv-a").unwrap_err(),
            ReserveError::SameConversation
        );
        assert!(registry.finish("conv-a", first.generation_id).is_some());
        let second = registry.try_start("conv-a").unwrap();
        assert!(second.generation_id > first.generation_id);
    }

    #[test]
    fn cas_cleanup_never_removes_newer_generation_of_same_conversation() {
        let registry = GenerationRegistry::new(DEFAULT_MAX_CONCURRENT);
        let stale = registry.try_start("conv-a").unwrap();
        assert!(registry.finish("conv-a", stale.generation_id).is_some());

        let fresh = registry.try_start("conv-a").unwrap();
        assert!(registry.finish("conv-a", stale.generation_id).is_none());
        assert!(registry.is_running("conv-a"));
        assert!(!registry.append_partial("conv-a", stale.generation_id, "旧"));
        assert!(!registry.set_phase("conv-a", stale.generation_id, GenerationPhase::Typing));
        assert!(registry.append_partial("conv-a", fresh.generation_id, "新"));
        assert!(registry.set_phase("conv-a", fresh.generation_id, GenerationPhase::Typing));

        let snapshots = registry.snapshots();
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].generation_id, fresh.generation_id);
        assert_eq!(snapshots[0].phase, GenerationPhase::Typing);
        assert_eq!(snapshots[0].partial_text, "新");
        assert!(registry.finish("conv-a", fresh.generation_id).is_some());
        assert_eq!(registry.active_count(), 0);
    }

    #[test]
    fn deleting_marks_silent_cancel_and_deep_thinking_timer_only_advances_from_thinking() {
        let registry = GenerationRegistry::new(DEFAULT_MAX_CONCURRENT);
        let reservation = registry.try_start("conv-a").unwrap();
        assert!(registry.advance_to_deep_thinking("conv-a", reservation.generation_id));
        assert!(!registry.advance_to_deep_thinking("conv-a", reservation.generation_id));
        assert!(registry.set_phase("conv-a", reservation.generation_id, GenerationPhase::Typing));
        assert_eq!(registry.snapshots()[0].phase, GenerationPhase::Typing);

        let token = reservation.cancel_token.clone();
        assert!(!token.is_cancelled());
        assert!(registry.mark_deleting("conv-a"));
        assert!(token.is_cancelled());
        assert!(registry.is_deleting("conv-a", reservation.generation_id));
        assert!(!registry.set_phase(
            "conv-a",
            reservation.generation_id,
            GenerationPhase::Thinking
        ));
        assert!(!registry.advance_to_deep_thinking("conv-a", reservation.generation_id));

        let removed = registry
            .finish("conv-a", reservation.generation_id)
            .unwrap();
        assert!(removed.deleting);
        assert!(registry
            .finish("conv-a", reservation.generation_id)
            .is_none());
        assert!(!registry.mark_deleting("conv-a"));
    }

    #[test]
    fn presence_matrix_decides_unread_flash_and_sound() {
        let foreground_current = UiPresenceState {
            viewing_conversation_id: Some("conv-a".to_string()),
            window_focused: true,
            window_visible: true,
        };
        assert!(foreground_current.is_actively_viewing("conv-a"));
        let notice = foreground_current.completion_notice("conv-a", true, true);
        assert_eq!(
            notice,
            CompletionNotice {
                increment_unread: false,
                flash: false,
                sound: true
            }
        );

        let notice = foreground_current.completion_notice("conv-b", true, true);
        assert_eq!(
            notice,
            CompletionNotice {
                increment_unread: true,
                flash: false,
                sound: true
            }
        );

        let foreground_other = UiPresenceState {
            viewing_conversation_id: Some("conv-b".to_string()),
            window_focused: true,
            window_visible: true,
        };
        assert!(!foreground_other.is_actively_viewing("conv-a"));
        assert_eq!(
            foreground_other.completion_notice("conv-a", true, true),
            CompletionNotice {
                increment_unread: true,
                flash: false,
                sound: true
            }
        );

        let background_current = UiPresenceState {
            viewing_conversation_id: Some("conv-a".to_string()),
            window_focused: false,
            window_visible: true,
        };
        assert!(!background_current.is_actively_viewing("conv-a"));
        assert_eq!(
            background_current.completion_notice("conv-a", true, true),
            CompletionNotice {
                increment_unread: true,
                flash: true,
                sound: true
            }
        );

        let hidden_current = UiPresenceState {
            viewing_conversation_id: Some("conv-a".to_string()),
            window_focused: false,
            window_visible: false,
        };
        assert_eq!(
            hidden_current.completion_notice("conv-a", false, true),
            CompletionNotice {
                increment_unread: true,
                flash: false,
                sound: true
            }
        );
        assert_eq!(
            hidden_current.completion_notice("conv-a", true, false),
            CompletionNotice {
                increment_unread: true,
                flash: true,
                sound: false
            }
        );
    }

    #[tokio::test]
    async fn approval_registry_wakes_waiter_for_allow_once_and_deny() {
        let registry = ApprovalRegistry::new();
        let (view, rx) = registry.register(
            "conv-a",
            7,
            "write_file",
            "D:/notes/todo.md",
            Some("+hello".to_string()),
            None,
        );
        assert_eq!(view.summary, "想修改 D:/notes/todo.md");
        assert_eq!(registry.pending().len(), 1);
        assert!(registry.resolve(&view.approval_id, ApprovalDecision::AllowOnce));
        let decision = await_approval(rx, CancellationToken::new(), APPROVAL_TIMEOUT).await;
        assert_eq!(decision, ApprovalDecision::AllowOnce);
        assert!(registry.pending().is_empty());
        assert!(!registry.resolve(&view.approval_id, ApprovalDecision::Deny));

        let (view, rx) =
            registry.register("conv-a", 8, "write_file", "D:/notes/todo.md", None, None);
        assert!(registry.resolve(&view.approval_id, ApprovalDecision::Deny));
        let decision = await_approval(rx, CancellationToken::new(), APPROVAL_TIMEOUT).await;
        assert_eq!(decision, ApprovalDecision::Deny);
    }

    #[tokio::test]
    async fn delete_file_ignores_allow_session_write_and_becomes_allow_once() {
        let registry = ApprovalRegistry::new();
        let (view, rx) =
            registry.register("conv-a", 1, "delete_file", "D:/notes/old.md", None, None);
        assert!(registry.resolve(&view.approval_id, ApprovalDecision::AllowSessionWrite));
        let decision = await_approval(rx, CancellationToken::new(), APPROVAL_TIMEOUT).await;
        assert_eq!(decision, ApprovalDecision::AllowOnce);
        assert_eq!(
            normalize_decision("write_file", ApprovalDecision::AllowSessionWrite),
            ApprovalDecision::AllowSessionWrite
        );

        let (view, rx) =
            registry.register("conv-a", 2, "write_file", "D:/notes/todo.md", None, None);
        assert!(registry.resolve(&view.approval_id, ApprovalDecision::AllowSessionWrite));
        let decision = await_approval(rx, CancellationToken::new(), APPROVAL_TIMEOUT).await;
        assert_eq!(decision, ApprovalDecision::AllowSessionWrite);
    }

    #[tokio::test]
    async fn cancel_token_interrupts_pending_approval() {
        let registry = ApprovalRegistry::new();
        let (view, rx) =
            registry.register("conv-b", 3, "write_file", "D:/notes/todo.md", None, None);
        let (_second_view, second_rx) =
            registry.register("conv-b", 3, "delete_file", "D:/notes/old.md", None, None);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let started = std::time::Instant::now();
        let decision = await_approval(rx, cancel, APPROVAL_TIMEOUT).await;
        assert_eq!(decision, ApprovalDecision::Deny);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(registry.discard(&view.approval_id));
        assert_eq!(registry.deny_conversation("conv-b"), 1);
        let decision = await_approval(second_rx, CancellationToken::new(), APPROVAL_TIMEOUT).await;
        assert_eq!(decision, ApprovalDecision::Deny);
        assert!(registry.pending().is_empty());
    }

    #[tokio::test]
    async fn approval_times_out_to_deny() {
        let registry = ApprovalRegistry::new();
        let (view, rx) =
            registry.register("conv-c", 4, "write_file", "D:/notes/todo.md", None, None);
        let started = std::time::Instant::now();
        let decision =
            await_approval(rx, CancellationToken::new(), Duration::from_millis(40)).await;
        assert_eq!(decision, ApprovalDecision::Deny);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(registry.discard(&view.approval_id));
    }

    #[tokio::test]
    async fn allow_always_wakes_waiter_and_persists_policy_auto() {
        let registry = ApprovalRegistry::new();
        let (view, rx) = registry.register(
            "conv-a",
            9,
            "run_shell",
            "D:/notes",
            Some("Get-ChildItem".to_string()),
            None,
        );
        assert_eq!(view.summary, "想在 D:/notes 执行命令");
        assert_eq!(
            normalize_decision("run_shell", ApprovalDecision::AllowAlways),
            ApprovalDecision::AllowAlways
        );
        assert_eq!(
            normalize_decision("read_file", ApprovalDecision::AllowAlways),
            ApprovalDecision::AllowOnce
        );
        assert!(registry.resolve(&view.approval_id, ApprovalDecision::AllowAlways));
        let decision = await_approval(rx, CancellationToken::new(), APPROVAL_TIMEOUT).await;
        assert_eq!(decision, ApprovalDecision::AllowAlways);

        let data_dir = std::env::temp_dir().join(format!(
            "uare-runtime-always-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&data_dir);
        std::fs::create_dir_all(data_dir.join("agents/xiaoman")).unwrap();
        uare_storage::policy::save_policy(
            &data_dir,
            "xiaoman",
            &uare_storage::policy::AgentPolicy::default(),
        )
        .unwrap();
        assert!(!persist_allow_always(&data_dir, "xiaoman", "read_file").unwrap());
        assert!(persist_allow_always(&data_dir, "xiaoman", "run_shell").unwrap());
        let text = std::fs::read_to_string(data_dir.join("agents/xiaoman/policy.toml")).unwrap();
        assert!(text.contains("run_shell = \"auto\""));
        let reloaded = uare_storage::policy::load_policy(&data_dir, "xiaoman").unwrap();
        assert_eq!(
            reloaded.global_policy.run_shell,
            uare_storage::policy::ToolPolicyAction::Auto
        );
        assert_eq!(
            reloaded.global_policy.write_file,
            uare_storage::policy::ToolPolicyAction::Ask
        );
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn background_alert_routes_taskbar_tray_and_quiet_cases() {
        let hidden = UiPresenceState {
            viewing_conversation_id: None,
            window_focused: false,
            window_visible: false,
        };
        let unfocused = UiPresenceState {
            viewing_conversation_id: None,
            window_focused: false,
            window_visible: true,
        };
        let focused = UiPresenceState {
            viewing_conversation_id: None,
            window_focused: true,
            window_visible: true,
        };

        assert_eq!(hidden.background_alert(true), BackgroundAlert::Tray);
        assert_eq!(unfocused.background_alert(true), BackgroundAlert::Taskbar);
        assert_eq!(focused.background_alert(true), BackgroundAlert::None);
        assert_eq!(hidden.background_alert(false), BackgroundAlert::None);
        assert_eq!(unfocused.background_alert(false), BackgroundAlert::None);
    }

    #[test]
    fn deny_all_denies_every_pending_approval() {
        let registry = ApprovalRegistry::new();
        let (first, first_rx) = registry.register("conv-a", 1, "write_file", "D:/a", None, None);
        let (second, second_rx) = registry.register("conv-b", 2, "delete_file", "D:/b", None, None);
        assert_eq!(registry.deny_all(), 2);
        assert!(registry.pending().is_empty());
        assert_eq!(first_rx.blocking_recv().ok(), Some(ApprovalDecision::Deny));
        assert_eq!(second_rx.blocking_recv().ok(), Some(ApprovalDecision::Deny));
        assert!(!registry.resolve(&first.approval_id, ApprovalDecision::AllowOnce));
        assert!(!registry.resolve(&second.approval_id, ApprovalDecision::AllowOnce));
        assert_eq!(registry.deny_all(), 0);
    }
}
