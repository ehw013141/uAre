import { invoke } from "@tauri-apps/api/core";

/**
 * 附件图片直连地址（Tauri 自定义只读协议 `uare-asset`）。
 * Windows WebView2 走 `http://uare-asset.localhost/<id>`，其他平台走 `uare-asset://localhost/<id>`。
 */
export function attachmentAssetUrl(attachmentId: string): string {
  const encoded = encodeURIComponent(attachmentId);
  const isWindows = typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);
  return isWindows
    ? `http://uare-asset.localhost/${encoded}`
    : `uare-asset://localhost/${encoded}`;
}

/**
 * 伙伴头像直连地址（`uare-asset` 的 `/agent-avatar/<agent_id>` 路由）。
 * 带 `v=<avatar_version>` 时头像文件更新会自然破缓存。
 */
export function agentAvatarUrl(agentId: string, version?: number | null): string {
  const encoded = encodeURIComponent(agentId);
  const suffix = version ? `?v=${version}` : "";
  const isWindows = typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);
  return isWindows
    ? `http://uare-asset.localhost/agent-avatar/${encoded}${suffix}`
    : `uare-asset://localhost/agent-avatar/${encoded}${suffix}`;
}

export type ReasoningEffort = "none" | "low" | "medium" | "high";

export interface ProviderConfig {
  preset: string;
  base_url: string;
  model: string;
  reasoning_effort: ReasoningEffort;
}

export interface NotificationsConfig {
  sound_enabled: boolean;
  flash_enabled: boolean;
  toast_enabled: boolean;
}

export interface BootstrapState {
  initialized: boolean;
  has_api_key: boolean;
  data_dir: string;
  is_portable: boolean;
  active_agent_id: string;
  provider: ProviderConfig;
  notifications: NotificationsConfig;
  setup_completed: boolean;
}

export interface AgentMeta {
  id: string;
  name: string;
  description: string;
  greeting: string;
  tags: string[];
  avatar?: string | null;
  avatar_version?: number | null;
}

export interface AgentAndPresets {
  active: AgentMeta;
  presets: AgentMeta[];
}

export interface SoulTemplate {
  id: string;
  name: string;
  description: string;
  content: string;
}

export interface ProviderInput {
  preset: string;
  base_url: string;
  model: string;
  api_key: string;
  reasoning_effort: ReasoningEffort;
}

export interface ProviderProfile {
  base_url: string;
  model: string;
}

export interface ProviderProfilesView {
  saved_presets: string[];
  profiles: Record<string, ProviderProfile>;
}

export interface ClearKeyResult {
  cleared_preset: string;
  saved_presets: string[];
  all_cleared: boolean;
}

export interface Conversation {
  id: string;
  agent_id: string;
  agent_name: string;
  title: string;
  last_message_preview: string;
  pinned: boolean;
  created_at: number;
  updated_at: number;
  unread_count: number;
  parent_conversation_id?: string | null;
  forked_from_message_id?: number | null;
  parent_title?: string | null;
}

export interface AttachmentRecord {
  id: string;
  message_id: number;
  conversation_id: string;
  kind: "image" | "text_file" | "pdf";
  original_name: string;
  mime_type: string;
  rel_path: string;
  byte_size: number;
  extracted_text?: string | null;
  width?: number | null;
  height?: number | null;
  created_at: number;
}

export interface StagedAttachment {
  id: string;
  kind: "image" | "text_file" | "pdf";
  original_name: string;
  mime_type: string;
  byte_size: number;
  extracted_text?: string | null;
  width?: number | null;
  height?: number | null;
  preview_data_url?: string | null;
}

export type AttachmentFilter = "all" | "image" | "pdf" | "text";

export interface PickAttachmentsResult {
  staged: StagedAttachment[];
  errors: string[];
  cancelled: boolean;
}

export interface MemoryRevision {
  id: string;
  agent_id: string;
  conversation_id: string;
  message_id: number;
  summary: string;
  ops_json: string;
  before_markdown: string;
  after_markdown: string;
  undone: boolean;
  created_at: number;
  /** 修订写到哪：memory = MEMORY.md，journal/lessons/ideas = 三页冷本子。 */
  target: "memory" | "journal" | "lessons" | "ideas";
}

export interface AgentNoteItem {
  date: string;
  text: string;
}

export interface MemoryUpdatedPayload {
  conversation_id: string;
  revision: MemoryRevision;
}

export interface MemoryState {
  agent_id: string;
  markdown: string;
  about: string[];
  preference: string[];
  recent: string[];
  used_chars: number;
  limit: number;
  percent: number;
  auto_remember: boolean;
}

export interface DreamState {
  agent_id: string;
  last_message_id: number;
  last_dream_day: string;
  last_summary: string;
  updated_at: number;
}

export interface DreamOutcome {
  ran: boolean;
  memory_changed: boolean;
  notes_changed: number;
  summary: string;
  state: DreamState;
}

export interface UsageBucket {
  prompt_tokens: number;
  completion_tokens: number;
  cached_tokens: number;
  request_count: number;
  estimated_count: number;
}

export interface UsageSummary {
  today: UsageBucket;
  last_7_days: UsageBucket;
  total: UsageBucket;
}

export interface Message {
  id: number;
  conversation_id: string;
  role: string;
  content: string;
  created_at: number;
  attachments: AttachmentRecord[];
}

export type GenerationPhase = "thinking" | "deep_thinking" | "typing";

export type PermissionScope = "workspace" | "global";

export type ApprovalDecision = "allow_once" | "allow_session_write" | "allow_always" | "deny";

export interface ToolEventPayload {
  call_id: string;
  approval_id?: string | null;
  tool_name: string;
  target_path: string;
  status: string;
  summary: string;
  detail_text?: string | null;
  diff_preview?: string | null;
  warning?: string | null;
}

export interface ToolCallRecord {
  id: string;
  conversation_id: string;
  message_id?: number | null;
  tool_name: string;
  target_path: string;
  status: string;
  summary: string;
  detail_text?: string | null;
  created_at: number;
}

export interface PendingApproval {
  approval_id: string;
  conversation_id: string;
  generation_id: number;
  tool_name: string;
  target_path: string;
  summary: string;
  diff_preview?: string | null;
  warning?: string | null;
  created_at_ms: number;
}

export interface AgentPolicyView {
  scope: PermissionScope;
  workspace_path: string;
  enabled_skills: string[];
  has_custom_approvals: boolean;
}

export interface SkillMeta {
  name: string;
  description: string;
}

export interface SkillDetail extends SkillMeta {
  content: string;
}

export type StreamEventKind =
  | "started"
  | "phase_changed"
  | "delta"
  | "tool_started"
  | "approval_required"
  | "tool_finished"
  | "completed"
  | "aborted"
  | "failed";

export interface StreamPayload {
  kind: StreamEventKind;
  conversation_id: string;
  generation_id: number;
  phase?: GenerationPhase;
  text?: string;
  message_id?: number;
  final_content?: string;
  updated_at?: number;
  last_message_preview?: string;
  unread_count?: number;
  total_unread?: number;
  error?: GracefulError;
  partial?: string;
  tool?: ToolEventPayload;
}

export interface UnreadClearedPayload {
  conversation_id: string;
  total_unread: number;
}

export interface RuntimeSnapshot {
  conversation_id: string;
  generation_id: number;
  phase: GenerationPhase;
  started_at_ms: number;
  partial_text: string;
}

export interface SendAck {
  conversation_id: string;
  generation_id: number;
  conversation: Conversation | null;
  user_message?: Message | null;
}

export type GracefulAction = "retry" | "check_key" | "open_provider_settings";

/** 更新状态（与 Rust 侧 `UpdateStatus` 的 `kind` 标签一一对应）。 */
export type UpdateStatus =
  | { kind: "idle" }
  | { kind: "checking" }
  | { kind: "up_to_date"; current_version: string }
  | { kind: "portable_available"; version: string; notes?: string | null; release_url: string }
  | { kind: "downloading"; version: string }
  | { kind: "ready_to_restart"; version: string; notes?: string | null }
  | { kind: "failed"; message: string };

export interface GracefulError {
  message: string;
  action: GracefulAction;
  code?: string | null;
}

const gracefulActions: GracefulAction[] = ["retry", "check_key", "open_provider_settings"];

export function toGracefulError(err: unknown): GracefulError | null {
  if (err && typeof err === "object" && "message" in err && "action" in err) {
    const candidate = err as Partial<GracefulError>;
    if (
      typeof candidate.message === "string" &&
      gracefulActions.includes(candidate.action as GracefulAction)
    ) {
      return candidate as GracefulError;
    }
  }
  return null;
}

export const api = {
  bootstrapState: () => invoke<BootstrapState>("get_bootstrap_state"),
  testAndSaveProvider: (input: ProviderInput) =>
    invoke<ProviderConfig>("test_and_save_provider", { input }),
  providerProfiles: () => invoke<ProviderProfilesView>("get_provider_profiles"),
  listProviderModels: (preset: string, baseUrl: string) =>
    invoke<string[]>("list_provider_models", { preset, baseUrl }),
  clearProviderApiKey: (preset: string) =>
    invoke<ClearKeyResult>("clear_provider_api_key", { preset }),
  updatePreferences: (reasoningEffort: ReasoningEffort, notifications: NotificationsConfig) =>
    invoke<{ provider: ProviderConfig; notifications: NotificationsConfig }>(
      "update_preferences",
      { reasoningEffort, notifications },
    ),
  agentAndPresets: () => invoke<AgentAndPresets>("get_active_agent_and_presets"),
  listSoulTemplates: () => invoke<SoulTemplate[]>("list_soul_templates"),
  readAgentSoul: (agentId: string) => invoke<string>("read_agent_soul", { agentId }),
  saveAgentSoul: (agentId: string, content: string) =>
    invoke<string>("save_agent_soul", { agentId, content }),
  applySoulTemplate: (agentId: string, templateId: string) =>
    invoke<void>("apply_soul_template", { agentId, templateId }),
  switchAgent: (agentId: string) => invoke<AgentMeta>("switch_agent", { agentId }),
  completeInitialSetup: (agentName?: string | null, templateId?: string | null) =>
    invoke<AgentMeta>("complete_initial_setup", {
      agentName: agentName ?? null,
      templateId: templateId ?? null,
    }),
  pickAndSetAgentAvatar: (agentId: string) =>
    invoke<AgentMeta | null>("pick_and_set_agent_avatar", { agentId }),
  clearAgentAvatar: (agentId: string) => invoke<AgentMeta>("clear_agent_avatar", { agentId }),
  updateAgentName: (agentId: string, name: string) =>
    invoke<AgentMeta>("update_agent_name", { agentId, name }),
  clearApiKey: () => invoke<void>("clear_api_key"),
  openDataDir: () => invoke<string>("open_data_dir"),
  listConversations: () => invoke<Conversation[]>("list_conversations"),
  createConversation: (agentId?: string) =>
    invoke<Conversation>("create_conversation", { agentId }),
  messages: (conversationId: string) =>
    invoke<Message[]>("get_messages", { conversationId }),
  renameConversation: (conversationId: string, title: string) =>
    invoke<Conversation>("rename_conversation", { conversationId, title }),
  setConversationPinned: (conversationId: string, pinned: boolean) =>
    invoke<Conversation>("set_conversation_pinned", { conversationId, pinned }),
  forkConversation: (conversationId: string, messageId: number) =>
    invoke<Conversation>("fork_conversation", { conversationId, messageId }),
  deleteConversation: (conversationId: string) =>
    invoke<boolean>("delete_conversation", { conversationId }),
  searchConversations: (query: string) =>
    invoke<string[]>("search_conversations", { query }),
  sendMessage: (conversationId: string, text: string, attachmentIds: string[] = []) =>
    invoke<SendAck>("send_message", { conversationId, text, attachmentIds }),
  stageAttachmentFile: (path: string) =>
    invoke<StagedAttachment>("stage_attachment_file", { path }),
  stagePastedImage: (dataUrl: string) =>
    invoke<StagedAttachment>("stage_pasted_image", { dataUrl }),
  pickAndStageAttachments: (filter: AttachmentFilter) =>
    invoke<PickAttachmentsResult>("pick_and_stage_attachments", { filter }),
  readAttachmentPreview: (attachmentId: string) =>
    invoke<string>("read_attachment_preview", { attachmentId }),
  removeStagedAttachment: (attachmentId: string) =>
    invoke<void>("remove_staged_attachment", { attachmentId }),
  memory: (agentId: string) => invoke<MemoryState>("get_memory", { agentId }),
  saveMemory: (agentId: string, doc: { about: string[]; preference: string[]; recent: string[] }) =>
    invoke<MemoryState>("save_memory", {
      agentId,
      about: doc.about,
      preference: doc.preference,
      recent: doc.recent,
    }),
  setAutoRemember: (enabled: boolean) =>
    invoke<boolean>("set_auto_remember", { enabled }),
  dreamState: (agentId: string) => invoke<DreamState>("get_dream_state", { agentId }),
  runDreamNow: (agentId: string) => invoke<DreamOutcome>("run_dream_now", { agentId }),
  memoryRevisions: (conversationId: string) =>
    invoke<MemoryRevision[]>("get_memory_revisions", { conversationId }),
  undoMemoryRevision: (revisionId: string) =>
    invoke<MemoryRevision>("undo_memory_revision", { revisionId }),
  agentNotes: (agentId: string, kind: "journal" | "lessons" | "ideas") =>
    invoke<AgentNoteItem[]>("get_agent_notes", { agentId, kind }),
  saveAgentNotes: (
    agentId: string,
    kind: "journal" | "lessons" | "ideas",
    items: AgentNoteItem[],
  ) => invoke<AgentNoteItem[]>("save_agent_notes", { agentId, kind, items }),
  retryReply: (conversationId: string) =>
    invoke<SendAck>("retry_reply", { conversationId }),
  stopGeneration: (conversationId: string) =>
    invoke<void>("stop_generation", { conversationId }),
  setSidebarCollapsed: (collapsed: boolean) =>
    invoke<void>("set_sidebar_collapsed", { collapsed }),
  setViewingConversation: (conversationId: string | null) =>
    invoke<number>("set_viewing_conversation", { conversationId }),
  runtimeSnapshots: () => invoke<RuntimeSnapshot[]>("get_runtime_snapshots"),
  hideToTray: () => invoke<void>("hide_to_tray"),
  getToolCalls: (conversationId: string) =>
    invoke<ToolCallRecord[]>("get_tool_calls", { conversationId }),
  resolveToolApproval: (approvalId: string, decision: ApprovalDecision) =>
    invoke<boolean>("resolve_tool_approval", { approvalId, decision }),
  getPendingApprovals: () => invoke<PendingApproval[]>("get_pending_approvals"),
  getAgentPolicy: (agentId: string) => invoke<AgentPolicyView>("get_agent_policy", { agentId }),
  setAgentScope: (agentId: string, scope: PermissionScope) =>
    invoke<AgentPolicyView>("set_agent_scope", { agentId, scope }),
  openAgentWorkspace: (agentId: string) => invoke<string>("open_agent_workspace", { agentId }),
  resetAgentPolicyDefaults: (agentId: string) =>
    invoke<AgentPolicyView>("reset_agent_policy_defaults", { agentId }),
  listAvailableSkills: () => invoke<SkillMeta[]>("list_available_skills"),
  getSkillDetail: (name: string) => invoke<SkillDetail>("get_skill_detail", { name }),
  saveSkillManual: (agentId: string, name: string, description: string, content: string) =>
    invoke<SkillMeta>("save_skill_manual", { agentId, name, description, content }),
  deleteSkillManual: (agentId: string, name: string) =>
    invoke<void>("delete_skill_manual", { agentId, name }),
  setAgentSkills: (agentId: string, enabledSkills: string[]) =>
    invoke<AgentPolicyView>("set_agent_skills", { agentId, enabledSkills }),
  openSkillsDir: () => invoke<string>("open_skills_dir"),
  usageSummary: () => invoke<UsageSummary>("get_usage_summary"),
  clearUsageSummary: () => invoke<UsageSummary>("clear_usage_summary"),
  getUpdateStatus: () => invoke<UpdateStatus>("get_update_status"),
  checkForUpdate: () => invoke<UpdateStatus>("check_for_update"),
  installReadyUpdate: () => invoke<void>("install_ready_update"),
  openReleasePage: (url: string) => invoke<void>("open_release_page", { url }),
  openExternalUrl: (url: string) => invoke<void>("open_external_url", { url }),
};

export function errorText(err: unknown): string {
  const graceful = toGracefulError(err);
  if (graceful) return graceful.message;
  if (typeof err === "string" && err.trim()) return err;
  if (err instanceof Error && err.message.trim()) return err.message;
  return "出了点问题，请稍后再试。";
}
