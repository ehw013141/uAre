<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { api, errorText, type AttachmentFilter, type StagedAttachment } from "../api";

const props = defineProps<{
  streaming: boolean;
  onSend: (text: string, attachmentIds: string[]) => Promise<boolean>;
  onStop: () => void;
}>();

const emit = defineEmits<{
  toast: [text: string];
}>();

const DEFAULT_BASE_HEIGHT = 88;
const MIN_BASE_HEIGHT = 64;
const MAX_BASE_HEIGHT = 240;
const MAX_ATTACHMENTS = 4;
const ACTION_BAR_HEIGHT = 34;
const BORDER_HEIGHT = 2;
const MENU_CLOSE_DELAY = 150;

const draft = ref("");
const staged = ref<StagedAttachment[]>([]);
const staging = ref(false);
const dragActive = ref(false);
const menuOpen = ref(false);
const resizeHover = ref(false);
const resizeActive = ref(false);

const userBaseHeight = ref(DEFAULT_BASE_HEIGHT);
const contentHeight = ref(0);
const windowHeight = ref(window.innerHeight);

const textareaRef = ref<HTMLTextAreaElement | null>(null);
const mirrorRef = ref<HTMLDivElement | null>(null);
const chipsRef = ref<HTMLDivElement | null>(null);

let unlistenDrop: (() => void) | null = null;
let closeTimer: number | null = null;
let resizeStartY = 0;
let resizeStartBase = DEFAULT_BASE_HEIGHT;
let widthObserver: ResizeObserver | null = null;

const maxHeight = computed(() => Math.min(220, Math.floor(windowHeight.value * 0.38)));

const ceiling = computed(() => Math.max(maxHeight.value, userBaseHeight.value));

const renderedHeight = computed(() => {
  const floor = userBaseHeight.value;
  const limit = ceiling.value;
  const wanted = Math.max(floor, contentHeight.value);
  return Math.min(Math.max(wanted, floor), limit);
});

const overflowing = computed(() => contentHeight.value > ceiling.value);

const canSend = computed(() => (draft.value.trim().length > 0 || staged.value.length > 0) && !staging.value);

function measure() {
  const textarea = textareaRef.value;
  const mirror = mirrorRef.value;
  if (!textarea || !mirror) return;
  mirror.style.width = `${textarea.clientWidth}px`;
  const chips = chipsRef.value?.offsetHeight ?? 0;
  contentHeight.value = mirror.scrollHeight + chips + ACTION_BAR_HEIGHT + BORDER_HEIGHT;
}

function onInput() {
  void nextTick(measure);
}

function addStaged(item: StagedAttachment) {
  if (staged.value.length >= MAX_ATTACHMENTS) {
    emit("toast", "一条消息最多带 4 个附件。");
    return;
  }
  if (staged.value.some((entry) => entry.id === item.id)) return;
  staged.value.push(item);
}

function removeStaged(id: string) {
  staged.value = staged.value.filter((item) => item.id !== id);
  void api.removeStagedAttachment(id).catch(() => {});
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
    if (staged.value.length >= MAX_ATTACHMENTS) {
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
      if (staged.value.length >= MAX_ATTACHMENTS) {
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

async function pickAndStage(filter: AttachmentFilter) {
  if (staging.value) return;
  staging.value = true;
  try {
    const result = await api.pickAndStageAttachments(filter);
    if (result.cancelled) return;
    for (const message of result.errors) emit("toast", message);
    for (const item of result.staged) addStaged(item);
    await nextTick(measure);
    textareaRef.value?.focus();
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    staging.value = false;
  }
}

function clearCloseTimer() {
  if (closeTimer !== null) {
    window.clearTimeout(closeTimer);
    closeTimer = null;
  }
}

function openMenu() {
  clearCloseTimer();
  menuOpen.value = true;
}

function scheduleCloseMenu() {
  clearCloseTimer();
  closeTimer = window.setTimeout(() => {
    menuOpen.value = false;
    closeTimer = null;
  }, MENU_CLOSE_DELAY);
}

function pickFromMenu(filter: AttachmentFilter) {
  clearCloseTimer();
  menuOpen.value = false;
  void pickAndStage(filter);
}

function pickFromButton() {
  clearCloseTimer();
  menuOpen.value = false;
  void pickAndStage("all");
}

async function send() {
  if (!canSend.value) return;
  const text = draft.value.trim();
  const ids = staged.value.map((item) => item.id);
  const ok = await props.onSend(text, ids);
  if (!ok) return;
  clear();
}

function clear() {
  draft.value = "";
  staged.value = [];
  void nextTick(() => {
    measure();
    textareaRef.value?.focus();
  });
}

function onKeydown(event: KeyboardEvent) {
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
    event.preventDefault();
    void send();
  }
}

function baseCap(height: number): number {
  return Math.max(MIN_BASE_HEIGHT, Math.min(MAX_BASE_HEIGHT, Math.floor(height * 0.4)));
}

function onResizeMove(event: PointerEvent) {
  const delta = resizeStartY - event.clientY;
  const cap = baseCap(window.innerHeight);
  userBaseHeight.value = Math.min(Math.max(resizeStartBase + delta, MIN_BASE_HEIGHT), cap);
}

function endResize() {
  resizeActive.value = false;
  document.body.classList.remove("resizing-composer");
  window.removeEventListener("pointermove", onResizeMove);
  window.removeEventListener("pointerup", endResize);
}

function startResize(event: PointerEvent) {
  if (event.button !== 0) return;
  event.preventDefault();
  resizeActive.value = true;
  resizeStartY = event.clientY;
  resizeStartBase = userBaseHeight.value;
  document.body.classList.add("resizing-composer");
  window.addEventListener("pointermove", onResizeMove);
  window.addEventListener("pointerup", endResize);
}

function onWindowResize() {
  windowHeight.value = window.innerHeight;
  const cap = baseCap(windowHeight.value);
  if (userBaseHeight.value > cap) userBaseHeight.value = cap;
  void nextTick(measure);
}

watch(
  () => staged.value.length,
  () => {
    void nextTick(measure);
  },
);

onMounted(() => {
  window.addEventListener("resize", onWindowResize);
  if (typeof ResizeObserver !== "undefined" && textareaRef.value) {
    let observedWidth = 0;
    widthObserver = new ResizeObserver(() => {
      const width = textareaRef.value?.clientWidth ?? 0;
      if (width === observedWidth) return;
      observedWidth = width;
      void nextTick(measure);
    });
    widthObserver.observe(textareaRef.value);
  }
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
  void nextTick(measure);
});

onUnmounted(() => {
  clearCloseTimer();
  window.removeEventListener("resize", onWindowResize);
  window.removeEventListener("pointermove", onResizeMove);
  window.removeEventListener("pointerup", endResize);
  document.body.classList.remove("resizing-composer");
  widthObserver?.disconnect();
  unlistenDrop?.();
});

defineExpose({ clear });
</script>

<template>
  <footer class="relative shrink-0 border-t border-line bg-white px-3 py-2.5" @paste="onPaste">
    <div
      class="absolute inset-x-0 -top-[3px] z-10 h-[6px] cursor-ns-resize"
      @mouseenter="resizeHover = true"
      @mouseleave="resizeHover = false"
      @pointerdown="startResize"
    >
      <span
        class="pointer-events-none absolute top-[2px] right-3 left-3 h-[2px] rounded-[var(--radius-xs)] bg-accent/25 transition-opacity"
        :class="resizeHover || resizeActive ? 'opacity-100' : 'opacity-0'"
      ></span>
    </div>

    <div
      v-if="dragActive"
      class="pointer-events-none absolute inset-0 z-30 flex items-center justify-center border-2 border-dashed border-accent bg-white/90 text-[13px] font-medium text-accent"
    >
      松手放进图片、文本或 PDF
    </div>

    <div
      class="relative flex flex-col border border-line bg-canvas transition-colors focus-within:border-accent"
      :style="{ height: `${renderedHeight}px`, borderRadius: 'var(--radius-md)' }"
    >
      <div
        v-if="staged.length > 0"
        ref="chipsRef"
        class="flex shrink-0 flex-wrap items-center gap-1.5 px-2 pt-2 pb-1"
      >
        <div
          v-for="item in staged"
          :key="item.id"
          class="relative flex items-center gap-1.5 border border-line bg-white py-1 pr-1 pl-1.5"
          :style="{ borderRadius: 'var(--radius-md)' }"
        >
          <img
            v-if="item.kind === 'image' && item.preview_data_url"
            :src="item.preview_data_url"
            :alt="item.original_name"
            class="h-9 w-9 rounded-[var(--radius-md)] object-cover"
          />
          <span
            v-else
            class="rounded-[var(--radius-xs)] bg-canvas px-1.5 py-1 text-[10px] font-medium text-muted"
          >
            {{ item.kind === "pdf" ? "PDF" : "文本" }}
          </span>
          <span class="max-w-[120px] truncate text-[11px] text-ink">{{ item.original_name }}</span>
          <button
            type="button"
            class="flex h-5 w-5 shrink-0 items-center justify-center rounded-[var(--radius-xs)] text-[12px] leading-none text-muted hover:bg-canvas hover:text-ink"
            :aria-label="`移除 ${item.original_name}`"
            @click="removeStaged(item.id)"
          >
            ×
          </button>
        </div>
        <span v-if="staging" class="text-[11px] text-muted">正在处理…</span>
      </div>

      <textarea
        ref="textareaRef"
        v-model="draft"
        rows="1"
        placeholder="说点什么…"
        class="composer-textarea block h-full w-full min-h-0 flex-1 resize-none border-0 bg-transparent px-2 py-1.5 text-[14px] leading-[22px] text-ink outline-none placeholder:text-muted/60"
        :class="overflowing ? 'overflow-y-auto' : 'overflow-y-hidden'"
        @input="onInput"
        @keydown="onKeydown"
      ></textarea>

      <div class="flex h-[34px] shrink-0 items-center justify-between px-2">
        <div
          class="relative shrink-0"
          @mouseenter="openMenu"
          @mouseleave="scheduleCloseMenu"
        >
          <button
            type="button"
            class="flex h-8 w-8 items-center justify-center rounded-[var(--radius-sm)] text-muted transition-colors hover:bg-[var(--surface-hover)] hover:text-ink"
            aria-label="添加附件"
            title="添加附件"
            @click="pickFromButton"
          >
            <svg
              viewBox="0 0 24 24"
              class="h-4 w-4"
              fill="none"
              stroke="currentColor"
              stroke-width="1.8"
              stroke-linecap="round"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <path d="M21.44 11.05l-8.49 8.49a5.5 5.5 0 01-7.78-7.78l8.49-8.49a3.5 3.5 0 014.95 4.95l-8.49 8.49a1.5 1.5 0 01-2.12-2.12l7.78-7.78" />
            </svg>
          </button>

          <div v-if="menuOpen" class="absolute bottom-full left-0 z-20 pb-2">
            <div
              class="flex w-44 flex-col gap-0.5 border border-line bg-white p-1.5 shadow-[0_8px_24px_rgba(15,23,42,0.12)]"
              :style="{ borderRadius: 'var(--radius-lg)' }"
              @mouseenter="clearCloseTimer"
              @mouseleave="scheduleCloseMenu"
            >
              <button
                type="button"
                class="flex w-full items-center gap-2 rounded-[var(--radius-xs)] px-2 py-1.5 text-left text-[12.5px] text-ink transition-colors hover:bg-[var(--surface-hover)]"
                @click="pickFromMenu('image')"
              >
                <svg
                  viewBox="0 0 24 24"
                  class="h-4 w-4 shrink-0 text-muted"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.7"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  aria-hidden="true"
                >
                  <rect x="3" y="3" width="18" height="18" rx="3" />
                  <circle cx="8.5" cy="8.5" r="1.5" />
                  <path d="M21 15l-5-5L5 21" />
                </svg>
                图片
              </button>
              <button
                type="button"
                class="flex w-full items-center gap-2 rounded-[var(--radius-xs)] px-2 py-1.5 text-left text-[12.5px] text-ink transition-colors hover:bg-[var(--surface-hover)]"
                @click="pickFromMenu('pdf')"
              >
                <svg
                  viewBox="0 0 24 24"
                  class="h-4 w-4 shrink-0 text-muted"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.7"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  aria-hidden="true"
                >
                  <path d="M14 2H7a2 2 0 00-2 2v16a2 2 0 002 2h10a2 2 0 002-2V7z" />
                  <path d="M14 2v5h5" />
                  <path d="M9 13h6" />
                  <path d="M9 17h4" />
                </svg>
                PDF 文档
              </button>
              <button
                type="button"
                class="flex w-full items-center gap-2 rounded-[var(--radius-xs)] px-2 py-1.5 text-left text-[12.5px] text-ink transition-colors hover:bg-[var(--surface-hover)]"
                @click="pickFromMenu('text')"
              >
                <svg
                  viewBox="0 0 24 24"
                  class="h-4 w-4 shrink-0 text-muted"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.7"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  aria-hidden="true"
                >
                  <path d="M4 7V5h16v2" />
                  <path d="M12 5v14" />
                  <path d="M9 19h6" />
                </svg>
                文本与代码
              </button>
            </div>
          </div>
        </div>

        <div class="flex shrink-0 items-center gap-1.5">
          <button
            v-if="streaming"
            type="button"
            class="flex h-8 w-8 shrink-0 items-center justify-center rounded-[var(--radius-sm)] bg-transparent text-ink transition-colors hover:bg-[var(--surface-hover)]"
            aria-label="停止生成"
            title="停止生成"
            @click="props.onStop"
          >
            <span class="h-3 w-3 rounded-[2px] bg-current"></span>
          </button>
          <button
            v-else
            type="button"
            class="flex h-8 w-8 shrink-0 items-center justify-center rounded-[var(--radius-sm)] bg-transparent text-ink transition-colors hover:bg-[var(--surface-hover)] disabled:text-muted/45 disabled:hover:bg-transparent"
            aria-label="发送"
            :disabled="!canSend"
            @click="send"
          >
            <svg
              viewBox="0 0 24 24"
              class="h-4 w-4"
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
      </div>

      <div
        ref="mirrorRef"
        class="composer-mirror"
        aria-hidden="true"
        :style="{ padding: '6px 8px', boxSizing: 'border-box' }"
      >{{ `${draft}\n` }}</div>
    </div>
  </footer>
</template>
