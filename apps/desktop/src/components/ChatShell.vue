<script setup lang="ts">
import { nextTick, ref, watch } from "vue";
import SettingsDrawer from "./SettingsDrawer.vue";
import type {
  AgentMeta,
  NotificationsConfig,
  ProviderConfig,
  ReasoningEffort,
} from "../api";

const props = defineProps<{
  active: AgentMeta;
  presets: AgentMeta[];
  provider: ProviderConfig;
  notifications: NotificationsConfig;
}>();

const emit = defineEmits<{
  "switch-agent": [agentId: string];
  "preferences-updated": [payload: { reasoning_effort: ReasoningEffort; notifications: NotificationsConfig }];
  toast: [text: string];
}>();

const drawerOpen = ref(false);
const draft = ref("");
const subtitle = ref("");
const scrollRef = ref<HTMLElement | null>(null);

interface Bubble {
  id: number;
  role: "agent";
  text: string;
}

const messages = ref<Bubble[]>([]);
let seq = 0;

function pushGreeting(greeting: string) {
  seq += 1;
  messages.value = [{ id: seq, role: "agent", text: greeting }];
  void nextTick(() => {
    if (scrollRef.value) scrollRef.value.scrollTop = scrollRef.value.scrollHeight;
  });
}

watch(
  () => props.active.greeting,
  (greeting) => pushGreeting(greeting),
  { immediate: true },
);

function send() {
  const text = draft.value.trim();
  if (!text) return;
  draft.value = "";
  emit("toast", "对话引擎将在下一阶段接入");
}

function onKeydown(event: KeyboardEvent) {
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
    event.preventDefault();
    send();
  }
}

function onSwitchAgent(agentId: string) {
  drawerOpen.value = false;
  emit("switch-agent", agentId);
}
</script>

<template>
  <div class="flex h-full flex-col bg-canvas">
    <header class="flex h-[52px] shrink-0 items-center gap-2.5 border-b border-line bg-canvas px-4">
      <span
        class="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-accent text-[13px] font-semibold text-white"
      >
        {{ active.name.slice(0, 1) }}
      </span>
      <div class="min-w-0 flex-1 leading-tight">
        <p class="truncate text-[14px] font-semibold text-ink">{{ active.name }}</p>
        <p v-if="subtitle" class="truncate text-[11px] leading-[14px] text-muted">{{ subtitle }}</p>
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

    <main ref="scrollRef" class="flex-1 space-y-3 overflow-y-auto px-4 py-4">
      <div v-for="message in messages" :key="message.id" class="flex items-start gap-2.5">
        <span
          class="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-white text-[11px] font-semibold text-ink ring-1 ring-line"
        >
          {{ active.name.slice(0, 1) }}
        </span>
        <div
          class="max-w-[78%] rounded-[14px] border border-line bg-white px-3.5 py-2.5 text-[14px] leading-relaxed whitespace-pre-wrap text-ink"
        >
          {{ message.text }}
        </div>
      </div>

      <div class="flex flex-wrap gap-1.5 pt-1">
        <span
          v-for="tag in active.tags"
          :key="tag"
          class="rounded-full bg-white px-2 py-0.5 text-[11px] text-muted ring-1 ring-line"
        >
          {{ tag }}
        </span>
      </div>
    </main>

    <footer class="shrink-0 border-t border-line bg-white px-3 py-3">
      <div class="flex items-end gap-2">
        <textarea
          v-model="draft"
          rows="1"
          placeholder="说点什么…"
          class="max-h-28 min-h-[40px] flex-1 resize-none rounded-[14px] border border-line bg-canvas px-3 py-2.5 text-[14px] leading-relaxed text-ink outline-none placeholder:text-muted/60 focus:border-accent"
          @keydown="onKeydown"
        ></textarea>
        <button
          type="button"
          class="flex h-10 w-10 shrink-0 items-center justify-center rounded-full bg-accent text-white transition-opacity hover:opacity-90 disabled:opacity-40"
          aria-label="发送"
          :disabled="!draft.trim()"
          @click="send"
        >
          <svg viewBox="0 0 24 24" class="h-4.5 w-4.5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d="M12 19V5" />
            <path d="M5 12l7-7 7 7" />
          </svg>
        </button>
      </div>
    </footer>

    <SettingsDrawer
      :open="drawerOpen"
      :active-id="active.id"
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
