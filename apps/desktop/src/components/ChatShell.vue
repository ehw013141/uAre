<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref } from "vue";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import SettingsDrawer from "./SettingsDrawer.vue";
import SidebarList from "./SidebarList.vue";
import MessageStream from "./MessageStream.vue";
import {
  api,
  errorText,
  type AgentMeta,
  type MemoryRevision,
  type NotificationsConfig,
  type ProviderConfig,
  type ReasoningEffort,
  type StagedAttachment,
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
  revisionForMessage,
  undoRevision,
} = runtime;

const drawerOpen = ref(false);
const sidebarCollapsed = ref(false);
const draft = ref("");
const staged = ref<StagedAttachment[]>([]);
const dragActive = ref(false);
const staging = ref(false);
const textareaRef = ref<HTMLTextAreaElement | null>(null);
const sidebarRef = ref<InstanceType<typeof SidebarList> | null>(null);
const streamRef = ref<InstanceType<typeof MessageStream> | null>(null);
let unlistenDrop: (() => void) | null = null;

function revisionFor(messageId?: number): MemoryRevision | null {
  return revisionForMessage(activeId.value, messageId);
}

function addStaged(item: StagedAttachment) {
  if (staged.value.length >= 4) {
    emit("toast", "一条消息最多带 4 个附件。");
    return;
  }
  if (staged.value.some((entry) => entry.id === item.id)) return;
  staged.value.push(item);
}

function removeStaged(id: string) {
  staged.value = staged.value.filter((item) => item.id !== id);
}

function readAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ""));
    reader.onerror = () => reject(new Error("read failed"));
    reader.readAsDataURL(file);
  });
}

async function onPaste(event: ClipboardEvent) {
  const items = Array.from(event.clipboardData?.items ?? []);
  for (const item of items) {
    if (!item.type.startsWith("image/")) continue;
    const file = item.getAsFile();
    if (!file) continue;
    event.preventDefault();
    if (staged.value.length >= 4) {
      emit("toast", "一条消息最多带 4 个附件。");
      return;
    }
    staging.value = true;
    try {
      const dataUrl = await readAsDataUrl(file);
      addStaged(await api.stagePastedImage(dataUrl));
    } catch (err) {
      emit("toast", errorText(err));
    } finally {
      staging.value = false;
    }
    return;
  }
}

async function stagePaths(paths: string[]) {
  if (!paths.length) return;
  staging.value = true;
  try {
    for (const path of paths) {
      if (staged.value.length >= 4) {
        emit("toast", "一条消息最多带 4 个附件。");
        break;
      }
      try {
        addStaged(await api.stageAttachmentFile(path));
      } catch (err) {
        emit("toast", errorText(err));
      }
    }
  } finally {
    staging.value = false;
  }
}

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

async function send() {
  const text = draft.value.trim();
  const ids = staged.value.map((item) => item.id);
  if ((!text && ids.length === 0) || staging.value) return;
  const ok = await runtime.send(text, ids);
  if (!ok) return;
  draft.value = "";
  staged.value = [];
  resetInputHeight();
}

function retryFromBanner() {
  void runtime.retry();
}

function fixKeyFromBanner() {
  runtime.clearFailure(activeId.value);
  drawerOpen.value = true;
}

function openProviderFromBanner() {
  runtime.clearFailure(activeId.value);
  drawerOpen.value = true;
}

function onUndoRevision(revision: MemoryRevision) {
  void undoRevision(revision);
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
  getCurrentWebview()
    .onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === "enter" || payload.type === "over") {
        dragActive.value = true;
      } else if (payload.type === "leave") {
        dragActive.value = false;
      } else if (payload.type === "drop") {
        dragActive.value = false;
        void stagePaths(payload.paths);
      }
    })
    .then((stop) => {
      unlistenDrop = stop;
    })
    .catch(() => {});
  void runtime.start();
});

onUnmounted(() => {
  window.removeEventListener("keydown", onWindowKeydown);
  window.removeEventListener("pointerdown", onFirstGesture, { capture: true });
  window.removeEventListener("keydown", onFirstGesture, { capture: true });
  unlistenDrop?.();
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
        :revision-for="revisionFor"
        @undo="onUndoRevision"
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
          <template v-else-if="activeFailure.action === 'open_provider_settings'">
            <button
              type="button"
              class="shrink-0 rounded-[8px] bg-[#B91C1C] px-2 py-1 text-[11px] font-medium text-white"
              @click="openProviderFromBanner"
            >
              去换个模型
            </button>
            <button
              type="button"
              class="shrink-0 rounded-[8px] bg-white px-2 py-1 text-[11px] font-medium text-[#B91C1C] ring-1 ring-[#FECACA]"
              @click="retryFromBanner"
            >
              重试
            </button>
          </template>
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

      <footer
        class="relative shrink-0 border-t border-line bg-white px-3 py-3"
        @paste="onPaste"
      >
        <div
          v-if="dragActive"
          class="pointer-events-none absolute inset-0 z-10 flex items-center justify-center rounded-t-[10px] border-2 border-dashed border-accent bg-white/90 text-[13px] font-medium text-accent"
        >
          松手放进图片、文本或 PDF
        </div>
        <div v-if="staged.length > 0" class="mb-2 flex flex-wrap items-center gap-1.5">
          <div
            v-for="item in staged"
            :key="item.id"
            class="relative flex items-center gap-1.5 rounded-[10px] border border-line bg-canvas py-1 pr-1 pl-1.5"
          >
            <img
              v-if="item.kind === 'image' && item.preview_data_url"
              :src="item.preview_data_url"
              :alt="item.original_name"
              class="h-9 w-9 rounded-[6px] object-cover"
            />
            <span v-else class="rounded-[6px] bg-white px-1.5 py-1 text-[10px] font-medium text-muted">
              {{ item.kind === "pdf" ? "PDF" : "文本" }}
            </span>
            <span class="max-w-[120px] truncate text-[11px] text-ink">{{ item.original_name }}</span>
            <button
              type="button"
              class="flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-[12px] leading-none text-muted hover:bg-white hover:text-ink"
              :aria-label="`移除 ${item.original_name}`"
              @click="removeStaged(item.id)"
            >
              ×
            </button>
          </div>
          <span v-if="staging" class="text-[11px] text-muted">正在处理…</span>
        </div>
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
            :disabled="(!draft.trim() && staged.length === 0) || staging"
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
      :active-name="currentAgent.name"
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
