<script setup lang="ts">
import { computed, nextTick, reactive, ref, watch, type ComponentPublicInstance } from "vue";
import { api, errorText, type AgentMeta, type Conversation, type GracefulError } from "../api";
import { formatTime, phaseText, type ConversationRuntime } from "../composables/useChatRuntime";
import AgentAvatar from "./AgentAvatar.vue";

const props = defineProps<{
  conversations: Conversation[];
  activeId: string;
  presets: AgentMeta[];
  agent: AgentMeta;
  runtimes: Record<string, ConversationRuntime>;
  failures: Record<string, GracefulError>;
  hasUpdateBadge?: boolean;
}>();

const emit = defineEmits<{
  select: [id: string];
  create: [agentId: string];
  delete: [id: string];
  refresh: [];
  toast: [text: string];
  "open-system-settings": [];
}>();

const searchQuery = ref("");
const searchIds = ref<string[] | null>(null);
const editingId = ref<string | null>(null);
const editingTitle = ref("");
const pendingDeleteId = ref<string | null>(null);
const newMenuOpen = ref(false);
const editInputRef = ref<HTMLInputElement | null>(null);
const menu = reactive<{ open: boolean; x: number; y: number; conv: Conversation | null }>({
  open: false,
  x: 0,
  y: 0,
  conv: null,
});
let searchTimer: number | undefined;

const visibleConversations = computed(() =>
  props.conversations.filter(
    (conv) => searchIds.value === null || searchIds.value.includes(conv.id),
  ),
);

function agentAvatarFor(agentId: string): string | null | undefined {
  return (
    props.presets.find((item) => item.id === agentId)?.avatar ??
    (props.agent.id === agentId ? props.agent.avatar : null)
  );
}

function agentVersionFor(agentId: string): number | null | undefined {
  return (
    props.presets.find((item) => item.id === agentId)?.avatar_version ??
    (props.agent.id === agentId ? props.agent.avatar_version : null)
  );
}

const partnerOptions = computed(() => {
  const others = props.presets.filter((item) => item.id !== props.agent.id);
  return [props.agent, ...others];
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

function setEditInput(el: Element | ComponentPublicInstance | null) {
  editInputRef.value = el instanceof HTMLInputElement ? el : null;
}

function resetSearch() {
  searchQuery.value = "";
  searchIds.value = null;
}

function openNewMenu() {
  newMenuOpen.value = !newMenuOpen.value;
}

function chooseNewChat(agent: AgentMeta) {
  newMenuOpen.value = false;
  resetSearch();
  emit("create", agent.id);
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
    await api.renameConversation(id, title);
    emit("refresh");
  } catch (err) {
    emit("toast", errorText(err));
  }
}

async function menuTogglePin() {
  const conv = menu.conv;
  closeMenu();
  if (!conv) return;
  try {
    await api.setConversationPinned(conv.id, !conv.pinned);
    emit("refresh");
  } catch (err) {
    emit("toast", errorText(err));
  }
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

function confirmDelete(id: string) {
  pendingDeleteId.value = null;
  emit("delete", id);
}

function previewText(conv: Conversation): string {
  const runtime = props.runtimes[conv.id];
  if (runtime) return phaseText(runtime.phase) || "正在思考…";
  if (props.failures[conv.id]) return "回复未完成，点击查看";
  return conv.last_message_preview || "还没有消息";
}

function previewClass(conv: Conversation): string {
  if (props.runtimes[conv.id]) return "font-medium text-accent";
  if (props.failures[conv.id]) return "font-medium text-[#C2410C]";
  return "text-muted";
}

function badgeText(count: number): string {
  if (count > 99) return "99+";
  return String(count);
}

function closeOverlay(): boolean {
  if (menu.open) {
    menu.open = false;
    return true;
  }
  if (newMenuOpen.value) {
    newMenuOpen.value = false;
    return true;
  }
  if (pendingDeleteId.value) {
    pendingDeleteId.value = null;
    return true;
  }
  if (editingId.value) {
    editingId.value = null;
    return true;
  }
  return false;
}

defineExpose({ closeOverlay });
</script>

<template>
  <aside class="flex w-[210px] shrink-0 flex-col border-r border-line bg-white">
    <div class="flex h-[52px] shrink-0 items-center gap-1.5 border-b border-line px-2.5">
      <input
        v-model="searchQuery"
        type="text"
        autocomplete="off"
        spellcheck="false"
        placeholder="搜索对话…"
        class="min-w-0 flex-1 rounded-[var(--radius-sm)] border border-line bg-canvas px-2.5 py-1.5 text-[12px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
      />
      <div class="relative shrink-0">
        <button
          type="button"
          class="flex h-7 w-7 items-center justify-center rounded-[var(--radius-sm)] bg-accent text-[15px] leading-none text-white transition-opacity hover:opacity-90"
          title="新建对话"
          aria-label="新建对话"
          @click.stop="openNewMenu"
        >
          ＋
        </button>
        <template v-if="newMenuOpen">
          <div class="fixed inset-0 z-30" @click="newMenuOpen = false"></div>
          <div
            class="absolute right-0 top-9 z-40 w-[128px] rounded-[var(--radius-lg)] border border-line bg-white p-1 shadow-[0_8px_24px_rgba(0,0,0,0.08)]"
          >
            <p class="px-2 py-1 text-[10px] text-muted">和谁开新聊？</p>
            <button
              v-for="agent in partnerOptions"
              :key="agent.id"
              type="button"
              class="flex w-full items-center gap-2 rounded-[var(--radius-xs)] px-2 py-1.5 text-left text-[12px] text-ink hover:bg-[var(--surface-hover)]"
              @click="chooseNewChat(agent)"
            >
              <AgentAvatar :agent="agent" size="xs" />
              <span class="min-w-0 flex-1 truncate">{{ agent.name }}</span>
              <span v-if="agent.id === props.agent.id" class="shrink-0 text-[9px] leading-none text-muted"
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
        class="group cursor-pointer rounded-[var(--radius-sm)] px-2 py-2 transition-colors"
        :class="conv.id === activeId ? 'bg-[var(--surface-selected)]' : 'hover:bg-[var(--surface-hover)]'"
        @click="emit('select', conv.id)"
        @contextmenu="openMenu($event, conv)"
      >
        <template v-if="editingId === conv.id">
          <input
            :ref="setEditInput"
            v-model="editingTitle"
            type="text"
            autocomplete="off"
            class="w-full rounded-[var(--radius-sm)] border border-accent bg-white px-2 py-1 text-[12px] text-ink outline-none"
            @click.stop
            @keydown.enter.prevent="commitRename"
            @keydown.esc.prevent.stop="cancelRename"
            @blur="commitRename"
          />
        </template>
        <template v-else-if="pendingDeleteId === conv.id">
          <p class="text-[12px] text-ink">删除这个对话？</p>
          <div class="mt-1.5 flex gap-1.5" @click.stop>
            <button
              type="button"
              class="rounded-[var(--radius-sm)] bg-[#B91C1C] px-2 py-1 text-[11px] text-white"
              @click="confirmDelete(conv.id)"
            >
              确认删除
            </button>
            <button
              type="button"
              class="rounded-[var(--radius-sm)] border border-line px-2 py-1 text-[11px] text-muted"
              @click="pendingDeleteId = null"
            >
              取消
            </button>
          </div>
        </template>
        <template v-else>
          <div class="flex items-start gap-2">
            <div class="relative mt-0.5 shrink-0">
              <AgentAvatar
                :agent="{
                  id: conv.agent_id,
                  name: conv.agent_name || conv.agent_id,
                  avatar: agentAvatarFor(conv.agent_id),
                  avatar_version: agentVersionFor(conv.agent_id),
                }"
                size="sm"
              />
              <span
                v-if="runtimes[conv.id]"
                class="breathing-dot absolute -bottom-0.5 -right-0.5 h-[7px] w-[7px] rounded-full bg-[#12B76A] ring-2 ring-white"
              ></span>
            </div>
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
                <span
                  class="min-w-0 flex-1 truncate text-[12.5px] text-ink"
                  :class="conv.unread_count > 0 ? 'font-semibold' : 'font-medium'"
                  >{{ conv.title }}</span
                >
                <span class="shrink-0 text-[10px] leading-none text-muted">{{
                  formatTime(conv.updated_at)
                }}</span>
              </div>
              <div class="mt-0.5 flex items-center gap-1.5">
                <p
                  class="min-w-0 flex-1 truncate text-[11px] leading-[15px]"
                  :class="previewClass(conv)"
                >
                  {{ previewText(conv) }}
                </p>
                <span
                  v-if="failures[conv.id] && !runtimes[conv.id]"
                  class="shrink-0 text-[11px] font-bold leading-none text-[#DC2626]"
                  aria-label="回复未完成"
                  >!</span
                >
                <span
                  v-if="conv.unread_count > 0 && conv.id !== activeId"
                  class="flex h-[16px] min-w-[16px] shrink-0 items-center justify-center rounded-[var(--radius-xs)] bg-[#EF4444] px-1 text-[10px] font-light leading-none text-white"
                  >{{ badgeText(conv.unread_count) }}</span
                >
              </div>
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

    <div
      v-if="menu.open && menu.conv"
      class="fixed inset-0 z-40"
      @click="closeMenu"
      @contextmenu.prevent="closeMenu"
    ></div>
    <div
      v-if="menu.open && menu.conv"
      class="fixed z-50 w-[136px] rounded-[var(--radius-lg)] border border-line bg-white p-1 shadow-[0_8px_24px_rgba(0,0,0,0.08)]"
      :style="{ left: `${menu.x}px`, top: `${menu.y}px` }"
    >
      <button
        type="button"
        class="w-full rounded-[var(--radius-xs)] px-2.5 py-1.5 text-left text-[12px] text-ink hover:bg-canvas"
        @click="menuTogglePin"
      >
        {{ menu.conv.pinned ? "取消置顶" : "置顶" }}
      </button>
      <button
        type="button"
        class="w-full rounded-[var(--radius-xs)] px-2.5 py-1.5 text-left text-[12px] text-ink hover:bg-canvas"
        @click="menuRename"
      >
        重命名
      </button>
      <div class="my-1 border-t border-line"></div>
      <button
        type="button"
        class="w-full rounded-[var(--radius-xs)] px-2.5 py-1.5 text-left text-[12px] text-[#B91C1C] hover:bg-canvas"
        @click="menuDelete"
      >
        删除对话
      </button>
    </div>

    <div class="flex shrink-0 items-center px-2.5 pt-2 pb-3">
      <button
        type="button"
        class="relative flex h-8 w-8 items-center justify-center rounded-[var(--radius-sm)] text-muted transition-colors hover:bg-[var(--surface-hover)] hover:text-ink"
        title="系统设置"
        aria-label="系统设置"
        @click="emit('open-system-settings')"
      >
        <svg
          width="16"
          height="16"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="1.6"
          stroke-linecap="round"
          stroke-linejoin="round"
          aria-hidden="true"
        >
          <circle cx="12" cy="12" r="3" />
          <path
            d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"
          />
        </svg>
        <span
          v-if="hasUpdateBadge"
          class="absolute right-1 top-1 h-[6px] w-[6px] rounded-full bg-[#22C55E]"
          aria-hidden="true"
        ></span>
      </button>
    </div>
  </aside>
</template>
