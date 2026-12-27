<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { listen } from "@tauri-apps/api/event";
import SettingsDrawer from "./SettingsDrawer.vue";
import SidebarList from "./SidebarList.vue";
import MessageStream from "./MessageStream.vue";
import MessageComposer from "./MessageComposer.vue";
import AgentAvatar from "./AgentAvatar.vue";
import {
  api,
  errorText,
  type AgentMeta,
  type ApprovalDecision,
  type MemoryRevision,
  type NotificationsConfig,
  type ProviderConfig,
  type ReasoningEffort,
  type UpdateStatus,
} from "../api";
import { phaseText, useChatRuntime } from "../composables/useChatRuntime";
import { armNotifySound } from "../utils/sound";

const props = defineProps<{
  active: AgentMeta;
  presets: AgentMeta[];
  provider: ProviderConfig;
  notifications: NotificationsConfig;
}>();

const emit = defineEmits<{
  "preferences-updated": [
    payload: {
      reasoning_effort: ReasoningEffort;
      notifications: NotificationsConfig;
      provider?: ProviderConfig;
    },
  ];
  "agent-updated": [agent: AgentMeta];
  "key-cleared": [];
  toast: [text: string];
}>();

const runtime = useChatRuntime({
  onToast: (text) => emit("toast", text),
  activeAgentId: () => props.active.id,
});
const {
  conversations,
  activeId,
  visibleMessages,
  runtimes,
  failures,
  activeRuntime,
  activeFailure,
  activeApprovals,
  streaming,
  hasOtherUnread,
  revisionForMessage,
  undoRevision,
} = runtime;

const drawerOpen = ref(false);
const drawerMode = ref<"partner" | "system">("partner");
const drawerInitialTab = ref<"partner" | "capability" | "model" | "general">("partner");
const sidebarCollapsed = ref(false);
const updateStatus = ref<UpdateStatus>({ kind: "idle" });
let unlistenUpdateStatus: (() => void) | null = null;
const hasUpdateBadge = computed(
  () =>
    updateStatus.value.kind === "ready_to_restart" ||
    updateStatus.value.kind === "portable_available",
);
const sidebarRef = ref<InstanceType<typeof SidebarList> | null>(null);
const streamRef = ref<InstanceType<typeof MessageStream> | null>(null);
const composerRef = ref<InstanceType<typeof MessageComposer> | null>(null);

function revisionFor(messageId?: number): MemoryRevision | null {
  return revisionForMessage(activeId.value, messageId);
}

const currentAgent = computed<AgentMeta>(() => {
  const conv = conversations.value.find((item) => item.id === activeId.value);
  if (!conv) return props.active;
  return props.presets.find((item) => item.id === conv.agent_id) ?? props.active;
});

const displaySubtitle = computed(() => phaseText(activeRuntime.value?.phase));

const activeParent = computed<{ id: string; title: string } | null>(() => {
  const conv = conversations.value.find((item) => item.id === activeId.value);
  if (!conv || !conv.parent_conversation_id || !conv.parent_title) return null;
  return { id: conv.parent_conversation_id, title: conv.parent_title };
});

function onFork(messageId: number) {
  void runtime.forkFromMessage(messageId);
}

async function handleSend(text: string, attachmentIds: string[]): Promise<boolean> {
  const ok = await runtime.send(text, attachmentIds);
  if (ok) void streamRef.value?.scrollToBottom(true);
  return ok;
}

function handleStop() {
  runtime.stop();
}

function retryFromBanner() {
  void runtime.retry();
  void streamRef.value?.scrollToBottom(true);
}

async function onAgentUpdated(meta: AgentMeta) {
  emit("agent-updated", meta);
  try {
    await runtime.refreshConversations();
  } catch (err) {
    emit("toast", errorText(err));
  }
}

function openSettings(tab: "partner" | "capability" | "model" | "general" = "partner") {
  drawerMode.value = tab === "model" || tab === "general" ? "system" : "partner";
  drawerInitialTab.value = tab;
  drawerOpen.value = true;
}

function fixKeyFromBanner() {
  runtime.clearFailure(activeId.value);
  openSettings("model");
}

function openProviderFromBanner() {
  runtime.clearFailure(activeId.value);
  openSettings("model");
}

function onUndoRevision(revision: MemoryRevision) {
  void undoRevision(revision);
}

function onResolveApproval(approvalId: string, decision: ApprovalDecision) {
  void runtime.resolveApproval(activeId.value, approvalId, decision);
}

async function toggleSidebar() {
  const next = !sidebarCollapsed.value;
  try {
    await api.setSidebarCollapsed(next);
    sidebarCollapsed.value = next;
  } catch (err) {
    emit("toast", errorText(err));
  }
}

async function onCreateConversation(agentId: string) {
  try {
    await runtime.createConversationAndSelect(agentId);
  } catch (err) {
    emit("toast", errorText(err));
  }
}

async function onSwitchAgent(agentId: string) {
  drawerOpen.value = false;
  try {
    await runtime.refreshConversations();
    const mine = conversations.value
      .filter((conv) => conv.agent_id === agentId)
      .sort((a, b) => b.updated_at - a.updated_at);
    if (mine.length > 0) {
      await runtime.selectConversation(mine[0].id);
      return;
    }
    await runtime.createConversationAndSelect(agentId);
  } catch (err) {
    emit("toast", errorText(err));
  }
}

function onWindowKeydown(event: KeyboardEvent) {
  if (event.key !== "Escape" || event.isComposing || event.defaultPrevented) return;
  if (drawerOpen.value) {
    drawerOpen.value = false;
    return;
  }
  if (sidebarRef.value?.closeOverlay()) return;
  void api.hideToTray().catch(() => {});
}

function onFirstGesture() {
  armNotifySound();
}

onMounted(() => {
  window.addEventListener("keydown", onWindowKeydown);
  window.addEventListener("pointerdown", onFirstGesture, { once: true, capture: true });
  window.addEventListener("keydown", onFirstGesture, { once: true, capture: true });
  void runtime.start();
  void api
    .getUpdateStatus()
    .then((status) => {
      updateStatus.value = status;
    })
    .catch(() => {});
  void listen<UpdateStatus>("uare://update_status", (event) => {
    updateStatus.value = event.payload;
  })
    .then((unlisten) => {
      unlistenUpdateStatus = unlisten;
    })
    .catch(() => {});
});

onUnmounted(() => {
  window.removeEventListener("keydown", onWindowKeydown);
  window.removeEventListener("pointerdown", onFirstGesture, { capture: true });
  window.removeEventListener("keydown", onFirstGesture, { capture: true });
  unlistenUpdateStatus?.();
  unlistenUpdateStatus = null;
  runtime.teardown();
});
</script>

<template>
  <div class="flex h-full bg-canvas">
    <SidebarList
      v-if="!sidebarCollapsed"
      ref="sidebarRef"
      :conversations="conversations"
      :active-id="activeId"
      :presets="presets"
      :agent="currentAgent"
      :runtimes="runtimes"
      :failures="failures"
      :has-update-badge="hasUpdateBadge"
      @select="runtime.selectConversation"
      @create="onCreateConversation"
      @delete="runtime.removeConversation"
      @refresh="runtime.refreshConversations"
      @open-system-settings="openSettings('model')"
      @toast="emit('toast', $event)"
    />

    <div class="flex min-w-0 flex-1 flex-col">
      <header class="flex h-[52px] shrink-0 items-center gap-2.5 border-b border-line bg-canvas px-3">
        <button
          type="button"
          class="relative flex h-8 w-7 shrink-0 items-center justify-center rounded-[var(--radius-sm)] text-[15px] text-muted transition-colors hover:bg-white hover:text-ink"
          :title="sidebarCollapsed ? '展开对话列表' : '收起对话列表'"
          :aria-label="sidebarCollapsed ? '展开对话列表' : '收起对话列表'"
          @click="toggleSidebar"
        >
          {{ sidebarCollapsed ? "☰" : "‹" }}
          <span
            v-if="sidebarCollapsed && hasOtherUnread"
            class="absolute right-0 top-0.5 h-[6px] w-[6px] rounded-full bg-[#EF4444]"
          ></span>
          <span
            v-else-if="sidebarCollapsed && hasUpdateBadge"
            class="absolute right-0 top-0.5 h-[6px] w-[6px] rounded-full bg-[#22C55E]"
            aria-hidden="true"
          ></span>
        </button>
        <AgentAvatar :agent="currentAgent" size="md" />
        <div class="min-w-0 flex-1 leading-tight">
          <p class="truncate text-[14px] font-semibold text-ink">{{ currentAgent.name }}</p>
          <p v-if="displaySubtitle" class="truncate text-[11px] leading-[14px] text-muted">
            {{ displaySubtitle }}
          </p>
        </div>
        <button
          type="button"
          class="relative flex h-8 w-8 shrink-0 items-center justify-center rounded-[var(--radius-sm)] text-[20px] leading-none text-muted transition-colors hover:bg-white hover:text-ink"
          aria-label="伙伴设置"
          title="伙伴设置"
          @click="openSettings('partner')"
        >
          ⋯
        </button>
      </header>

      <button
        v-if="activeParent"
        type="button"
        class="fork-origin shrink-0 border-b border-line bg-canvas px-4 py-1 text-left text-[11px] leading-[18px] text-muted"
        :title="`切回原对话：${activeParent.title}`"
        @click="runtime.selectConversation(activeParent.id)"
      >
        分支自：{{ activeParent.title }}
      </button>

      <MessageStream
        ref="streamRef"
        :messages="visibleMessages"
        :agent="currentAgent"
        :phase="activeRuntime?.phase ?? null"
        :conversation-id="activeId"
        :approvals="activeApprovals"
        :revision-for="revisionFor"
        @undo="onUndoRevision"
        @fork="onFork"
        @resolve-approval="onResolveApproval"
        @toast="emit('toast', $event)"
      />

      <div v-if="activeFailure" class="shrink-0 px-3 pb-2">
        <div
          class="flex items-start gap-2 rounded-[var(--radius-lg)] bg-[#FEF2F2] px-3 py-2 text-[12px] leading-relaxed text-[#B91C1C]"
        >
          <span class="min-w-0 flex-1">{{ activeFailure.message }}</span>
          <button
            v-if="activeFailure.action === 'check_key'"
            type="button"
            class="shrink-0 rounded-[var(--radius-sm)] bg-white px-2 py-1 text-[11px] font-medium text-[#B91C1C] ring-1 ring-[#FECACA]"
            @click="fixKeyFromBanner"
          >
            去检查密钥
          </button>
          <template v-else-if="activeFailure.action === 'open_provider_settings'">
            <button
              type="button"
              class="shrink-0 rounded-[var(--radius-sm)] bg-[#B91C1C] px-2 py-1 text-[11px] font-medium text-white"
              @click="openProviderFromBanner"
            >
              去换个模型
            </button>
            <button
              type="button"
              class="shrink-0 rounded-[var(--radius-sm)] bg-white px-2 py-1 text-[11px] font-medium text-[#B91C1C] ring-1 ring-[#FECACA]"
              @click="retryFromBanner"
            >
              重试
            </button>
          </template>
          <button
            v-else
            type="button"
            class="shrink-0 rounded-[var(--radius-sm)] bg-white px-2 py-1 text-[11px] font-medium text-[#B91C1C] ring-1 ring-[#FECACA]"
            @click="retryFromBanner"
          >
            重试
          </button>
        </div>
      </div>

      <MessageComposer
        ref="composerRef"
        :streaming="streaming"
        :on-send="handleSend"
        :on-stop="handleStop"
        @toast="emit('toast', $event)"
      />
    </div>

    <SettingsDrawer
      :open="drawerOpen"
      :initial-tab="drawerInitialTab"
      :mode="drawerMode"
      :active-id="currentAgent.id"
      :active-name="currentAgent.name"
      :presets="presets"
      :provider="provider"
      :notifications="notifications"
      :update-status="updateStatus"
      @close="drawerOpen = false"
      @switch-agent="onSwitchAgent"
      @preferences-updated="emit('preferences-updated', $event)"
      @agent-updated="onAgentUpdated"
      @key-cleared="emit('key-cleared')"
      @toast="emit('toast', $event)"
    />
  </div>
</template>