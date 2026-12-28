<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, reactive, ref, watch } from "vue";
import { api, attachmentAssetUrl, errorText, type AgentMeta, type AttachmentRecord, type ApprovalDecision, type GenerationPhase, type MemoryRevision, type PendingApproval } from "../api";
import { phaseText, type Bubble } from "../composables/useChatRuntime";
import { renderMarkdown } from "../markdown";
import AgentAvatar from "./AgentAvatar.vue";
import ToolActivityBar from "./ToolActivityBar.vue";
import ApprovalCard from "./ApprovalCard.vue";

function revisionPrefix(revision: MemoryRevision | null): string {
  switch (revision?.target) {
    case "journal":
      return "已记纪事";
    case "lessons":
      return "已记教训";
    case "ideas":
      return "已记点子";
    default:
      return "已记住";
  }
}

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
const contentRef = ref<HTMLElement | null>(null);
const stickToBottom = ref(true);
const isStreaming = computed(() => props.phase !== null);
const lightbox = ref<string | null>(null);
const BOTTOM_THRESHOLD = 64;
let lastScrollTop = 0;
let resizeObserver: ResizeObserver | null = null;
// 静态气泡的 Markdown 结果缓存：key -> { raw, html }
const markdownCache = new Map<string, { raw: string; html: string }>();
// 流式气泡的节流渲染结果
const streamHtml = reactive<Record<string, string>>({});
let scrollRaf: number | null = null;
let streamRaf: number | null = null;
// 底部操作栏「已复制」态：按 message.key 记录，1.5s 后复原
const copiedKey = ref<string | null>(null);
const copyTimers = new Map<string, number>();

function clearCopyTimer(key: string) {
  const timer = copyTimers.get(key);
  if (timer !== undefined) {
    window.clearTimeout(timer);
    copyTimers.delete(key);
  }
  if (copiedKey.value === key) copiedKey.value = null;
}

function clearAllCopyTimers() {
  for (const timer of copyTimers.values()) window.clearTimeout(timer);
  copyTimers.clear();
  copiedKey.value = null;
}

function onScroll() {
  const el = scrollRef.value;
  if (!el) return;
  const distance = el.scrollHeight - el.scrollTop - el.clientHeight;
  if (distance < BOTTOM_THRESHOLD) {
    stickToBottom.value = true;
  } else if (el.scrollTop < lastScrollTop) {
    // 内容变长会把 scrollTop 往前“挤”，只有用户主动往上翻才解除吸底
    stickToBottom.value = false;
  }
  lastScrollTop = el.scrollTop;
}

async function scrollToBottom(force = false) {
  if (force) stickToBottom.value = true;
  await nextTick();
  if (stickToBottom.value && scrollRef.value) {
    scrollRef.value.scrollTop = scrollRef.value.scrollHeight;
    lastScrollTop = scrollRef.value.scrollTop;
  }
}

function scheduleScrollToBottom() {
  if (scrollRaf !== null) return;
  scrollRaf = requestAnimationFrame(() => {
    scrollRaf = null;
    void scrollToBottom();
  });
}

function bubbleHtml(message: Bubble): string {
  if (message.streaming) return streamHtml[message.key] ?? "";
  const cached = markdownCache.get(message.key);
  if (cached && cached.raw === message.content) return cached.html;
  const html = renderMarkdown(message.content);
  markdownCache.set(message.key, { raw: message.content, html });
  return html;
}

function syncStreamingHtml() {
  const active = new Set<string>();
  for (const message of props.messages) {
    if (!message.streaming) continue;
    active.add(message.key);
    if (!message.content) continue;
    streamHtml[message.key] = renderMarkdown(message.content);
  }
  for (const key of Object.keys(streamHtml)) {
    if (!active.has(key)) delete streamHtml[key];
  }
}

function scheduleStreamRender() {
  if (streamRaf !== null) return;
  streamRaf = requestAnimationFrame(() => {
    streamRaf = null;
    syncStreamingHtml();
  });
}

function cancelStreamRender() {
  if (streamRaf === null) return;
  cancelAnimationFrame(streamRaf);
  streamRaf = null;
}

function fileLabel(item: AttachmentRecord): string {
  if (item.kind === "pdf") return "PDF";
  return "文本";
}

watch(
  () => props.conversationId,
  () => {
    lightbox.value = null;
    markdownCache.clear();
    clearAllCopyTimers();
    cancelStreamRender();
    syncStreamingHtml();
    lastScrollTop = 0;
    void scrollToBottom(true);
  },
);

watch(
  () => {
    const last = props.messages[props.messages.length - 1];
    if (!last) return null;
    return [last.key, last.content.length, last.tools?.length ?? 0, last.streaming ? 1 : 0] as const;
  },
  () => {
    const last = props.messages[props.messages.length - 1];
    if (last?.streaming) {
      if (last.content && !streamHtml[last.key]) {
        // 首字到达：同步渲染一次，避免等下一帧 rAF 时气泡空白一帧
        syncStreamingHtml();
      } else {
        scheduleStreamRender();
      }
    } else {
      // 流结束：取消未跑的帧，立刻同步最终文本对应的渲染结果
      cancelStreamRender();
      syncStreamingHtml();
    }
    scheduleScrollToBottom();
  },
  { immediate: true },
);

watch(
  () => props.approvals.length,
  () => {
    void scrollToBottom();
  },
);

onMounted(() => {
  if (typeof ResizeObserver === "undefined") return;
  resizeObserver = new ResizeObserver(() => {
    if (stickToBottom.value) scheduleScrollToBottom();
  });
  if (scrollRef.value) resizeObserver.observe(scrollRef.value);
  if (contentRef.value) resizeObserver.observe(contentRef.value);
});

onUnmounted(() => {
  resizeObserver?.disconnect();
  resizeObserver = null;
  if (scrollRaf !== null) {
    cancelAnimationFrame(scrollRaf);
    scrollRaf = null;
  }
  cancelStreamRender();
  clearAllCopyTimers();
});

function handleAnchorNavigation(event: MouseEvent): boolean {
  const anchor = (event.target as HTMLElement | null)?.closest(
    "a[href]",
  ) as HTMLAnchorElement | null;
  if (!anchor) return false;
  // 链接一律不在当前 WebView 窗口跳转，统一交给系统默认浏览器处理
  event.preventDefault();
  const rawHref = anchor.getAttribute("href")?.trim() ?? "";
  if (!rawHref || rawHref.startsWith("#")) return true;
  if (/^https?:\/\//i.test(rawHref)) {
    void api.openExternalUrl(rawHref).catch((err) => emit("toast", errorText(err)));
  } else {
    emit("toast", "出于安全原因，仅支持打开网页链接");
  }
  return true;
}

function onContentAuxClick(event: MouseEvent) {
  if (event.button === 1) handleAnchorNavigation(event);
}

async function onContentClick(event: MouseEvent) {
  if (handleAnchorNavigation(event)) return;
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

async function copyBubble(content: string, notify = true): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(content);
    if (notify) emit("toast", "已复制");
    return true;
  } catch {
    emit("toast", "复制没成功，请手动选中复制");
    return false;
  }
}

// AI 气泡底部「复制回答」：复用 copyBubble，成功后原地切对勾 + 已复制，1.5s 复原
async function copyAnswer(message: Bubble) {
  const ok = await copyBubble(message.content, false);
  if (!ok) return;
  clearCopyTimer(message.key);
  copiedKey.value = message.key;
  copyTimers.set(
    message.key,
    window.setTimeout(() => {
      copyTimers.delete(message.key);
      if (copiedKey.value === message.key) copiedKey.value = null;
    }, 1500),
  );
}

function canFork(message: Bubble): boolean {
  return !message.streaming && typeof message.messageId === "number";
}

defineExpose({ scrollToBottom });
</script>

<template>
  <div class="relative flex min-h-0 min-w-0 flex-1 flex-col">
  <main
    ref="scrollRef"
    class="scroll-thin min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-4 py-4"
    @scroll="onScroll"
    @click="onContentClick"
    @auxclick="onContentAuxClick"
  >
    <div ref="contentRef" class="space-y-3">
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
          <AgentAvatar :agent="agent" size="sm" class="mt-0.5" />
          <div class="flex min-w-0 max-w-[calc(100%-76px)] flex-col items-start gap-1">
            <ToolActivityBar v-if="message.tools && message.tools.length > 0" :tools="message.tools" />
            <div
              class="min-w-0 max-w-full rounded-[var(--radius-md)] rounded-tl-[4px] border border-line bg-white px-3.5 py-2.5 text-[14px] leading-relaxed text-ink"
            >
              <div v-if="message.content" class="md-body" v-html="bubbleHtml(message)"></div>
              <div v-else-if="message.streaming" class="flex items-center gap-2 text-[12px] text-muted">
                <span class="flex gap-1">
                  <span class="thinking-dot"></span>
                  <span class="thinking-dot" style="animation-delay: 0.15s"></span>
                  <span class="thinking-dot" style="animation-delay: 0.3s"></span>
                </span>
                {{ livePlaceholder() }}
              </div>
            </div>
            <div
              v-if="!message.streaming && (Boolean(message.content.trim()) || canFork(message))"
              class="mt-0.5 flex items-center gap-1"
            >
              <button
                v-if="message.content.trim()"
                type="button"
                class="inline-flex items-center gap-1 rounded-[var(--radius-xs)] px-1.5 py-0.5 text-[11px] leading-[18px] text-muted transition-colors hover:bg-[var(--surface-hover)] hover:text-ink"
                @click="copyAnswer(message)"
              >
                <svg
                  v-if="copiedKey === message.key"
                  width="12"
                  height="12"
                  viewBox="0 0 12 12"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.5"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  aria-hidden="true"
                >
                  <path d="M2.5 6.3 5 8.8 9.5 3.6" />
                </svg>
                <svg
                  v-else
                  width="12"
                  height="12"
                  viewBox="0 0 12 12"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.5"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  aria-hidden="true"
                >
                  <rect x="4.2" y="4.2" width="6" height="6" rx="1.2" />
                  <path d="M8.2 2.2H3.2A1.2 1.2 0 0 0 2 3.4v5" />
                </svg>
                {{ copiedKey === message.key ? "已复制" : "复制回答" }}
              </button>
              <button
                v-if="canFork(message)"
                type="button"
                class="inline-flex items-center gap-1 rounded-[var(--radius-xs)] px-1.5 py-0.5 text-[11px] leading-[18px] text-muted transition-colors hover:bg-[var(--surface-hover)] hover:text-ink"
                @click="emit('fork', message.messageId as number)"
              >
                <svg
                  width="12"
                  height="12"
                  viewBox="0 0 12 12"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.5"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  aria-hidden="true"
                >
                  <circle cx="3" cy="2.4" r="1.3" />
                  <circle cx="3" cy="9.6" r="1.3" />
                  <circle cx="9" cy="2.4" r="1.3" />
                  <path d="M3 3.7v4.6M9 3.7c0 2-1.4 2.9-3.1 3.5-1.1.4-1.9 1-2.9 1.7" />
                </svg>
                创建分支
              </button>
            </div>
          </div>
        </template>
        <div
          v-else
          class="flex min-w-0 max-w-[78%] flex-col items-end gap-1.5 rounded-[var(--radius-md)] rounded-tr-[4px] bg-accent px-3.5 py-2.5 text-[14px] leading-relaxed whitespace-pre-wrap text-white"
        >
          <div v-if="(message.attachments ?? []).some((item) => item.kind === 'image')" class="flex max-w-full flex-wrap justify-end gap-1.5">
            <template v-for="item in message.attachments ?? []" :key="item.id">
              <img
                v-if="item.kind === 'image'"
                :src="attachmentAssetUrl(item.id)"
                loading="lazy"
                :alt="item.original_name"
                class="attachment-thumb h-24 max-w-[180px] cursor-zoom-in rounded-[var(--radius-md)] border border-white/30 object-cover"
              />
            </template>
          </div>
          <div v-if="(message.attachments ?? []).some((item) => item.kind !== 'image')" class="flex max-w-full flex-wrap justify-end gap-1.5">
            <span
              v-for="item in (message.attachments ?? []).filter((entry) => entry.kind !== 'image')"
              :key="item.id"
              class="inline-flex max-w-[220px] items-center gap-1 rounded-[var(--radius-md)] bg-white/20 px-2.5 py-0.5 text-[11px] text-white"
            >
              <span class="shrink-0 rounded-[var(--radius-xs)] bg-white/25 px-1.5 text-[10px]">{{ fileLabel(item) }}</span>
              <span class="truncate">{{ item.original_name }}</span>
            </span>
          </div>
          <span v-if="message.content" class="min-w-0 max-w-full break-words [overflow-wrap:anywhere]">{{ message.content }}</span>
        </div>
      </div>
      <div
        v-if="message.role === 'assistant' && revisionFor(message.messageId)"
        class="ml-[38px] flex items-center gap-1.5 rounded-[var(--radius-xs)] bg-[#F2F4F7] px-2.5 py-0.5 text-[12px] leading-[18px] text-muted"
      >
        <span class="max-w-[260px] truncate">
          {{ revisionPrefix(revisionFor(message.messageId)) }}：{{ revisionFor(message.messageId)?.summary }}
        </span>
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

    </div>

    <div
      v-if="lightbox"
      class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-6"
      @click="lightbox = null"
    >
      <img :src="lightbox" alt="图片预览" class="max-h-[86vh] max-w-[86vw] rounded-[var(--radius-lg)] object-contain" />
    </div>
  </main>

  <button
    v-if="!stickToBottom"
    type="button"
    class="absolute bottom-3 left-1/2 z-10 flex -translate-x-1/2 items-center gap-1.5 rounded-full border border-line bg-white/95 px-3 py-1.5 text-[12px] font-medium text-ink shadow-[0_4px_12px_rgba(16,24,40,0.12)] backdrop-blur transition-colors hover:bg-white"
    @click="scrollToBottom(true)"
  >
    <span
      v-if="isStreaming"
      class="breathing-dot h-[6px] w-[6px] rounded-full bg-accent"
    ></span>
    {{ isStreaming ? "↓ 正在回复" : "↓ 回到底部" }}
  </button>
  </div>
</template>
