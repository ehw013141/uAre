<script setup lang="ts">
import { onMounted, ref } from "vue";
import OnboardingCard from "./components/OnboardingCard.vue";
import ChatShell from "./components/ChatShell.vue";
import {
  api,
  errorText,
  type AgentMeta,
  type BootstrapState,
  type NotificationsConfig,
  type ProviderConfig,
  type ReasoningEffort,
} from "./api";

const boot = ref<BootstrapState | null>(null);
const active = ref<AgentMeta | null>(null);
const presets = ref<AgentMeta[]>([]);
const loading = ref(true);
const loadError = ref("");
const toast = ref("");
let toastTimer: number | undefined;

function showToast(text: string) {
  toast.value = text;
  window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => {
    toast.value = "";
  }, 2400);
}

async function loadAgent() {
  const data = await api.agentAndPresets();
  active.value = data.active;
  presets.value = data.presets;
}

async function init() {
  loading.value = true;
  loadError.value = "";
  try {
    const state = await api.bootstrapState();
    boot.value = state;
    if (state.has_api_key) {
      await loadAgent();
    }
  } catch (err) {
    loadError.value = errorText(err);
  } finally {
    loading.value = false;
  }
}

async function onConnected(state: BootstrapState) {
  boot.value = state;
  try {
    await loadAgent();
  } catch (err) {
    showToast(errorText(err));
  }
}

async function onSetupCompleted() {
  try {
    const state = await api.bootstrapState();
    boot.value = state;
    await loadAgent();
  } catch (err) {
    showToast(errorText(err));
  }
}

function onAgentUpdated(meta: AgentMeta) {
  if (active.value && active.value.id === meta.id) active.value = meta;
  presets.value = presets.value.map((item) => (item.id === meta.id ? meta : item));
}

function onKeyCleared() {
  if (!boot.value) return;
  boot.value = { ...boot.value, has_api_key: false };
  showToast("本地密钥已清除");
}

function onPreferences(payload: {
  reasoning_effort: ReasoningEffort;
  notifications: NotificationsConfig;
  provider?: ProviderConfig;
}) {
  if (!boot.value) return;
  boot.value = {
    ...boot.value,
    provider: payload.provider
      ? { ...payload.provider }
      : { ...boot.value.provider, reasoning_effort: payload.reasoning_effort },
    notifications: { ...payload.notifications },
  };
}

onMounted(init);
</script>

<template>
  <div class="h-full font-sans">
    <div v-if="loading" class="flex h-full items-center justify-center">
      <span class="text-[13px] text-muted">正在准备…</span>
    </div>

    <div
      v-else-if="loadError"
      class="flex h-full flex-col items-center justify-center gap-3 px-6 text-center"
    >
      <p class="text-[13px] leading-relaxed text-muted">{{ loadError }}</p>
      <button
        type="button"
        class="rounded-[var(--radius-md)] bg-accent px-4 py-2 text-[13px] text-white"
        @click="init"
      >
        重试
      </button>
    </div>

    <OnboardingCard
      v-else-if="boot && (!boot.has_api_key || !boot.setup_completed)"
      :has-api-key="boot.has_api_key"
      :provider="boot.provider"
      @connected="onConnected"
      @completed="onSetupCompleted"
    />

    <ChatShell
      v-else-if="boot && active"
      :active="active"
      :presets="presets"
      :provider="boot.provider"
      :notifications="boot.notifications"
      @preferences-updated="onPreferences"
      @agent-updated="onAgentUpdated"
      @key-cleared="onKeyCleared"
      @toast="showToast"
    />

    <div
      v-if="toast"
      class="pointer-events-none fixed inset-x-0 bottom-20 z-50 flex justify-center px-6"
    >
      <span
        class="rounded-[var(--radius-xs)] bg-accent/92 px-3.5 py-2 text-[12px] text-white shadow-[0_4px_12px_rgba(16,24,40,0.18)]"
      >
        {{ toast }}
      </span>
    </div>
  </div>
</template>
