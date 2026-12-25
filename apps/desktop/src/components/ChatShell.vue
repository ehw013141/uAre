<script setup lang="ts">
import {
  computed,
  nextTick,
  onMounted,
  reactive,
  ref,
  watch,
  type ComponentPublicInstance,
} from "vue";
import { Channel } from "@tauri-apps/api/core";
import SettingsDrawer from "./SettingsDrawer.vue";
import {
  api,
  errorText,
  toGracefulError,
  type AgentMeta,
  type Conversation,
  type GracefulError,
  type Message,
  type NotificationsConfig,
  type ProviderConfig,
  type ReasoningEffort,
  type SendResult,
  type StreamEvent,
} from "../api";
import { renderMarkdown } from "../markdown";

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

interface Bubble {
  key: string;
  role: "user" | "assistant";
  content: string;
  streaming?: boolean;
}

const drawerOpen = ref(false);
const sidebarCollapsed = ref(false);
const conversations = ref<Conversation[]>([]);
const activeId = ref("");
const messages = ref<Bubble[]>([]);
const draft = ref("");
const searchQuery = ref("");
const searchIds = ref<string[] | null>(null);
const editingId = ref<string | null>(null);
const editingTitle = ref("");
const pendingDeleteId = ref<string | null>(null);
const streaming = ref(false);
const streamStatus = ref<"idle" | "thinking" | "typing">("idle");
const thinkingSlow = ref(false);
const errorBanner = ref<GracefulError | null>(null);
const scrollRef = ref<HTMLElement | null>(null);
const stickToBottom = ref(true);
const textareaRef = ref<HTMLTextAreaElement | null>(null);
const editInputRef = ref<HTMLInputElement | null>(null);
const newMenuOpen = ref(false);
const menu = reactive<{ open: boolean; x: number; y: number; conv: Conversation | null }>({
  open: false,
  x: 0,
  y: 0,
  conv: null,
});
let seq = 0;
let searchTimer: number | undefined;
let thinkingTimer: number | undefined;

const visibleConversations = computed(() =>
  conversations.value.filter(
    (conv) => searchIds.value === null || searchIds.value.includes(conv.id),
  ),
);

const currentAgent = computed<AgentMeta>(() => {
  const conv = conversations.value.find((item) => item.id === activeId.value);
  if (!conv) return props.active;
  return props.presets.find((item) => item.id === conv.agent_id) ?? props.active;
});

const partnerOptions = computed(() => {
  const others = props.presets.filter((item) => item.id !== currentAgent.value.id);
  return [currentAgent.value, ...others];
});

const displaySubtitle = computed(() => {
  if (!streaming.value) return "";
  if (streamStatus.value === "typing") return "对方正在输入…";
  if (streamStatus.value === "thinking") {
    return thinkingSlow.value ? "正在仔细琢磨…" : "正在思考…";
  }
  return "正在思考…";
});

function avatarColor(agentId: string): string {
  if (agentId === "default") return "#12B76A";
  if (agentId === "xiaoman") return "#5B5BD6";
  return "#6B7280";
}

function agentName(agentId: string): string {
  if (agentId === props.active.id) return props.active.name;
  return props.presets.find((item) => item.id === agentId)?.name ?? agentId;
}

function pad2(value: number): string {
  return String(value).padStart(2, "0");
}

function formatTime(ms: number): string {
  const date = new Date(ms);
  const now = new Date();
  const dayStart = (value: Date) =>
    new Date(value.getFullYear(), value.getMonth(), value.getDate()).getTime();
  const dayDiff = Math.round((dayStart(now) - dayStart(date)) / 86400000);
  if (dayDiff === 0) return `${pad2(date.getHours())}:${pad2(date.getMinutes())}`;
  if (dayDiff === 1) return "昨天";
  if (date.getFullYear() === now.getFullYear()) {
    return `${date.getMonth() + 1}月${date.getDate()}日`;
  }
  return `${date.getFullYear()}/${date.getMonth() + 1}/${date.getDate()}`;
}

function toBubble(message: Message): Bubble {
  return {
    key: String(message.id),
    role: message.role === "user" ? "user" : "assistant",
    content: message.content,
  };
}

function onMainScroll() {
  const el = scrollRef.value;
  if (!el) return;
  stickToBottom.value = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
}

async function scrollToBottom(force = false) {
  if (force) stickToBottom.value = true;
  await nextTick();
  if (stickToBottom.value && scrollRef.value) {
    scrollRef.value.scrollTop = scrollRef.value.scrollHeight;
  }
}

async function refreshConversations() {
  conversations.value = await api.listConversations();
}

function replaceConversation(next: Conversation) {
  const idx = conversations.value.findIndex((item) => item.id === next.id);
  if (idx >= 0) {
    conversations.value.splice(idx, 1, next);
  }
}

async function reloadMessages() {
  if (!activeId.value) return;
  const list = await api.messages(activeId.value);
  messages.value = list.map(toBubble);
  await scrollToBottom(true);
}

async function selectConversation(id: string) {
  if (streaming.value) {
    emit("toast", "先等这条回复结束或点停止，再切换对话");
    return;
  }
  activeId.value = id;
  errorBanner.value = null;
  menu.open = false;
  pendingDeleteId.value = null;
  const conv = conversations.value.find((item) => item.id === id);
  if (conv) {
    void api.switchAgent(conv.agent_id).catch(() => {});
  }
  try {
    await reloadMessages();
  } catch (err) {
    emit("toast", errorText(err));
  }
}

async function createConversationAndSelect(agentId?: string) {
  const created = await api.createConversation(agentId);
  await refreshConversations();
  await selectConversation(created.id);
  return created;
}

async function initConversations() {
  try {
    await refreshConversations();
    if (conversations.value.length === 0) {
      await createConversationAndSelect("default");
      return;
    }
    await selectConversation(conversations.value[0].id);
  } catch (err) {
    emit("toast", errorText(err));
  }
}

onMounted(() => {
  void initConversations();
});

watch(searchQuery, (value) => {
  window.clearTimeout(searchTimer);
  const query = value.trim();
  if (!query) {
    searchIds.value = null;
    return;
  }
  searchTimer = window.setTimeout(async () => {
    try {
      searchIds.value = await api.searchConversations(query);
    } catch {
      searchIds.value = null;
    }
  }, 120);
});

watch(
  () => editingId.value,
  (id) => {
    if (!id) return;
    void nextTick(() => {
      editInputRef.value?.focus();
      editInputRef.value?.select();
    });
  },
);

function openNewMenu() {
  if (streaming.value) {
    emit("toast", "先等这条回复结束或点停止，再新建对话");
    return;
  }
  newMenuOpen.value = !newMenuOpen.value;
}

async function chooseNewChat(agent: AgentMeta) {
  newMenuOpen.value = false;
  if (streaming.value) {
    emit("toast", "先等这条回复结束或点停止，再新建对话");
    return;
  }
  searchQuery.value = "";
  searchIds.value = null;
  try {
    await createConversationAndSelect(agent.id);
  } catch (err) {
    emit("toast", errorText(err));
  }
}

function openMenu(event: MouseEvent, conv: Conversation) {
  event.preventDefault();
  newMenuOpen.value = false;
  pendingDeleteId.value = null;
  menu.conv = conv;
  menu.x = Math.min(event.clientX, window.innerWidth - 148);
  menu.y = Math.min(event.clientY, window.innerHeight - 132);
  menu.open = true;
}

function closeMenu() {
  menu.open = false;
}

function startRename(conv: Conversation) {
  pendingDeleteId.value = null;
  editingId.value = conv.id;
  editingTitle.value = conv.title;
}

function cancelRename() {
  editingId.value = null;
}

async function commitRename() {
  const id = editingId.value;
  if (!id) return;
  const title = editingTitle.value.trim();
  editingId.value = null;
  if (!title) return;
  try {
    const updated = await api.renameConversation(id, title);
    replaceConversation(updated);
  } catch (err) {
    emit("toast", errorText(err));
  }
}

async function togglePin(conv: Conversation) {
  try {
    await api.setConversationPinned(conv.id, !conv.pinned);
    await refreshConversations();
  } catch (err) {
    emit("toast", errorText(err));
  }
}

async function menuTogglePin() {
  const conv = menu.conv;
  closeMenu();
  if (conv) await togglePin(conv);
}

function menuRename() {
  const conv = menu.conv;
  closeMenu();
  if (conv) startRename(conv);
}

function menuDelete() {
  const conv = menu.conv;
  closeMenu();
  if (conv) pendingDeleteId.value = conv.id;
}

async function confirmDelete(id: string) {
  pendingDeleteId.value = null;
  try {
    await api.deleteConversation(id);
    await refreshConversations();
    if (activeId.value !== id) return;
    activeId.value = "";
    if (conversations.value.length > 0) {
      await selectConversation(conversations.value[0].id);
    } else {
      searchQuery.value = "";
      searchIds.value = null;
      await createConversationAndSelect("default");
    }
  } catch (err) {
    emit("toast", errorText(err));
  }
}

function clearThinkingTimer() {
  window.clearTimeout(thinkingTimer);
  thinkingSlow.value = false;
}

function scheduleThinkingTimer() {
  window.clearTimeout(thinkingTimer);
  thinkingSlow.value = false;
  thinkingTimer = window.setTimeout(() => {
    if (streamStatus.value === "thinking") thinkingSlow.value = true;
  }, 10000);
}

function autoGrow() {
  const el = textareaRef.value;
  if (!el) return;
  el.style.height = "auto";
  el.style.height = `${Math.min(el.scrollHeight, 112)}px`;
}

function setEditInput(el: Element | ComponentPublicInstance | null) {
  editInputRef.value = el instanceof HTMLInputElement ? el : null;
}

function resetInputHeight() {
  void nextTick(() => {
    if (textareaRef.value) textareaRef.value.style.height = "40px";
  });
}

function applyStreamEvent(assistant: Bubble, event: StreamEvent) {
  if (event.kind === "thinking") {
    if (streamStatus.value !== "thinking") {
      streamStatus.value = "thinking";
      scheduleThinkingTimer();
    }
  } else if (event.kind === "typing") {
    if (streamStatus.value !== "typing") {
      clearThinkingTimer();
      streamStatus.value = "typing";
    }
  } else if (event.kind === "delta") {
    if (streamStatus.value !== "typing") {
      clearThinkingTimer();
      streamStatus.value = "typing";
    }
    assistant.content += event.text;
    void scrollToBottom();
  }
}

function applySendResult(assistant: Bubble, result: SendResult) {
  assistant.streaming = false;
  if (result.assistant_message) {
    assistant.content = result.assistant_message.content;
    assistant.key = String(result.assistant_message.id);
  } else if (!assistant.content) {
    messages.value = messages.value.filter((item) => item.key !== assistant.key);
  }
  if (result.conversation) replaceConversation(result.conversation);
}

async function runStream(text: string | null) {
  if (streaming.value || !activeId.value) return;
  errorBanner.value = null;
  if (text !== null) {
    seq += 1;
    messages.value.push({ key: `temp-u-${seq}`, role: "user", content: text });
  }
  const assistant = reactive<Bubble>({
    key: `temp-a-${++seq}`,
    role: "assistant",
    content: "",
    streaming: true,
  });
  messages.value.push(assistant);
  await scrollToBottom(true);

  streaming.value = true;
  streamStatus.value = "idle";
  thinkingSlow.value = false;
  const conversationId = activeId.value;
  const channel = new Channel<StreamEvent>();
  channel.onmessage = (event) => applyStreamEvent(assistant, event);

  try {
    const result =
      text !== null
        ? await api.sendMessage(conversationId, text, channel)
        : await api.retryReply(conversationId, channel);
    applySendResult(assistant, result);
    await refreshConversations();
    if (result.cancelled) emit("toast", "已停止生成");
  } catch (err) {
    assistant.streaming = false;
    const graceful = toGracefulError(err);
    errorBanner.value = graceful ?? { message: errorText(err), action: "retry" };
    try {
      await refreshConversations();
      if (activeId.value === conversationId) await reloadMessages();
    } catch {
      errorBanner.value = graceful ?? { message: errorText(err), action: "retry" };
    }
  } finally {
    clearThinkingTimer();
    streaming.value = false;
    streamStatus.value = "idle";
    await scrollToBottom();
  }
}

function send() {
  if (streaming.value) return;
  const text = draft.value.trim();
  if (!text) return;
  draft.value = "";
  resetInputHeight();
  void runStream(text);
}

async function stop() {
  try {
    await api.stopGeneration();
  } catch (err) {
    emit("toast", errorText(err));
  }
}

function onKeydown(event: KeyboardEvent) {
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
    event.preventDefault();
    send();
  }
}

function retryFromBanner() {
  void runStream(null);
}

function fixKeyFromBanner() {
  errorBanner.value = null;
  drawerOpen.value = true;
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

async function onSwitchAgent(agentId: string) {
  if (streaming.value) {
    emit("toast", "先等这条回复结束或点停止，再切换伙伴");
    return;
  }
  drawerOpen.value = false;
  try {
    await refreshConversations();
    const mine = conversations.value
      .filter((conv) => conv.agent_id === agentId)
      .sort((a, b) => b.updated_at - a.updated_at);
    if (mine.length > 0) {
      await selectConversation(mine[0].id);
      return;
    }
    searchQuery.value = "";
    searchIds.value = null;
    await createConversationAndSelect(agentId);
  } catch (err) {
    emit("toast", errorText(err));
  }
}

async function onContentClick(event: MouseEvent) {
  const target = event.target as HTMLElement | null;
  const button = target?.closest(".code-copy") as HTMLButtonElement | null;
  if (!button) return;
  const code = button.parentElement?.querySelector("code")?.textContent ?? "";
  try {
    await navigator.clipboard.writeText(code);
    button.textContent = "已复制";
    window.setTimeout(() => {
      button.textContent = "复制";
    }, 1500);
  } catch {
    emit("toast", "复制没成功，请手动选中复制");
  }
}
</script>

<template>
  <div class="flex h-full bg-canvas">
    <aside
      v-if="!sidebarCollapsed"
      class="flex w-[210px] shrink-0 flex-col border-r border-line bg-white"
    >
      <div class="flex h-[52px] shrink-0 items-center gap-1.5 border-b border-line px-2.5">
        <input
          v-model="searchQuery"
          type="text"
          autocomplete="off"
          spellcheck="false"
          placeholder="搜索对话…"
          class="min-w-0 flex-1 rounded-[9px] border border-line bg-canvas px-2.5 py-1.5 text-[12px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
        />
        <div class="relative shrink-0">
          <button
            type="button"
            class="flex h-7 w-7 items-center justify-center rounded-full bg-accent text-[15px] leading-none text-white transition-opacity hover:opacity-90"
            title="新建对话"
            aria-label="新建对话"
            @click.stop="openNewMenu"
          >
            ＋
          </button>
          <template v-if="newMenuOpen">
            <div class="fixed inset-0 z-30" @click="newMenuOpen = false"></div>
            <div
              class="absolute right-0 top-9 z-40 w-[128px] rounded-[10px] border border-line bg-white p-1 shadow-[0_8px_24px_rgba(0,0,0,0.08)]"
            >
              <p class="px-2 py-1 text-[10px] text-muted">和谁开新聊？</p>
              <button
                v-for="agent in partnerOptions"
                :key="agent.id"
                type="button"
                class="flex w-full items-center gap-2 rounded-[7px] px-2 py-1.5 text-left text-[12px] text-ink hover:bg-canvas"
                @click="chooseNewChat(agent)"
              >
                <span
                  class="flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-[10px] font-semibold text-white"
                  :style="{ backgroundColor: avatarColor(agent.id) }"
                >
                  {{ agent.name.slice(0, 1) }}
                </span>
                <span class="min-w-0 flex-1 truncate">{{ agent.name }}</span>
                <span
                  v-if="agent.id === currentAgent.id"
                  class="shrink-0 text-[9px] leading-none text-muted"
                  >当前</span
                >
              </button>
            </div>
          </template>
        </div>
      </div>

      <div class="flex-1 space-y-0.5 overflow-y-auto px-1.5 pb-2 pt-1">
        <div
          v-for="conv in visibleConversations"
          :key="conv.id"
          class="group cursor-pointer rounded-[10px] px-2 py-2 transition-colors"
          :class="conv.id === activeId ? 'bg-canvas' : 'hover:bg-canvas/70'"
          @click="selectConversation(conv.id)"
          @contextmenu="openMenu($event, conv)"
        >
          <template v-if="editingId === conv.id">
            <input
              :ref="setEditInput"
              v-model="editingTitle"
              type="text"
              autocomplete="off"
              class="w-full rounded-[7px] border border-accent bg-white px-2 py-1 text-[12px] text-ink outline-none"
              @click.stop
              @keydown.enter.prevent="commitRename"
              @keydown.esc.prevent="cancelRename"
              @blur="commitRename"
            />
          </template>
          <template v-else-if="pendingDeleteId === conv.id">
            <p class="text-[12px] text-ink">删除这个对话？</p>
            <div class="mt-1.5 flex gap-1.5" @click.stop>
              <button
                type="button"
                class="rounded-[7px] bg-[#B91C1C] px-2 py-1 text-[11px] text-white"
                @click="confirmDelete(conv.id)"
              >
                确认删除
              </button>
              <button
                type="button"
                class="rounded-[7px] border border-line px-2 py-1 text-[11px] text-muted"
                @click="pendingDeleteId = null"
              >
                取消
              </button>
            </div>
          </template>
          <template v-else>
            <div class="flex items-start gap-2">
              <span
                class="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-full text-[11px] font-semibold text-white"
                :style="{ backgroundColor: avatarColor(conv.agent_id) }"
              >
                {{ (conv.agent_name || agentName(conv.agent_id)).slice(0, 1) }}
              </span>
              <div class="min-w-0 flex-1">
                <div class="flex items-center gap-1">
                  <svg
                    v-if="conv.pinned"
                    viewBox="0 0 24 24"
                    class="h-2.5 w-2.5 shrink-0 text-muted"
                    fill="none"
                    stroke="currentColor"
                    stroke-width="2"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                    aria-hidden="true"
                  >
                    <path d="M12 17v5" />
                    <path
                      d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"
                    />
                  </svg>
                  <span class="min-w-0 flex-1 truncate text-[12.5px] font-medium text-ink">{{
                    conv.title
                  }}</span>
                  <span class="shrink-0 text-[10px] leading-none text-muted">{{
                    formatTime(conv.updated_at)
                  }}</span>
                </div>
                <p class="mt-0.5 truncate text-[11px] leading-[15px] text-muted">
                  {{ conv.last_message_preview || "还没有消息" }}
                </p>
              </div>
            </div>
          </template>
        </div>

        <p
          v-if="visibleConversations.length === 0"
          class="px-2.5 py-4 text-[11px] leading-relaxed text-muted"
        >
          {{ searchQuery.trim() ? "没有找到相关对话" : "还没有对话，点右上角 + 开始吧" }}
        </p>
      </div>
    </aside>

    <div class="flex min-w-0 flex-1 flex-col">
      <header
        class="flex h-[52px] shrink-0 items-center gap-2.5 border-b border-line bg-canvas px-3"
      >
        <button
          type="button"
          class="flex h-8 w-7 shrink-0 items-center justify-center rounded-[8px] text-[15px] text-muted transition-colors hover:bg-white hover:text-ink"
          :title="sidebarCollapsed ? '展开对话列表' : '收起对话列表'"
          :aria-label="sidebarCollapsed ? '展开对话列表' : '收起对话列表'"
          @click="toggleSidebar"
        >
          {{ sidebarCollapsed ? "☰" : "‹" }}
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

      <main
        ref="scrollRef"
        class="flex-1 space-y-3 overflow-y-auto px-4 py-4"
        @scroll="onMainScroll"
        @click="onContentClick"
      >
        <div
          v-for="message in messages"
          :key="message.key"
          class="flex items-start gap-2.5"
          :class="message.role === 'user' ? 'justify-end' : 'justify-start'"
        >
          <template v-if="message.role === 'assistant'">
            <span
              class="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-full text-[11px] font-semibold text-white"
              :style="{ backgroundColor: avatarColor(currentAgent.id) }"
            >
              {{ currentAgent.name.slice(0, 1) }}
            </span>
            <div
              class="max-w-[78%] rounded-[14px] border border-line bg-white px-3.5 py-2.5 text-[14px] leading-relaxed text-ink"
            >
              <div
                v-if="message.content"
                class="md-body"
                v-html="renderMarkdown(message.content)"
              ></div>
              <div
                v-else-if="message.streaming"
                class="flex items-center gap-2 text-[12px] text-muted"
              >
                <span class="flex gap-1">
                  <span class="thinking-dot"></span>
                  <span class="thinking-dot" style="animation-delay: 0.15s"></span>
                  <span class="thinking-dot" style="animation-delay: 0.3s"></span>
                </span>
                正在思考…
              </div>
            </div>
          </template>
          <div
            v-else
            class="max-w-[78%] rounded-[14px] bg-accent px-3.5 py-2.5 text-[14px] leading-relaxed whitespace-pre-wrap text-white"
          >
            {{ message.content }}
          </div>
        </div>
      </main>

      <div v-if="errorBanner" class="shrink-0 px-3 pb-2">
        <div
          class="flex items-start gap-2 rounded-[12px] bg-[#FEF2F2] px-3 py-2 text-[12px] leading-relaxed text-[#B91C1C]"
        >
          <span class="min-w-0 flex-1">{{ errorBanner.message }}</span>
          <button
            v-if="errorBanner.action === 'check_key'"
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
            @click="stop"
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

    <div
      v-if="menu.open && menu.conv"
      class="fixed inset-0 z-40"
      @click="closeMenu"
      @contextmenu.prevent="closeMenu"
    ></div>
    <div
      v-if="menu.open && menu.conv"
      class="fixed z-50 w-[136px] rounded-[10px] border border-line bg-white p-1 shadow-[0_8px_24px_rgba(0,0,0,0.08)]"
      :style="{ left: `${menu.x}px`, top: `${menu.y}px` }"
    >
      <button
        type="button"
        class="w-full rounded-[7px] px-2.5 py-1.5 text-left text-[12px] text-ink hover:bg-canvas"
        @click="menuTogglePin"
      >
        {{ menu.conv.pinned ? "取消置顶" : "置顶" }}
      </button>
      <button
        type="button"
        class="w-full rounded-[7px] px-2.5 py-1.5 text-left text-[12px] text-ink hover:bg-canvas"
        @click="menuRename"
      >
        重命名
      </button>
      <div class="my-1 border-t border-line"></div>
      <button
        type="button"
        class="w-full rounded-[7px] px-2.5 py-1.5 text-left text-[12px] text-[#B91C1C] hover:bg-canvas"
        @click="menuDelete"
      >
        删除对话
      </button>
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
