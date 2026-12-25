<script setup lang="ts">
import { nextTick, ref, watch } from "vue";
import type { AgentMeta, GenerationPhase } from "../api";
import { avatarColor, phaseText, type Bubble } from "../composables/useChatRuntime";
import { renderMarkdown } from "../markdown";

const props = defineProps<{
  messages: Bubble[];
  agent: AgentMeta;
  phase: GenerationPhase | null;
  conversationId: string;
}>();

const emit = defineEmits<{
  toast: [text: string];
}>();

const scrollRef = ref<HTMLElement | null>(null);
const stickToBottom = ref(true);

function onScroll() {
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

watch(
  () => props.conversationId,
  () => {
    void scrollToBottom(true);
  },
);

watch(
  () => props.messages,
  () => {
    void scrollToBottom();
  },
  { deep: true },
);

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

function livePlaceholder(): string {
  return phaseText(props.phase ?? "thinking") || "正在思考…";
}

defineExpose({ scrollToBottom });
</script>

<template>
  <main
    ref="scrollRef"
    class="flex-1 space-y-3 overflow-y-auto px-4 py-4"
    @scroll="onScroll"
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
          :style="{ backgroundColor: avatarColor(agent.id) }"
        >
          {{ agent.name.slice(0, 1) }}
        </span>
        <div
          class="max-w-[78%] rounded-[14px] border border-line bg-white px-3.5 py-2.5 text-[14px] leading-relaxed text-ink"
        >
          <div v-if="message.content" class="md-body" v-html="renderMarkdown(message.content)"></div>
          <div v-else-if="message.streaming" class="flex items-center gap-2 text-[12px] text-muted">
            <span class="flex gap-1">
              <span class="thinking-dot"></span>
              <span class="thinking-dot" style="animation-delay: 0.15s"></span>
              <span class="thinking-dot" style="animation-delay: 0.3s"></span>
            </span>
            {{ livePlaceholder() }}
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
</template>
