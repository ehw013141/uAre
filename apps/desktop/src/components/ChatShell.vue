<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref } from "vue";
import SettingsDrawer from "./SettingsDrawer.vue";
import SidebarList from "./SidebarList.vue";
import MessageStream from "./MessageStream.vue";
import {
  api,
  errorText,
  type AgentMeta,
  type NotificationsConfig,
  type ProviderConfig,
  type ReasoningEffort,
} from "../api";
import { avatarColor, phaseText, useChatRuntime } from "../composables/useChatRuntime";
import { armNotifySound } from "../utils/sound";

const props = defineProps<{
  active: AgentMeta;
  presets: AgentMeta[];
  provider: ProviderConfig;
  notifications: NotificationsConfig;
}>();

const emit = defineEmits<{
  "preferences-updated": [payload: { reasoning_effort: ReasoningEffort; notifications: NotificationsConfig }];
  toast: [text: string];
}>();

const runtime = useChatRuntime({ onToast: (text) => emit("toast", text) });
const {
  conversations,
  activeId,
  visibleMessages,
  runtimes,
  failures,
  activeRuntime,
  activeFailure,
  streaming,
  hasOtherUnread,
} = runtime;

const drawerOpen = ref(false);
const sidebarCollapsed = ref(false);
const draft = ref("");
const textareaRef = ref<HTMLTextAreaElement | null>(null);
const sidebarRef = ref<InstanceType<typeof SidebarList> | null>(null);
const streamRef = ref<InstanceType<typeof MessageStream> | null>(null);

const currentAgent = computed<AgentMeta>(() => {
  const conv = conversations.value.find((item) => item.id === activeId.value);
  if (!conv) return props.active;
  return props.presets.find((item) => item.id === conv.agent_id) ?? props.active;
});

const displaySubtitle = computed(() => phaseText(activeRuntime.value?.phase));

function autoGrow() {
  const el = textareaRef.value;
  if (!el) return;
  el.style.height = "auto";
  el.style.height = `${Math.min(el.scrollHeight, 112)}px`;
}

function resetInputHeight() {
  void nextTick(() => {
    if (textareaRef.value) textareaRef.value.style.height = "40px";
  });
}

function send() {
  const text = draft.value.trim();
  if (!text) return;
  draft.value = "";
  resetInputHeight();
  void runtime.send(text);
}

function retryFromBanner() {
  void runtime.retry();
}

function fixKeyFromBanner() {
  runtime.clearFailure(activeId.value);
  drawerOpen.value = true;
}

function onKeydown(event: KeyboardEvent) {
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
    event.preventDefault();
    send();
  }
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
});

onUnmounted(() => {
  window.removeEventListener("keydown", onWindowKeydown);
  window.removeEventListener("pointerdown", onFirstGesture, { capture: true });
  window.removeEventListener("keydown", onFirstGesture, { capture: true });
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
      @select="runtime.selectConversation"
      @create="onCreateConversation"
      @delete="runtime.removeConversation"
      @refresh="runtime.refreshConversations"
      @toast="emit('toast', $event)"
    />

    <div class="flex min-w-0 flex-1 flex-col">
      <header class="flex h-[52px] shrink-0 items-center gap-2.5 border-b border-line bg-canvas px-3">
        <button
          type="button"
          class="relative flex h-8 w-7 shrink-0 items-center justify-center rounded-[8px] text-[15px] text-muted transition-colors hover:bg-white hover:text-ink"
          :title="sidebarCollapsed ? '展开对话列表' : '收起对话列表'"
          :aria-label="sidebarCollapsed ? '展开对话列表' : '收起对话列表'"
          @click="toggleSidebar"
        >
          {{ sidebarCollapsed ? "☰" : "‹" }}
          <span
            v-if="sidebarCollapsed && hasOtherUnread"
            class="absolute right-0 top-0.5 h-[6px] w-[6px] rounded-full bg-[#EF4444]"
          ></span>
        </button>
        <span
          class="flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-[13px] font-semibold text-white"
          :style="{ backgroundColor: avatarColor(currentAgent.id) }"
        >
          {{ currentAgent.name.slice(0, 1) }}
        </span>
        <div class="min-w-0 flex-1 leading-tight">
          <p class="truncate text-[14px] font-semibold text-ink">{{ currentAgent.name }}</p>
          <p v-if="displaySubtitle" class="truncate text-[11px] leading-[14px] text-muted">
            {{ displaySubtitle }}
          </p>
        </div>
        <button
          type="button"
          class="flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-[20px] leading-none text-muted transition-colors hover:bg-white hover:text-ink"
          aria-label="更多设置"
          @click="drawerOpen = true"
        >
          ⋯
        </button>
      </header>

      <MessageStream
        ref="streamRef"
        :messages="visibleMessages"
        :agent="currentAgent"
        :phase="activeRuntime?.phase ?? null"
        :conversation-id="activeId"
        @toast="emit('toast', $event)"
      />

      <div v-if="activeFailure" class="shrink-0 px-3 pb-2">
        <div
          class="flex items-start gap-2 rounded-[12px] bg-[#FEF2F2] px-3 py-2 text-[12px] leading-relaxed text-[#B91C1C]"
        >
          <span class="min-w-0 flex-1">{{ activeFailure.message }}</span>
          <button
            v-if="activeFailure.action === 'check_key'"
            type="button"
            class="shrink-0 rounded-[8px] bg-white px-2 py-1 text-[11px] font-medium text-[#B91C1C] ring-1 ring-[#FECACA]"
            @click="fixKeyFromBanner"
          >
            去检查密钥
          </button>
          <button
            v-else
            type="button"
            class="shrink-0 rounded-[8px] bg-white px-2 py-1 text-[11px] font-medium text-[#B91C1C] ring-1 ring-[#FECACA]"
            @click="retryFromBanner"
          >
            重试
          </button>
        </div>
      </div>

      <footer class="shrink-0 border-t border-line bg-white px-3 py-3">
        <div class="flex items-end gap-2">
          <textarea
            ref="textareaRef"
            v-model="draft"
            rows="1"
            placeholder="说点什么…"
            class="max-h-28 min-h-[40px] flex-1 resize-none overflow-y-auto rounded-[14px] border border-line bg-canvas px-3 py-2.5 text-[14px] leading-relaxed text-ink outline-none placeholder:text-muted/60 focus:border-accent"
            @input="autoGrow"
            @keydown="onKeydown"
          ></textarea>
          <button
            v-if="streaming"
            type="button"
            class="flex h-10 w-10 shrink-0 items-center justify-center rounded-full border border-line bg-white text-ink transition-colors hover:bg-canvas"
            aria-label="停止生成"
            title="停止生成"
            @click="runtime.stop"
          >
            <span class="h-3 w-3 rounded-[2px] bg-current"></span>
          </button>
          <button
            v-else
            type="button"
            class="flex h-10 w-10 shrink-0 items-center justify-center rounded-full bg-accent text-white transition-opacity hover:opacity-90 disabled:opacity-40"
            aria-label="发送"
            :disabled="!draft.trim()"
            @click="send"
          >
            <svg
              viewBox="0 0 24 24"
              class="h-4.5 w-4.5"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              stroke-linecap="round"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <path d="M12 19V5" />
              <path d="M5 12l7-7 7 7" />
            </svg>
          </button>
        </div>
      </footer>
    </div>

    <SettingsDrawer
      :open="drawerOpen"
      :active-id="currentAgent.id"
      :presets="presets"
      :provider="provider"
      :notifications="notifications"
      @close="drawerOpen = false"
      @switch-agent="onSwitchAgent"
      @preferences-updated="emit('preferences-updated', $event)"
      @toast="emit('toast', $event)"
    />
  </div>
</template>
