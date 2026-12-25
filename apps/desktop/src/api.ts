import { invoke } from "@tauri-apps/api/core";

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
}

export interface AgentMeta {
  id: string;
  name: string;
  description: string;
  greeting: string;
  tags: string[];
}

export interface AgentAndPresets {
  active: AgentMeta;
  presets: AgentMeta[];
}

export interface ProviderInput {
  preset: string;
  base_url: string;
  model: string;
  api_key: string;
  reasoning_effort: ReasoningEffort;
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
}

export interface Message {
  id: number;
  conversation_id: string;
  role: string;
  content: string;
  created_at: number;
}

export type GenerationPhase = "thinking" | "deep_thinking" | "typing";

export type StreamEventKind =
  | "started"
  | "phase_changed"
  | "delta"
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
}

export interface GracefulError {
  message: string;
  action: "retry" | "check_key";
}

export function toGracefulError(err: unknown): GracefulError | null {
  if (err && typeof err === "object" && "message" in err && "action" in err) {
    const candidate = err as Partial<GracefulError>;
    if (
      typeof candidate.message === "string" &&
      (candidate.action === "retry" || candidate.action === "check_key")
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
  updatePreferences: (reasoningEffort: ReasoningEffort, notifications: NotificationsConfig) =>
    invoke<{ provider: ProviderConfig; notifications: NotificationsConfig }>(
      "update_preferences",
      { reasoningEffort, notifications },
    ),
  agentAndPresets: () => invoke<AgentAndPresets>("get_active_agent_and_presets"),
  switchAgent: (agentId: string) => invoke<AgentMeta>("switch_agent", { agentId }),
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
  deleteConversation: (conversationId: string) =>
    invoke<boolean>("delete_conversation", { conversationId }),
  searchConversations: (query: string) =>
    invoke<string[]>("search_conversations", { query }),
  sendMessage: (conversationId: string, text: string) =>
    invoke<SendAck>("send_message", { conversationId, text }),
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
};

export function errorText(err: unknown): string {
  const graceful = toGracefulError(err);
  if (graceful) return graceful.message;
  if (typeof err === "string" && err.trim()) return err;
  if (err instanceof Error && err.message.trim()) return err.message;
  return "出了点问题，请稍后再试。";
}
