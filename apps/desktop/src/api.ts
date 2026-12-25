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
};

export function errorText(err: unknown): string {
  if (typeof err === "string" && err.trim()) return err;
  if (err instanceof Error && err.message.trim()) return err.message;
  return "出了点问题，请稍后再试。";
}
