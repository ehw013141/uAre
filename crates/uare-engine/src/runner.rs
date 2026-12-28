//! 零 UI 依赖的会话编排层：准备轮次、驱动流式对话与工具审批、落库、后台记忆抽取。
//! 桌面壳只通过 `RunnerHooks` / `ApprovalGate` 注入界面行为与凭据，引擎测试无需 Tauri。

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use uare_storage::agents::read_agent;
use uare_storage::attachments::{self, StagedBlob};
use uare_storage::config::load_config;
use uare_storage::db::{ChatDb, MemoryRevision, Message};
use uare_storage::memory;
use uare_storage::policy::load_policy;
use uare_storage::workspace::ensure_workspace;
use uare_storage::{update_config, NotificationsConfig, StorageError};

use crate::memory_extractor::{extract_ops_with_usage, should_extract};
use crate::prompt::{build_system_prompt, completes_onboarding};
use crate::tools::{PathLocks, ToolExecution, ToolSession};
use crate::{
    estimate_history_entry_tokens, estimate_text_tokens, recent_user_indices,
    resolve_window_anchor, stream_chat, ApprovalDecision, ChatMessage, ChatRequest, EngineEvent,
    ErrorAction, ErrorGraceful, MessageAttachment, StreamError, ToolBridge, ToolCallRequest,
    ToolExecutionResult, ToolExecutor, WindowEntry,
};

/// 从 `Thinking` 切入 `DeepThinking` 的等待时长。
const DEEP_THINKING_DELAY: Duration = Duration::from_secs(10);

/// 本地自然日窗口：返回 `(today, today - 6 days)`（`%Y-%m-%d`），
/// 供 runner 与桌面壳共用，避免桌面壳为算日期引入 chrono 依赖。
pub fn local_usage_dates() -> (String, String) {
    let today = chrono::Local::now().date_naive();
    let seven_days_ago = today - chrono::Duration::days(6);
    (
        today.format("%Y-%m-%d").to_string(),
        seven_days_ago.format("%Y-%m-%d").to_string(),
    )
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|item| item.as_millis() as i64)
        .unwrap_or(0)
}

fn storage_message(err: &StorageError) -> String {
    match err {
        StorageError::TomlDe(_) => "配置文件格式有误，请检查后再试。".to_string(),
        StorageError::Io(_) => "读写本地文件时出了点问题，请稍后再试。".to_string(),
        StorageError::Keyring(_) => "保存访问密钥时出了点问题，请稍后再试。".to_string(),
        StorageError::PathDenied(detail) => detail.clone(),
        other => other.to_string(),
    }
}

fn graceful(err: StorageError) -> ErrorGraceful {
    ErrorGraceful {
        message: storage_message(&err),
        action: ErrorAction::Retry,
        code: None,
    }
}

fn missing_conversation() -> ErrorGraceful {
    ErrorGraceful {
        message: "找不到这个对话，可能已经被删除了。".to_string(),
        action: ErrorAction::Retry,
        code: None,
    }
}

// ---------------------------------------------------------------------------
// 反向依赖接口：桌面壳实现审批与流式回调，引擎只认 trait。
// ---------------------------------------------------------------------------

/// 一次工具审批请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub call_id: String,
    pub tool_name: String,
    pub target_path: String,
    pub summary: String,
    pub diff_preview: Option<String>,
    pub warning: Option<String>,
}

/// 审批闸门：桌面壳弹审批卡并等待用户决定；测试可注入桩。
pub trait ApprovalGate: Send + Sync {
    fn request_approval<'a>(
        &'a self,
        request: ApprovalRequest,
    ) -> Pin<Box<dyn Future<Output = (Option<String>, ApprovalDecision)> + Send + 'a>>;
}

/// 一轮回复的阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerPhase {
    Thinking,
    DeepThinking,
    Typing,
}

/// 工具步骤事件（状态为 `running` / `pending_approval` / `ok` / `denied` / `failed`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolStepEvent {
    pub call_id: String,
    pub approval_id: Option<String>,
    pub tool_name: String,
    pub target_path: String,
    pub status: String,
    pub summary: String,
    pub detail_text: Option<String>,
    pub diff_preview: Option<String>,
    pub warning: Option<String>,
}

/// 落库前由调用方决定的去留。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersistDecision {
    Discard,
    Persist { increment_unread: bool },
}

/// 一轮回复的流式回调与落库决策。
pub trait RunnerHooks: Send + Sync {
    fn is_deleting(&self) -> bool;
    fn on_phase(&self, phase: RunnerPhase);
    fn on_delta(&self, text: &str);
    fn on_tool_started(&self, event: ToolStepEvent);
    fn on_tool_finished(&self, event: ToolStepEvent);
    fn before_persist(&self) -> PersistDecision;
    /// `remember` 落盘的修订已绑定到真实助手消息后回调（默认不发）。
    fn on_memory_updated(&self, _revision: &MemoryRevision) {}
}

fn running_summary(tool_name: &str, target_path: &str) -> String {
    let action = match tool_name {
        "list_dir" => "正在查看",
        "read_file" => "正在读取",
        "search_text" => "正在查找",
        "write_file" => "正在修改",
        "delete_file" => "正在删除",
        "run_shell" => "正在执行命令",
        "fetch_url" => "正在查看网页",
        "run_script" => "正在批量整理",
        "read_skill" => "正在查阅技能",
        "save_skill" => "正在保存技能",
        "recall" => "正在翻笔记本",
        "remember" => "正在记下来",
        _ => "正在处理",
    };
    if target_path.is_empty() {
        format!("{action}…")
    } else {
        format!("{action} {target_path}…")
    }
}

fn denied_text(tool_name: &str) -> String {
    if tool_name == "delete_file" {
        "用户没有同意这次删除，文件保持原样。请不要再执行删除，可以问问用户接下来怎么办。"
            .to_string()
    } else if tool_name == "run_shell" {
        "用户没有同意这次命令执行，命令没有运行。请不要再尝试执行，可以问问用户接下来怎么办。"
            .to_string()
    } else if tool_name == "save_skill" {
        "用户没有同意保存技能，技能没有改动。请不要再执行保存，可以问问用户接下来怎么办。"
            .to_string()
    } else {
        "用户没有同意这次修改，文件保持原样。请不要再执行修改，可以问问用户想怎么调整。".to_string()
    }
}

fn approval_summary(tool_name: &str, target_path: &str) -> String {
    match tool_name {
        "write_file" => format!("想修改 {target_path}"),
        "delete_file" => format!("想删除 {target_path}"),
        "run_shell" => format!("想在 {target_path} 执行命令"),
        "fetch_url" => format!("想查看网页 {target_path}"),
        "read_skill" => format!("想查阅技能 {target_path}"),
        "save_skill" => format!("想保存技能 {target_path}"),
        _ => format!("想访问 {target_path}"),
    }
}

// ---------------------------------------------------------------------------
// 工具桥接：保留会话级写入授权、总是允许持久化、审计与删除不可免批语义。
// ---------------------------------------------------------------------------

struct RunnerToolBridge {
    data_dir: PathBuf,
    db: ChatDb,
    conversation_id: String,
    agent_id: String,
    agent_name: String,
    session: ToolSession,
    hooks: Arc<dyn RunnerHooks>,
    approval_gate: Arc<dyn ApprovalGate>,
    session_write_allowed: AtomicBool,
}

impl RunnerToolBridge {
    async fn run(&self, call: ToolCallRequest) -> ToolExecutionResult {
        let args: Value = serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
        let plan = self.session.plan(&call.name, &args);
        let running_text = running_summary(&call.name, &plan.target_path);
        let call_id = match self.db.add_tool_call(
            &self.conversation_id,
            &call.name,
            &plan.target_path,
            "running",
            &running_text,
            None,
        ) {
            Ok(record) => record.id,
            Err(_) => String::new(),
        };
        self.hooks.on_tool_started(ToolStepEvent {
            call_id: call_id.clone(),
            approval_id: None,
            tool_name: call.name.clone(),
            target_path: plan.target_path.clone(),
            status: "running".to_string(),
            summary: running_text,
            detail_text: None,
            diff_preview: plan.diff_preview.clone(),
            warning: None,
        });

        let mut denial: Option<String> = None;
        let mut always_tool: Option<String> = None;
        let mut approval_id: Option<String> = None;
        if plan.blocked.is_none() && plan.needs_approval {
            // 会话级免批只覆盖同一轮里的 write_file；delete_file / run_shell 永不豁免。
            let allowed_for_session =
                call.name == "write_file" && self.session_write_allowed.load(Ordering::SeqCst);
            if !allowed_for_session {
                // 审批前不做跨伙伴 24 小时查询；`warning` 字段保留兼容前端。
                let (returned_id, decision) = self
                    .approval_gate
                    .request_approval(ApprovalRequest {
                        call_id: call_id.clone(),
                        tool_name: call.name.clone(),
                        target_path: plan.target_path.clone(),
                        summary: plan
                            .summary
                            .clone()
                            .unwrap_or_else(|| approval_summary(&call.name, &plan.target_path)),
                        diff_preview: plan.diff_preview.clone(),
                        warning: None,
                    })
                    .await;
                approval_id = returned_id;
                match decision {
                    ApprovalDecision::AllowOnce => {}
                    ApprovalDecision::AllowSessionWrite => {
                        // save_skill 恒需逐次确认：收到「本轮允许改文件」也只按本次放行。
                        if call.name != "save_skill" {
                            self.session_write_allowed.store(true, Ordering::SeqCst);
                        }
                    }
                    ApprovalDecision::AllowAlways => {
                        // save_skill 永不支持「总是允许」，也不写入任何持久化免批记录。
                        if call.name != "save_skill"
                            && uare_storage::policy::is_askable_tool(&call.name)
                            && uare_storage::policy::allow_tool_always(
                                &self.data_dir,
                                &self.agent_id,
                                &call.name,
                            )
                            .is_ok()
                        {
                            always_tool = Some(call.name.clone());
                        }
                    }
                    ApprovalDecision::Deny => {
                        denial = Some(denied_text(&call.name));
                    }
                }
            }
        }

        let execution = match denial {
            Some(message) => ToolExecution {
                tool_name: call.name.clone(),
                target_path: plan.target_path.clone(),
                status: "denied".to_string(),
                summary: match call.name.as_str() {
                    "delete_file" => "已拒绝删除".to_string(),
                    "run_shell" => "已拒绝执行命令".to_string(),
                    "save_skill" => "已拒绝保存技能".to_string(),
                    _ => "已拒绝修改".to_string(),
                },
                detail_text: None,
                content: message,
                audit: None,
            },
            None => {
                if let Some(tool) = always_tool.as_deref() {
                    self.session.allow_always(tool);
                }
                self.session.execute(&call.name, args.clone()).await
            }
        };
        if let Some(audit) = &execution.audit {
            let _ = self.db.record_file_audit(
                &self.agent_id,
                &self.agent_name,
                &self.conversation_id,
                &audit.file_path,
                &audit.action,
                &audit.diff_summary,
            );
        }
        if !call_id.is_empty() {
            let _ = self.db.update_tool_call(
                &call_id,
                &execution.status,
                &execution.summary,
                execution.detail_text.as_deref(),
            );
        }
        let target_path = if execution.target_path.is_empty() {
            plan.target_path.clone()
        } else {
            execution.target_path.clone()
        };
        self.hooks.on_tool_finished(ToolStepEvent {
            call_id: call_id.clone(),
            approval_id,
            tool_name: execution.tool_name.clone(),
            target_path,
            status: execution.status.clone(),
            summary: execution.summary.clone(),
            detail_text: execution.detail_text.clone(),
            diff_preview: None,
            warning: None,
        });
        self.session.execution_result(execution)
    }
}

impl ToolExecutor for RunnerToolBridge {
    fn is_parallel_safe(&self, name: &str) -> bool {
        if !matches!(
            name,
            "list_dir" | "read_file" | "search_text" | "fetch_url" | "read_skill" | "recall"
        ) {
            // run_script 故意不在白名单里：沙箱脚本串行执行，避免多脚本叠加内存。
            return false;
        }
        !self.session.policy().needs_approval(name)
    }

    fn execute<'a>(
        &'a self,
        call: ToolCallRequest,
    ) -> Pin<Box<dyn Future<Output = ToolExecutionResult> + Send + 'a>> {
        Box::pin(self.run(call))
    }
}

// ---------------------------------------------------------------------------
// 入口一：准备一轮对话
// ---------------------------------------------------------------------------

/// 调用方注入的准备参数（`api_key` 一律由调用方从凭据管理器读取后传入）。
pub struct TurnInput<'a> {
    pub data_dir: &'a Path,
    pub db: &'a ChatDb,
    pub conversation_id: &'a str,
    pub new_user_text: Option<&'a str>,
    pub attachment_blobs: &'a [StagedBlob],
    pub api_key: String,
    pub cancel: CancellationToken,
    pub path_locks: Arc<PathLocks>,
    pub window_anchors: &'a Mutex<HashMap<String, i64>>,
    pub hooks: Arc<dyn RunnerHooks>,
    pub approval_gate: Arc<dyn ApprovalGate>,
}

/// 已落库用户消息并装好的请求；同时带回已读取的通知配置，避免调用方重复读盘。
pub struct PreparedTurn {
    pub conversation_id: String,
    pub request: ChatRequest,
    pub notifications: NotificationsConfig,
    pub user_message: Option<Message>,
    pub trigger_memory: bool,
    /// 本轮工具会话：承载 `remember` 的待绑定修订与「已写热记忆」标记。
    pub tool_session: ToolSession,
}

pub fn prepare_turn(input: TurnInput<'_>) -> Result<PreparedTurn, ErrorGraceful> {
    if input.new_user_text.is_some()
        && input.new_user_text.map(str::trim).unwrap_or("").is_empty()
        && input.attachment_blobs.is_empty()
    {
        return Err(ErrorGraceful {
            message: "说点什么再发送吧。".to_string(),
            action: ErrorAction::Retry,
            code: None,
        });
    }
    if input.attachment_blobs.len() > attachments::MAX_ATTACHMENTS {
        return Err(graceful(attachments::max_attachments_error()));
    }
    let data_dir = input.data_dir;
    let db = input.db;
    let conversation_id = input.conversation_id;
    let conversation = db
        .get_conversation(conversation_id)
        .map_err(graceful)?
        .ok_or_else(missing_conversation)?;
    let agent = read_agent(data_dir, &conversation.agent_id).map_err(graceful)?;
    let cfg = load_config(data_dir).map_err(graceful)?;
    let prior_user_count = db.count_user_messages(&conversation.agent_id).unwrap_or(0);

    let mut inserted_user_id: Option<i64> = None;
    if let Some(text) = input.new_user_text {
        let (message, _) = db
            .add_user_message(conversation_id, text.trim(), &agent.name)
            .map_err(graceful)?;
        if !input.attachment_blobs.is_empty() {
            attachments::bind_attachments(
                data_dir,
                db,
                conversation_id,
                message.id,
                input.attachment_blobs,
            )
            .map_err(graceful)?;
        }
        inserted_user_id = Some(message.id);
    }

    let policy = load_policy(data_dir, &agent.id).unwrap_or_default();
    let system_prompt = build_system_prompt(
        data_dir,
        &agent.id,
        cfg.active.onboarding_completed,
        prior_user_count,
        &cfg.provider.model,
        &policy,
    )
    .map_err(|err| ErrorGraceful {
        message: err.to_string(),
        action: ErrorAction::Retry,
        code: None,
    })?;

    if input.new_user_text.is_some()
        && completes_onboarding(&agent.id, cfg.active.onboarding_completed, prior_user_count)
    {
        let _ = update_config(data_dir, |next| {
            next.active.onboarding_completed = true;
        });
    }

    let history = db.messages(conversation_id).map_err(graceful)?;
    let user_message =
        inserted_user_id.and_then(|id| history.iter().find(|item| item.id == id).cloned());
    let anchor = {
        let recent_users = recent_user_indices(&history, |item| item.role == "user");
        let entries: Vec<WindowEntry> = history
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                let attach_text_cost: usize = item
                    .attachments
                    .iter()
                    .filter(|record| record.kind != "image")
                    .map(|record| {
                        record
                            .extracted_text
                            .as_deref()
                            .map(estimate_text_tokens)
                            .unwrap_or(0)
                    })
                    .sum();
                let image_attachments = item
                    .attachments
                    .iter()
                    .filter(|record| record.kind == "image")
                    .count();
                let images_active = item.role == "user" && recent_users.contains(&idx);
                WindowEntry {
                    id: item.id,
                    cost: estimate_history_entry_tokens(
                        &item.content,
                        attach_text_cost,
                        image_attachments,
                        images_active,
                    ),
                    is_user: item.role == "user",
                }
            })
            .collect();
        let budget = cfg
            .engine
            .max_context_tokens
            .saturating_sub(estimate_text_tokens(&system_prompt) + 8);
        let mut anchors = input
            .window_anchors
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let previous = anchors.get(conversation_id).copied();
        let next = resolve_window_anchor(&entries, previous, budget);
        if let Some(id) = next {
            anchors.insert(conversation_id.to_string(), id);
        }
        next
    };
    let history: Vec<Message> = match anchor {
        Some(from_id) => history
            .into_iter()
            .filter(|item| item.id >= from_id)
            .collect(),
        None => history,
    };
    let mut messages = vec![ChatMessage {
        role: "system".to_string(),
        content: system_prompt,
        attachments: Vec::new(),
    }];
    let active_users = recent_user_indices(&history, |item| item.role == "user");
    for (idx, item) in history.into_iter().enumerate() {
        if item.role != "user" && item.role != "assistant" {
            continue;
        }
        let mut message_attachments = Vec::new();
        for record in item.attachments {
            let image_base64 = if record.kind == "image" && active_users.contains(&idx) {
                attachments::read_attachment_base64(data_dir, &record).ok()
            } else {
                None
            };
            message_attachments.push(MessageAttachment {
                kind: record.kind,
                name: record.original_name,
                mime_type: record.mime_type,
                extracted_text: record.extracted_text,
                image_base64,
            });
        }
        messages.push(ChatMessage {
            role: item.role,
            content: item.content,
            attachments: message_attachments,
        });
    }

    let _ = ensure_workspace(data_dir, &agent.id);
    let tool_session =
        ToolSession::new(data_dir.to_path_buf(), &agent.id, policy, input.path_locks)
            .with_cancel(input.cancel.clone())
            .with_memory_context(db.clone(), &conversation_id);
    let toolkit = Arc::new(RunnerToolBridge {
        data_dir: data_dir.to_path_buf(),
        db: db.clone(),
        conversation_id: conversation_id.to_string(),
        agent_id: agent.id.clone(),
        agent_name: agent.name.clone(),
        session: tool_session.clone(),
        hooks: input.hooks,
        approval_gate: input.approval_gate,
        session_write_allowed: AtomicBool::new(false),
    });

    let request = ChatRequest {
        base_url: cfg.provider.base_url.clone(),
        model: cfg.provider.model.clone(),
        api_key: input.api_key,
        messages,
        reasoning_effort: cfg.provider.reasoning_effort,
        cancel: input.cancel,
        tools: Some(ToolBridge(toolkit)),
        engine: cfg.engine.clone(),
    };
    Ok(PreparedTurn {
        conversation_id: conversation_id.to_string(),
        request,
        notifications: cfg.notifications.clone(),
        user_message,
        trigger_memory: input.new_user_text.is_some(),
        tool_session,
    })
}

// ---------------------------------------------------------------------------
// 入口二：运行一轮对话并落库
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStatus {
    Completed,
    Aborted,
    Failed,
    Discarded,
}

#[derive(Debug)]
pub struct TurnOutcome {
    pub status: TurnStatus,
    pub content: String,
    pub message_id: Option<i64>,
    pub error: Option<ErrorGraceful>,
    pub updated_at: Option<i64>,
    pub last_message_preview: Option<String>,
    pub unread_count: Option<i64>,
    pub total_unread: Option<i64>,
    /// 本轮 `remember` 是否已经写过长期记忆（是则跳过后台自动抽取，避免重复写）。
    pub wrote_hot_memory: bool,
}

impl TurnOutcome {
    fn discarded() -> Self {
        Self {
            status: TurnStatus::Discarded,
            content: String::new(),
            message_id: None,
            error: None,
            updated_at: None,
            last_message_preview: None,
            unread_count: None,
            total_unread: None,
            wrote_hot_memory: false,
        }
    }

    fn aborted(
        content: String,
        saved: Option<(Message, uare_storage::db::Conversation, i64)>,
    ) -> Self {
        match saved {
            Some((message, conversation, total_unread)) => Self {
                status: TurnStatus::Aborted,
                content,
                message_id: Some(message.id),
                error: None,
                updated_at: Some(conversation.updated_at),
                last_message_preview: Some(conversation.last_message_preview),
                unread_count: Some(conversation.unread_count),
                total_unread: Some(total_unread),
                wrote_hot_memory: false,
            },
            None => Self {
                status: TurnStatus::Aborted,
                content,
                message_id: None,
                error: None,
                updated_at: None,
                last_message_preview: None,
                unread_count: None,
                total_unread: None,
                wrote_hot_memory: false,
            },
        }
    }

    fn failed(content: String, error: ErrorGraceful, message_id: Option<i64>) -> Self {
        Self {
            status: TurnStatus::Failed,
            content,
            message_id,
            error: Some(error),
            updated_at: None,
            last_message_preview: None,
            unread_count: None,
            total_unread: None,
            wrote_hot_memory: false,
        }
    }
}

pub async fn run_turn(db: &ChatDb, prepared: PreparedTurn, hooks: &dyn RunnerHooks) -> TurnOutcome {
    let model = prepared.request.model.clone();
    let PreparedTurn {
        conversation_id,
        request,
        notifications: _,
        user_message: _,
        trigger_memory: _,
        tool_session,
    } = prepared;

    let result = {
        let mut forward = |event: EngineEvent| {
            if hooks.is_deleting() {
                return;
            }
            match event {
                EngineEvent::Thinking => {}
                EngineEvent::Typing => hooks.on_phase(RunnerPhase::Typing),
                EngineEvent::Delta(text) => {
                    hooks.on_phase(RunnerPhase::Typing);
                    hooks.on_delta(&text);
                }
            }
        };
        let stream = stream_chat(request, &mut forward);
        tokio::pin!(stream);
        let delay = tokio::time::sleep(DEEP_THINKING_DELAY);
        tokio::pin!(delay);
        let mut deep_checked = false;
        loop {
            tokio::select! {
                outcome = &mut stream => break outcome,
                _ = &mut delay, if !deep_checked => {
                    deep_checked = true;
                    hooks.on_phase(RunnerPhase::DeepThinking);
                }
            }
        }
    };

    // 静默记账：无论正常完成还是取消，只要本轮有请求就写入当日用量；失败不影响主对话。
    if let Ok(outcome) = &result {
        if outcome.usage.requests > 0 || outcome.usage.estimated_requests > 0 {
            let (today, _) = local_usage_dates();
            let _ = db.record_usage(
                &today,
                &model,
                outcome.usage.prompt_tokens,
                outcome.usage.completion_tokens,
                outcome.usage.cached_tokens,
                outcome.usage.requests,
                outcome.usage.estimated_requests,
            );
        }
    }

    let increment_unread = match hooks.before_persist() {
        PersistDecision::Discard => return TurnOutcome::discarded(),
        PersistDecision::Persist { increment_unread } => increment_unread,
    };

    let mut turn_outcome = match result {
        Ok(outcome) if outcome.cancelled => {
            let content = outcome.content;
            let saved = if content.is_empty() {
                Ok(None)
            } else {
                db.add_assistant_message(&conversation_id, &content, false)
                    .map(Some)
                    .map_err(graceful)
            };
            match saved {
                Ok(saved) => {
                    if let Some((message, _, _)) = &saved {
                        let _ = db.attach_tool_calls_to_message(&conversation_id, message.id);
                        attach_pending_revisions(&db, &tool_session, message.id, hooks);
                    }
                    TurnOutcome::aborted(content, saved)
                }
                Err(err) => TurnOutcome::failed(content, err, None),
            }
        }
        Ok(outcome) => {
            let content = outcome.content;
            let saved = if content.is_empty() {
                Ok(None)
            } else {
                db.add_assistant_message(&conversation_id, &content, increment_unread)
                    .map(Some)
                    .map_err(graceful)
            };
            match saved {
                Ok(Some((message, conversation, total_unread))) => {
                    let _ = db.attach_tool_calls_to_message(&conversation_id, message.id);
                    attach_pending_revisions(&db, &tool_session, message.id, hooks);
                    TurnOutcome {
                        status: TurnStatus::Completed,
                        content,
                        message_id: Some(message.id),
                        error: None,
                        updated_at: Some(conversation.updated_at),
                        last_message_preview: Some(conversation.last_message_preview),
                        unread_count: Some(conversation.unread_count),
                        total_unread: Some(total_unread),
                        wrote_hot_memory: false,
                    }
                }
                Ok(None) => {
                    let total_unread = db.total_unread_count().unwrap_or(0);
                    let conversation = db.get_conversation(&conversation_id).ok().flatten();
                    TurnOutcome {
                        status: TurnStatus::Completed,
                        content,
                        message_id: None,
                        error: None,
                        updated_at: Some(
                            conversation
                                .as_ref()
                                .map(|item| item.updated_at)
                                .unwrap_or_else(now_ms),
                        ),
                        last_message_preview: Some(
                            conversation
                                .as_ref()
                                .map(|item| item.last_message_preview.clone())
                                .unwrap_or_default(),
                        ),
                        unread_count: Some(
                            conversation
                                .as_ref()
                                .map(|item| item.unread_count)
                                .unwrap_or(0),
                        ),
                        total_unread: Some(total_unread),
                        wrote_hot_memory: false,
                    }
                }
                Err(err) => TurnOutcome::failed(content, err, None),
            }
        }
        Err(StreamError { graceful, partial }) => {
            let mut message_id = None;
            if !partial.is_empty() {
                if let Ok((message, _, _)) =
                    db.add_assistant_message(&conversation_id, &partial, false)
                {
                    let _ = db.attach_tool_calls_to_message(&conversation_id, message.id);
                    attach_pending_revisions(&db, &tool_session, message.id, hooks);
                    message_id = Some(message.id);
                }
            }
            TurnOutcome::failed(partial, graceful, message_id)
        }
    };
    turn_outcome.wrote_hot_memory = tool_session.wrote_hot_memory();
    turn_outcome
}

/// 把本轮 `remember` 暂存的修订（message_id = 0）绑定到真实助手消息，并逐条通知前端。
fn attach_pending_revisions(
    db: &ChatDb,
    session: &ToolSession,
    message_id: i64,
    hooks: &dyn RunnerHooks,
) {
    let ids = session.take_pending_revision_ids();
    if ids.is_empty() {
        return;
    }
    if db
        .attach_memory_revisions_to_message(&ids, message_id)
        .is_err()
    {
        return;
    }
    for id in &ids {
        if let Ok(Some(revision)) = db.get_revision(id) {
            hooks.on_memory_updated(&revision);
        }
    }
}

// ---------------------------------------------------------------------------
// 入口三：后台自动记忆抽取
// ---------------------------------------------------------------------------

pub async fn run_memory_extraction(
    data_dir: &Path,
    db: &ChatDb,
    conversation_id: &str,
    assistant_message_id: i64,
    api_key: &str,
) -> Option<MemoryRevision> {
    let cfg = load_config(data_dir).ok()?;
    if !cfg.memory.auto_remember {
        return None;
    }
    let history = db.messages(conversation_id).ok()?;
    let last_user = history.iter().rev().find(|item| item.role == "user")?;
    let revisions = db
        .conversation_revisions(conversation_id)
        .unwrap_or_default();
    let last_revision_message = revisions
        .iter()
        .map(|item| item.message_id)
        .max()
        .unwrap_or(0);
    let rounds_since_last = history
        .iter()
        .filter(|item| item.role == "user" && item.id > last_revision_message)
        .count();
    if !should_extract(&last_user.content, rounds_since_last) {
        return None;
    }
    if api_key.trim().is_empty() {
        return None;
    }
    let conversation = db.get_conversation(conversation_id).ok().flatten()?;
    let doc = memory::load_doc(data_dir, &conversation.agent_id).ok()?;
    let markdown = doc.render();
    let dialogue = history
        .iter()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|item| {
            let speaker = if item.role == "user" {
                "用户"
            } else {
                "助手"
            };
            format!("{speaker}：{}", item.content)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let (ops, usage) = extract_ops_with_usage(
        &cfg.provider.base_url,
        &cfg.provider.model,
        api_key,
        &markdown,
        &dialogue,
    )
    .await?;
    // 记忆抽取同样静默入账；失败不影响主流程。
    if usage.requests > 0 || usage.estimated_requests > 0 {
        let (today, _) = local_usage_dates();
        let _ = db.record_usage(
            &today,
            &cfg.provider.model,
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.cached_tokens,
            usage.requests,
            usage.estimated_requests,
        );
    }
    memory::apply_and_record(
        data_dir,
        db,
        &conversation.agent_id,
        conversation_id,
        assistant_message_id,
        &ops,
    )
    .ok()?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use uare_storage::bootstrap::bootstrap;
    use uare_storage::db::MessageToolCall;
    use uare_storage::policy::{set_policy_scope, PermissionScope, ToolPolicyAction};
    use uare_storage::workspace::compare_key;

    struct StubHooks {
        deleting: AtomicBool,
        phases: Mutex<Vec<RunnerPhase>>,
        deltas: Mutex<String>,
        started: Mutex<Vec<ToolStepEvent>>,
        finished: Mutex<Vec<ToolStepEvent>>,
        decision: Mutex<PersistDecision>,
    }

    impl StubHooks {
        fn new() -> Self {
            Self {
                deleting: AtomicBool::new(false),
                phases: Mutex::new(Vec::new()),
                deltas: Mutex::new(String::new()),
                started: Mutex::new(Vec::new()),
                finished: Mutex::new(Vec::new()),
                decision: Mutex::new(PersistDecision::Persist {
                    increment_unread: false,
                }),
            }
        }

        fn set_decision(&self, decision: PersistDecision) {
            *self.decision.lock().unwrap() = decision;
        }

        fn deltas(&self) -> String {
            self.deltas.lock().unwrap().clone()
        }

        fn finished(&self) -> Vec<ToolStepEvent> {
            self.finished.lock().unwrap().clone()
        }
    }

    impl RunnerHooks for StubHooks {
        fn is_deleting(&self) -> bool {
            self.deleting.load(Ordering::SeqCst)
        }

        fn on_phase(&self, phase: RunnerPhase) {
            self.phases.lock().unwrap().push(phase);
        }

        fn on_delta(&self, text: &str) {
            self.deltas.lock().unwrap().push_str(text);
        }

        fn on_tool_started(&self, event: ToolStepEvent) {
            self.started.lock().unwrap().push(event);
        }

        fn on_tool_finished(&self, event: ToolStepEvent) {
            self.finished.lock().unwrap().push(event);
        }

        fn before_persist(&self) -> PersistDecision {
            *self.decision.lock().unwrap()
        }
    }

    struct StubGate {
        requests: Mutex<Vec<ApprovalRequest>>,
        decisions: Mutex<VecDeque<ApprovalDecision>>,
        counter: AtomicUsize,
    }

    impl StubGate {
        fn new(decisions: Vec<ApprovalDecision>) -> Self {
            Self {
                requests: Mutex::new(Vec::new()),
                decisions: Mutex::new(decisions.into()),
                counter: AtomicUsize::new(0),
            }
        }

        fn requests(&self) -> Vec<ApprovalRequest> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl ApprovalGate for StubGate {
        fn request_approval<'a>(
            &'a self,
            request: ApprovalRequest,
        ) -> Pin<Box<dyn Future<Output = (Option<String>, ApprovalDecision)> + Send + 'a>> {
            Box::pin(async move {
                self.requests.lock().unwrap().push(request);
                let decision = self
                    .decisions
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(ApprovalDecision::Deny);
                let id = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
                (Some(format!("ap-test-{id}")), decision)
            })
        }
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    async fn read_request(sock: &mut TcpStream) -> Option<String> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = sock.read(&mut tmp).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
            let Some(pos) = find_subslice(&buf, b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&buf[..pos]).to_string();
            let length = head
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    if key.eq_ignore_ascii_case("content-length") {
                        value.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            let start = pos + 4;
            while buf.len() < start + length {
                let n = sock.read(&mut tmp).await.ok()?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            return Some(
                String::from_utf8_lossy(&buf[start..(start + length).min(buf.len())]).to_string(),
            );
        }
    }

    async fn spawn_mock<F>(handler: F) -> (String, Arc<Mutex<Vec<String>>>)
    where
        F: Fn(usize, &str) -> Vec<u8> + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = seen.clone();
        tokio::spawn(async move {
            let counter = AtomicUsize::new(0);
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let Some(body) = read_request(&mut sock).await else {
                    continue;
                };
                let idx = counter.fetch_add(1, Ordering::SeqCst);
                seen_clone.lock().unwrap().push(body.clone());
                let response = handler(idx, &body);
                let _ = sock.write_all(&response).await;
                let _ = sock.flush().await;
                let _ = sock.shutdown().await;
            }
        });
        (format!("http://{addr}"), seen)
    }

    fn sse_text(text: &str) -> Vec<u8> {
        let chunk = json!({"choices": [{"delta": {"content": text}}]});
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\ndata: [DONE]\n\n"
        )
        .into_bytes()
    }

    fn sse_tool_call(call_id: &str, name: &str, arguments: &str) -> Vec<u8> {
        let first = json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": call_id, "type": "function", "function": {"name": name, "arguments": ""}}]}}]});
        let second = json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": arguments}}]}}]});
        let finish = json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]});
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {first}\n\ndata: {second}\n\ndata: {finish}\n\ndata: [DONE]\n\n"
        )
        .into_bytes()
    }

    fn json_ok(body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn temp_data_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|item| item.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("uare-runner-{tag}-{}-{stamp}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        bootstrap(&dir).unwrap();
        dir
    }

    fn point_provider_to(data_dir: &Path, base_url: &str) {
        update_config(data_dir, |cfg| {
            cfg.provider.base_url = base_url.to_string();
            cfg.provider.reasoning_effort = uare_storage::ReasoningEffort::None;
        })
        .unwrap();
    }

    fn prepare_for(
        data_dir: &Path,
        db: &ChatDb,
        conversation_id: &str,
        text: Option<&str>,
        hooks: Arc<StubHooks>,
        gate: Arc<StubGate>,
        cancel: CancellationToken,
        anchors: &Mutex<HashMap<String, i64>>,
    ) -> Result<PreparedTurn, ErrorGraceful> {
        let locks = Arc::new(PathLocks::new());
        prepare_turn(TurnInput {
            data_dir,
            db,
            conversation_id,
            new_user_text: text,
            attachment_blobs: &[],
            api_key: "sk-runner-test".to_string(),
            cancel,
            path_locks: locks,
            window_anchors: anchors,
            hooks,
            approval_gate: gate,
        })
    }

    #[tokio::test]
    async fn full_conversation_and_onboarding_exit_loop() {
        let data_dir = temp_data_dir("chat");
        let db = ChatDb::open(&data_dir).unwrap();
        let conversation = db.create_conversation("default", "小芽", "你好呀").unwrap();
        let (url, seen) = spawn_mock(|_, _| sse_text("收到啦")).await;
        point_provider_to(&data_dir, &url);
        let anchors = Mutex::new(HashMap::new());
        let baseline_messages = db.messages(&conversation.id).unwrap().len();
        let baseline_users = db
            .messages(&conversation.id)
            .unwrap()
            .iter()
            .filter(|item| item.role == "user")
            .count();
        let baseline_assistants = db
            .messages(&conversation.id)
            .unwrap()
            .iter()
            .filter(|item| item.role == "assistant")
            .count();

        // 空文本 + 空附件被拦截，且不产生数据库写入。
        let hooks = Arc::new(StubHooks::new());
        let gate = Arc::new(StubGate::new(Vec::new()));
        let blocked = prepare_for(
            &data_dir,
            &db,
            &conversation.id,
            Some("   "),
            hooks.clone(),
            gate.clone(),
            CancellationToken::new(),
            &anchors,
        );
        assert_eq!(blocked.err().unwrap().message, "说点什么再发送吧。");
        assert_eq!(
            db.messages(&conversation.id).unwrap().len(),
            baseline_messages
        );

        for round in 1..=3 {
            let hooks = Arc::new(StubHooks::new());
            let gate = Arc::new(StubGate::new(Vec::new()));
            let prepared = prepare_for(
                &data_dir,
                &db,
                &conversation.id,
                Some(&format!("第{round}轮消息")),
                hooks.clone(),
                gate,
                CancellationToken::new(),
                &anchors,
            )
            .unwrap();
            assert!(prepared.user_message.is_some());
            assert_eq!(
                prepared.user_message.as_ref().unwrap().content,
                format!("第{round}轮消息")
            );
            assert!(prepared.notifications.flash_enabled);
            assert!(prepared.trigger_memory);
            let before = load_config(&data_dir).unwrap().active.onboarding_completed;
            if round < 3 {
                assert!(!before, "第 {round} 轮不应完成新手引导");
            }
            let outcome = run_turn(&db, prepared, hooks.as_ref()).await;
            assert_eq!(outcome.status, TurnStatus::Completed);
            assert_eq!(outcome.content, "收到啦");
            assert_eq!(outcome.message_id.is_some(), true);
            assert!(hooks.deltas().contains("收到啦"));
            assert!(hooks.phases.lock().unwrap().contains(&RunnerPhase::Typing));
            if round == 3 {
                assert!(load_config(&data_dir).unwrap().active.onboarding_completed);
            }
        }
        let messages = db.messages(&conversation.id).unwrap();
        assert_eq!(messages.len(), baseline_messages + 6);
        assert_eq!(
            messages.iter().filter(|item| item.role == "user").count(),
            baseline_users + 3
        );
        assert_eq!(
            messages
                .iter()
                .filter(|item| item.role == "assistant")
                .count(),
            baseline_assistants + 3
        );
        assert!(seen.lock().unwrap().len() >= 3);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn tool_loop_approval_matrix_and_audit_chain() {
        let data_dir = temp_data_dir("tools");
        let db = ChatDb::open(&data_dir).unwrap();
        let conversation = db.create_conversation("default", "小芽", "你好呀").unwrap();
        set_policy_scope(&data_dir, "default", PermissionScope::Global).unwrap();
        let workspace = ensure_workspace(&data_dir, "default").unwrap();
        let readme = workspace.join("readme.txt");
        std::fs::write(&readme, "你好世界").unwrap();
        let allowed_path = workspace.join("allowed.txt").to_string_lossy().to_string();
        let denied_path = workspace.join("denied.txt").to_string_lossy().to_string();
        let always_path = workspace.join("always.txt").to_string_lossy().to_string();

        let (url, _seen) = spawn_mock(move |idx, _| match idx {
            0 => sse_tool_call(
                "call-read",
                "read_file",
                &json!({"path": "readme.txt"}).to_string(),
            ),
            1 => sse_tool_call(
                "call-allow",
                "write_file",
                &json!({"path": "allowed.txt", "content": "第一版"}).to_string(),
            ),
            2 => sse_tool_call(
                "call-deny",
                "write_file",
                &json!({"path": "denied.txt", "content": "不该写入"}).to_string(),
            ),
            3 => sse_tool_call(
                "call-always",
                "write_file",
                &json!({"path": "always.txt", "content": "永久允许"}).to_string(),
            ),
            _ => sse_text("都处理完了"),
        })
        .await;
        point_provider_to(&data_dir, &url);

        let hooks = Arc::new(StubHooks::new());
        let gate = Arc::new(StubGate::new(vec![
            ApprovalDecision::AllowOnce,
            ApprovalDecision::Deny,
            ApprovalDecision::AllowAlways,
        ]));
        let anchors = Mutex::new(HashMap::new());
        let prepared = prepare_for(
            &data_dir,
            &db,
            &conversation.id,
            Some("帮我整理一下文件"),
            hooks.clone(),
            gate.clone(),
            CancellationToken::new(),
            &anchors,
        )
        .unwrap();
        let outcome = run_turn(&db, prepared, hooks.as_ref()).await;
        assert_eq!(outcome.status, TurnStatus::Completed);
        assert_eq!(outcome.content, "都处理完了");
        let message_id = outcome.message_id.unwrap();

        // 审批矩阵：仅 write_file 需要审批，共 3 次，read_file 自动放行。
        let requests = gate.requests();
        assert_eq!(requests.len(), 3);
        assert!(requests.iter().all(|item| item.tool_name == "write_file"));
        assert_eq!(requests[0].target_path, allowed_path);
        assert_eq!(requests[1].target_path, denied_path);
        assert_eq!(requests[2].target_path, always_path);

        let tool_calls: Vec<MessageToolCall> = db.tool_calls(&conversation.id).unwrap();
        assert_eq!(tool_calls.len(), 4);
        let status_of = |name: &str| -> String {
            tool_calls
                .iter()
                .find(|item| item.tool_name == name)
                .map(|item| item.status.clone())
                .unwrap_or_default()
        };
        assert_eq!(status_of("read_file"), "ok");
        assert!(tool_calls
            .iter()
            .all(|item| item.message_id == Some(message_id)));

        let write_calls: Vec<&MessageToolCall> = tool_calls
            .iter()
            .filter(|item| item.tool_name == "write_file")
            .collect();
        assert_eq!(write_calls.len(), 3);
        assert_eq!(write_calls[0].status, "ok");
        assert_eq!(write_calls[1].status, "denied");
        assert_eq!(write_calls[2].status, "ok");

        assert_eq!(std::fs::read_to_string(&allowed_path).unwrap(), "第一版");
        assert!(std::fs::read_to_string(&always_path)
            .unwrap()
            .contains("永久允许"));
        assert!(!std::path::Path::new(&denied_path).exists());

        // file_audit_logs 写入并可被另一伙伴查到。
        let audit = db
            .find_recent_other_agent_edit(
                &compare_key(&workspace.join("allowed.txt")),
                "other-agent",
                3600,
            )
            .unwrap();
        assert!(audit.is_some());
        assert_eq!(audit.unwrap().action, "write");
        let always_audit = db
            .find_recent_other_agent_edit(
                &compare_key(&workspace.join("always.txt")),
                "other-agent",
                3600,
            )
            .unwrap();
        assert!(always_audit.is_some());

        // AllowAlways 持久化 policy.toml。
        let policy = load_policy(&data_dir, "default").unwrap();
        assert_eq!(policy.global_policy.write_file, ToolPolicyAction::Auto);

        let finished = hooks.finished();
        assert!(finished.iter().any(|item| item.approval_id.is_some()));
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn cancel_keeps_partial_and_discard_writes_nothing() {
        // (a) 取消：保留已输出部分正文。
        let data_dir = temp_data_dir("cancel");
        let db = ChatDb::open(&data_dir).unwrap();
        let conversation = db.create_conversation("default", "小芽", "你好呀").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    if read_request(&mut sock).await.is_none() {
                        return;
                    }
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(head.as_bytes()).await;
                    let delta = json!({"choices":[{"delta":{"content":"部分正文"}}]});
                    let _ = sock
                        .write_all(format!("data: {delta}\n\n").as_bytes())
                        .await;
                    let _ = sock.flush().await;
                    tokio::time::sleep(Duration::from_secs(30)).await;
                });
            }
        });
        let url = format!("http://{addr}");
        point_provider_to(&data_dir, &url);

        let hooks = Arc::new(StubHooks::new());
        let gate = Arc::new(StubGate::new(Vec::new()));
        let cancel = CancellationToken::new();
        let anchors = Mutex::new(HashMap::new());
        let prepared = prepare_for(
            &data_dir,
            &db,
            &conversation.id,
            Some("讲个长故事"),
            hooks.clone(),
            gate,
            cancel.clone(),
            &anchors,
        )
        .unwrap();
        let db_clone = db.clone();
        let hooks_clone = hooks.clone();
        let task =
            tokio::spawn(async move { run_turn(&db_clone, prepared, hooks_clone.as_ref()).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel.cancel();
        let outcome = task.await.unwrap();
        assert_eq!(outcome.status, TurnStatus::Aborted);
        assert_eq!(outcome.content, "部分正文");
        let message_id = outcome.message_id.unwrap();
        let messages = db.messages(&conversation.id).unwrap();
        let saved = messages.iter().find(|item| item.id == message_id).unwrap();
        assert_eq!(saved.role, "assistant");
        assert_eq!(saved.content, "部分正文");
        let _ = std::fs::remove_dir_all(&data_dir);

        // (b) 落库前被删除竞态：Discard 时零写入。
        let data_dir = temp_data_dir("discard");
        let db = ChatDb::open(&data_dir).unwrap();
        let conversation = db.create_conversation("default", "小芽", "你好呀").unwrap();
        let (url, _seen) = spawn_mock(|_, _| sse_text("这条不该落库")).await;
        point_provider_to(&data_dir, &url);
        let hooks = Arc::new(StubHooks::new());
        hooks.set_decision(PersistDecision::Discard);
        let gate = Arc::new(StubGate::new(Vec::new()));
        let baseline = db.messages(&conversation.id).unwrap().len();
        let baseline_assistants = db
            .messages(&conversation.id)
            .unwrap()
            .iter()
            .filter(|item| item.role == "assistant")
            .count();
        let anchors = Mutex::new(HashMap::new());
        let prepared = prepare_for(
            &data_dir,
            &db,
            &conversation.id,
            Some("说点什么"),
            hooks.clone(),
            gate,
            CancellationToken::new(),
            &anchors,
        )
        .unwrap();
        let outcome = run_turn(&db, prepared, hooks.as_ref()).await;
        assert_eq!(outcome.status, TurnStatus::Discarded);
        assert!(outcome.message_id.is_none());
        assert!(outcome.content.is_empty());
        let messages = db.messages(&conversation.id).unwrap();
        assert_eq!(messages.len(), baseline + 1);
        assert_eq!(
            messages
                .iter()
                .filter(|item| item.role == "assistant")
                .count(),
            baseline_assistants
        );
        assert_eq!(messages.last().map(|item| item.role.as_str()), Some("user"));
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn memory_extraction_updates_doc_and_records_revision() {
        let data_dir = temp_data_dir("memory");
        let db = ChatDb::open(&data_dir).unwrap();
        let conversation = db.create_conversation("default", "小芽", "你好呀").unwrap();
        let (_, _) = db
            .add_user_message(&conversation.id, "请记住，我叫阿远，喜欢喝乌龙茶", "小芽")
            .unwrap();
        let (assistant, _, _) = db
            .add_assistant_message(&conversation.id, "好的，我记住啦。", false)
            .unwrap();

        let reply = json!({
            "choices": [{
                "message": {
                    "content": "{\"ops\":[{\"op\":\"add\",\"category\":\"about\",\"text\":\"用户叫阿远，喜欢喝乌龙茶\"}]}"
                }
            }]
        })
        .to_string();
        let (url, seen) = spawn_mock(move |_, _| json_ok(&reply)).await;
        point_provider_to(&data_dir, &url);

        let revision = run_memory_extraction(
            &data_dir,
            &db,
            &conversation.id,
            assistant.id,
            "sk-runner-test",
        )
        .await
        .expect("memory extraction should record a revision");
        assert_eq!(revision.message_id, assistant.id);
        assert_eq!(revision.conversation_id, conversation.id);

        let revisions = db.conversation_revisions(&conversation.id).unwrap();
        assert_eq!(revisions.len(), 1);
        let doc = memory::load_doc(&data_dir, "default").unwrap();
        assert!(doc.render().contains("阿远"));
        assert!(!seen.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn save_skill_approval_cannot_escalate_or_allow_session_write() {
        let data_dir = temp_data_dir("save-skill-approval");
        let db = ChatDb::open(&data_dir).unwrap();
        let conversation = db.create_conversation("default", "小芽", "你好呀").unwrap();
        set_policy_scope(&data_dir, "default", PermissionScope::Global).unwrap();
        let workspace = ensure_workspace(&data_dir, "default").unwrap();
        let note_path = workspace.join("note.txt").to_string_lossy().to_string();
        let save_args = json!({
            "name": "周报整理",
            "description": "把零散记录整理成周报",
            "content": "1. 收集记录\n2. 归类\n3. 成稿"
        })
        .to_string();
        let save_args_1 = save_args.clone();
        let save_args_2 = save_args;
        let note_args_1 = json!({"path": "note.txt", "content": "第一版"}).to_string();
        let note_args_2 = json!({"path": "note.txt", "content": "第二版"}).to_string();

        let (url, _seen) = spawn_mock(move |idx, _| match idx {
            0 => sse_tool_call("call-save-1", "save_skill", &save_args_1),
            1 => sse_tool_call("call-save-2", "save_skill", &save_args_2),
            2 => sse_tool_call("call-note-1", "write_file", &note_args_1),
            3 => sse_tool_call("call-note-2", "write_file", &note_args_2),
            _ => sse_text("都处理完了"),
        })
        .await;
        point_provider_to(&data_dir, &url);

        let hooks = Arc::new(StubHooks::new());
        let gate = Arc::new(StubGate::new(vec![
            ApprovalDecision::AllowAlways,
            ApprovalDecision::AllowSessionWrite,
            ApprovalDecision::AllowOnce,
            ApprovalDecision::AllowOnce,
        ]));
        let anchors = Mutex::new(HashMap::new());
        let prepared = prepare_for(
            &data_dir,
            &db,
            &conversation.id,
            Some("把这套流程存成技能"),
            hooks.clone(),
            gate.clone(),
            CancellationToken::new(),
            &anchors,
        )
        .unwrap();
        let outcome = run_turn(&db, prepared, hooks.as_ref()).await;
        assert_eq!(outcome.status, TurnStatus::Completed);
        assert_eq!(outcome.content, "都处理完了");

        let requests = gate.requests();
        assert_eq!(
            requests.len(),
            4,
            "save_skill 的「总是允许 / 本轮允许改文件」都只按本次放行，不能豁免后续审批"
        );
        let names: Vec<&str> = requests
            .iter()
            .map(|item| item.tool_name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["save_skill", "save_skill", "write_file", "write_file"]
        );
        assert_eq!(requests[0].summary, "新建技能「周报整理」");
        assert_eq!(requests[1].summary, "更新技能「周报整理」");
        assert!(requests[0]
            .diff_preview
            .as_deref()
            .unwrap_or("")
            .contains("+name:"));

        let detail = uare_storage::skills::read_skill_detail(&data_dir, "周报整理").unwrap();
        assert_eq!(detail.description, "把零散记录整理成周报");
        assert_eq!(detail.content, "1. 收集记录\n2. 归类\n3. 成稿");
        let policy = uare_storage::policy::load_policy(&data_dir, "default").unwrap();
        assert!(policy.allows_skill("周报整理"));
        assert_eq!(policy.action_for("save_skill"), ToolPolicyAction::Ask);
        assert_eq!(policy.global_policy.write_file, ToolPolicyAction::Ask);
        assert!(!policy.global_policy.has_custom_approvals());
        assert_eq!(std::fs::read_to_string(&note_path).unwrap(), "第二版");
        let calls = db.tool_calls(&conversation.id).unwrap();
        assert_eq!(calls.len(), 4);
        assert!(calls.iter().all(|item| item.status == "ok"));
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn run_script_is_serial_with_batch_summary() {
        let data_dir = temp_data_dir("ptc");
        let db = ChatDb::open(&data_dir).unwrap();
        let conversation = db.create_conversation("default", "小满", "ptc").unwrap();
        let session = ToolSession::new(
            data_dir.clone(),
            "default",
            uare_storage::policy::AgentPolicy::default(),
            Arc::new(PathLocks::new()),
        );
        let bridge = RunnerToolBridge {
            data_dir: data_dir.clone(),
            db: db.clone(),
            conversation_id: conversation.id.clone(),
            agent_id: "default".to_string(),
            agent_name: "小满".to_string(),
            session,
            hooks: Arc::new(StubHooks::new()),
            approval_gate: Arc::new(StubGate::new(vec![])),
            session_write_allowed: AtomicBool::new(false),
        };
        assert!(!bridge.is_parallel_safe("run_script"));
        assert_eq!(
            running_summary("run_script", "整理笔记"),
            "正在批量整理 整理笔记…"
        );

        let root = uare_storage::workspace::workspace_dir(&data_dir, "default");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("notes.md"), "alpha 1\nbeta 2\n").unwrap();

        let result = bridge
            .run(ToolCallRequest {
                id: "call-1".to_string(),
                name: "run_script".to_string(),
                arguments: r#"{"code":"const t = uare.read_file('notes.md'); return { lines: t.split('\\n').filter(Boolean).length };","purpose":"统计笔记行数"}"#.to_string(),
            })
            .await;
        assert_eq!(result.status, "ok", "{}", result.content);
        assert_eq!(result.summary, "已批量整理：读取 1 个文件");
        assert!(result.content.contains("\"lines\":2"), "{}", result.content);
        let _ = std::fs::remove_dir_all(&data_dir);
    }
}
