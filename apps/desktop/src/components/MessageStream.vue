<script setup lang="ts">
import { nextTick, reactive, ref, watch } from "vue";
import { api, type AgentMeta, type AttachmentRecord, type ApprovalDecision, type GenerationPhase, type MemoryRevision, type PendingApproval } from "../api";
import { avatarColor, phaseText, type Bubble } from "../composables/useChatRuntime";
import { renderMarkdown } from "../markdown";
import ToolActivityBar from "./ToolActivityBar.vue";
import ApprovalCard from "./ApprovalCard.vue";

const props = defineProps<{
  messages: Bubble[];
  agent: AgentMeta;
  phase: GenerationPhase | null;
  conversationId: string;
  approvals: PendingApproval[];
  revisionFor: (messageId?: number) => MemoryRevision | null;
}>();

const emit = defineEmits<{
  toast: [text: string];
  undo: [revision: MemoryRevision];
  fork: [messageId: number];
  "resolve-approval": [approvalId: string, decision: ApprovalDecision];
}>();

const scrollRef = ref<HTMLElement | null>(null);
const stickToBottom = ref(true);
const previews = reactive<Record<string, string>>({});
const lightbox = ref<string | null>(null);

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

function loadPreviews() {
  for (const message of props.messages) {
    for (const item of message.attachments ?? []) {
      if (item.kind !== "image" || previews[item.id]) continue;
      previews[item.id] = "";
      api
        .readAttachmentPreview(item.id)
        .then((url) => {
          previews[item.id] = url;
        })
        .catch(() => {
          previews[item.id] = "";
        });
    }
  }
}

function fileLabel(item: AttachmentRecord): string {
  if (item.kind === "pdf") return "PDF";
  return "文本";
}

watch(
  () => props.conversationId,
  () => {
    lightbox.value = null;
    void scrollToBottom(true);
  },
);

watch(
  () => props.messages,
  () => {
    loadPreviews();
    void scrollToBottom();
  },
  { deep: true, immediate: true },
);

watch(
  () => props.approvals.length,
  () => {
    void scrollToBottom();
  },
);

async function onContentClick(event: MouseEvent) {
  const target = event.target as HTMLElement | null;
  const button = target?.closest(".code-copy") as HTMLButtonElement | null;
  if (button) {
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
    return;
  }
  const thumb = target?.closest(".attachment-thumb") as HTMLImageElement | null;
  if (thumb?.src) lightbox.value = thumb.src;
}

function livePlaceholder(): string {
  return phaseText(props.phase ?? "thinking") || "正在思考…";
}

async function copyBubble(content: string) {
  try {
    await navigator.clipboard.writeText(content);
    emit("toast", "已复制");
  } catch {
    emit("toast", "复制没成功，请手动选中复制");
  }
}

function canFork(message: Bubble): boolean {
  return !message.streaming && typeof message.messageId === "number";
}

defineExpose({ scrollToBottom });
</script>

<template>
  <main
    ref="scrollRef"
    class="min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-4 py-4 space-y-3"
    @scroll="onScroll"
    @click="onContentClick"
  >
    <div
      v-for="message in messages"
      :key="message.key"
      class="bubble-row flex min-w-0 max-w-full flex-col gap-1"
      :class="message.role === 'user' ? 'items-end' : 'items-start'"
    >
      <div
        class="flex w-full min-w-0 max-w-full items-start gap-2.5"
        :class="message.role === 'user' ? 'justify-end' : 'justify-start'"
      >
        <div
          v-if="canFork(message) && message.role === 'user'"
          class="bubble-actions"
        >
          <button type="button" class="bubble-action" @click="copyBubble(message.content)">复制</button>
          <button type="button" class="bubble-action" @click="emit('fork', message.messageId as number)">创建分支</button>
        </div>
        <template v-if="message.role === 'assistant'">
          <span
            class="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--radius-md)] text-[11px] font-semibold text-white"
            :style="{ backgroundColor: avatarColor(agent.id) }"
          >
            {{ agent.name.slice(0, 1) }}
          </span>
          <div class="flex min-w-0 max-w-[78%] flex-col items-start gap-1">
            <ToolActivityBar v-if="message.tools && message.tools.length > 0" :tools="message.tools" />
            <div
              class="min-w-0 max-w-full rounded-[var(--radius-md)] rounded-tl-[4px] border border-line bg-white px-3.5 py-2.5 text-[14px] leading-relaxed text-ink"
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
          </div>
        </template>
        <div
          v-else
          class="flex min-w-0 max-w-[78%] flex-col items-end gap-1.5 rounded-[var(--radius-md)] rounded-tr-[4px] bg-accent px-3.5 py-2.5 text-[14px] leading-relaxed whitespace-pre-wrap text-white"
        >
          <div v-if="(message.attachments ?? []).some((item) => item.kind === 'image')" class="flex flex-wrap justify-end gap-1.5">
            <template v-for="item in message.attachments ?? []" :key="item.id">
              <img
                v-if="item.kind === 'image' && previews[item.id]"
                :src="previews[item.id]"
                :alt="item.original_name"
                class="attachment-thumb h-24 max-w-[180px] cursor-zoom-in rounded-[var(--radius-md)] border border-white/30 object-cover"
              />
            </template>
          </div>
          <div v-if="(message.attachments ?? []).some((item) => item.kind !== 'image')" class="flex flex-wrap justify-end gap-1.5">
            <span
              v-for="item in (message.attachments ?? []).filter((entry) => entry.kind !== 'image')"
              :key="item.id"
              class="inline-flex max-w-[220px] items-center gap-1 rounded-[var(--radius-md)] bg-white/20 px-2.5 py-0.5 text-[11px] text-white"
            >
              <span class="shrink-0 rounded-[var(--radius-xs)] bg-white/25 px-1.5 text-[10px]">{{ fileLabel(item) }}</span>
              <span class="truncate">{{ item.original_name }}</span>
            </span>
          </div>
          <span v-if="message.content">{{ message.content }}</span>
        </div>
        <div
          v-if="canFork(message) && message.role === 'assistant'"
          class="bubble-actions"
        >
          <button type="button" class="bubble-action" @click="copyBubble(message.content)">复制</button>
          <button type="button" class="bubble-action" @click="emit('fork', message.messageId as number)">创建分支</button>
        </div>
      </div>
      <div
        v-if="message.role === 'assistant' && revisionFor(message.messageId)"
        class="ml-[38px] flex items-center gap-1.5 rounded-[var(--radius-xs)] bg-[#F2F4F7] px-2.5 py-0.5 text-[12px] leading-[18px] text-muted"
      >
        <span class="max-w-[260px] truncate">已记住：{{ revisionFor(message.messageId)?.summary }}</span>
        <button
          type="button"
          class="shrink-0 text-[12px] font-medium text-accent hover:underline"
          @click="emit('undo', revisionFor(message.messageId) as MemoryRevision)"
        >
          撤销
        </button>
      </div>
    </div>

    <div v-if="approvals.length > 0" class="mt-3 flex min-w-0 max-w-full flex-col gap-2">
      <ApprovalCard
        v-for="approval in approvals"
        :key="approval.approval_id"
        :approval="approval"
        :agent-name="agent.name"
        @resolve="(decision) => emit('resolve-approval', approval.approval_id, decision)"
      />
    </div>

    <div
      v-if="lightbox"
      class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-6"
      @click="lightbox = null"
    >
      <img :src="lightbox" alt="图片预览" class="max-h-[86vh] max-w-[86vw] rounded-[var(--radius-lg)] object-contain" />
    </div>
  </main>
</template>
