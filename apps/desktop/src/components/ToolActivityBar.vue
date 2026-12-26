<script setup lang="ts">
import { computed, reactive, ref } from "vue";
import type { BubbleTool } from "../composables/useChatRuntime";

const props = defineProps<{
  tools: BubbleTool[];
}>();

const expanded = reactive<Record<string, boolean>>({});
const groupExpanded = ref(false);

function toggle(callId: string) {
  expanded[callId] = !expanded[callId];
}

function canExpand(tool: BubbleTool): boolean {
  return Boolean(tool.detailText || tool.diffPreview);
}

function badge(tool: BubbleTool): string {
  if (tool.status === "denied") return "已拒绝";
  if (tool.status === "failed") return "没做成";
  return "已处理";
}

function isBusy(tool: BubbleTool): boolean {
  return tool.status === "running" || tool.status === "pending_approval";
}

function isIssue(tool: BubbleTool): boolean {
  return tool.status === "failed" || tool.status === "denied";
}

const TOOL_LABELS: Record<string, string> = {
  list_dir: "查看目录",
  read_file: "读取文件",
  search_text: "查找内容",
  write_file: "修改文件",
  delete_file: "删除文件",
  run_shell: "执行命令",
  fetch_url: "查看网页",
  read_skill: "查阅技能",
};

function toolLabel(toolName: string): string {
  return TOOL_LABELS[toolName] ?? "其他操作";
}

const issueCount = computed(() => props.tools.filter(isIssue).length);

const hasBusy = computed(() => props.tools.some(isBusy));

const allOk = computed(() => props.tools.length > 0 && props.tools.every((tool) => tool.status === "ok"));

const activeTool = computed<BubbleTool | undefined>(() => {
  for (let i = props.tools.length - 1; i >= 0; i -= 1) {
    if (isBusy(props.tools[i])) return props.tools[i];
  }
  return undefined;
});

const groupSummary = computed(() => {
  const total = props.tools.length;
  const active = activeTool.value;
  if (active) {
    return `已执行 ${total} 步 · ${active.summary}`;
  }
  const counts = new Map<string, number>();
  for (const tool of props.tools) {
    const label = toolLabel(tool.toolName);
    counts.set(label, (counts.get(label) ?? 0) + 1);
  }
  const parts = [...counts.entries()]
    .sort((a, b) => b[1] - a[1])
    .slice(0, 3)
    .map(([label, count]) => `${label} ${count}`);
  const base = `已执行 ${total} 步（${parts.join("、")}）`;
  return issueCount.value > 0 ? `${base} · ${issueCount.value} 步没做成` : base;
});

const groupBadgeText = computed(() => {
  return issueCount.value > 0 ? `${issueCount.value} 步未成` : "有异常";
});

function diffLines(text: string): { kind: "add" | "del" | "note"; text: string }[] {
  return text.split("\n").map((line) => {
    if (line.startsWith("+")) return { kind: "add", text: line.slice(1) };
    if (line.startsWith("-")) return { kind: "del", text: line.slice(1) };
    return { kind: "note", text: line };
  });
}
</script>

<template>
  <div v-if="tools.length > 0" class="flex w-full min-w-0 max-w-full flex-col items-start gap-1">
    <!-- 单步：保持原有单行形态 -->
    <template v-if="tools.length === 1">
      <div
        v-for="tool in tools"
        :key="tool.callId"
        class="min-w-0 max-w-full rounded-[var(--radius-xs)] border border-black/5 bg-[#F2F4F7] text-[12px] leading-[18px] text-muted"
      >
        <button
          type="button"
          class="flex w-full min-w-0 max-w-full items-center gap-1.5 overflow-hidden px-2 py-1 text-left"
          :class="canExpand(tool) ? 'cursor-pointer' : 'cursor-default'"
          :disabled="!canExpand(tool)"
          @click="toggle(tool.callId)"
        >
          <span
            v-if="isBusy(tool)"
            class="breathing-dot h-1.5 w-1.5 shrink-0 rounded-full bg-accent"
          ></span>
          <span v-else-if="tool.status === 'ok'" class="shrink-0 text-[11px] font-semibold text-[#047857]">✓</span>
          <span
            v-else
            class="shrink-0 rounded-[var(--radius-xs)] bg-[#FEF3C7] px-1 text-[10px] font-medium text-[#92400E]"
          >
            {{ badge(tool) }}
          </span>
          <span class="min-w-0 flex-1 overflow-hidden text-ellipsis whitespace-nowrap" :title="tool.summary">{{ tool.summary }}</span>
          <span v-if="canExpand(tool)" class="shrink-0 whitespace-nowrap text-[11px]">
            {{ expanded[tool.callId] ? "▾ 收起" : "▸ 展开" }}
          </span>
        </button>
        <div v-if="expanded[tool.callId]" class="min-w-0 max-w-full border-t border-black/5 px-2 py-1.5">
          <div
            v-if="tool.diffPreview"
            class="scroll-thin max-h-44 max-w-full min-w-0 overflow-y-auto overflow-x-hidden rounded-[var(--radius-xs)] bg-white px-2 py-1 font-mono text-[11px] leading-[17px]"
          >
            <div
              v-for="(line, index) in diffLines(tool.diffPreview)"
              :key="index"
              class="whitespace-pre-wrap break-all"
              :class="line.kind === 'add' ? 'diff-add' : line.kind === 'del' ? 'diff-del' : 'text-muted'"
            >
              {{ line.kind === "add" ? "+" : line.kind === "del" ? "-" : "" }}{{ line.text }}
            </div>
          </div>
          <pre
            v-if="tool.detailText"
            class="scroll-thin max-h-40 max-w-full min-w-0 overflow-auto whitespace-pre-wrap break-all font-sans text-[11px] leading-[17px] text-muted"
          >{{ tool.detailText }}</pre>
        </div>
      </div>
    </template>

    <!-- 多步：折叠为单张汇总卡片 -->
    <div
      v-else
      class="min-w-0 max-w-full rounded-[var(--radius-sm)] border border-black/5 bg-[#F2F4F7] text-[12px] leading-[18px] text-muted"
    >
      <button
        type="button"
        class="flex w-full min-w-0 max-w-full cursor-pointer items-center gap-1.5 overflow-hidden px-2.5 py-1.5 text-left"
        :aria-expanded="groupExpanded"
        @click="groupExpanded = !groupExpanded"
      >
        <span
          v-if="hasBusy"
          class="breathing-dot h-1.5 w-1.5 shrink-0 rounded-full bg-accent"
        ></span>
        <span v-else-if="allOk" class="shrink-0 text-[11px] font-semibold text-[#047857]">✓</span>
        <span
          v-else
          class="shrink-0 whitespace-nowrap rounded-[var(--radius-xs)] bg-[#FEF3C7] px-1 text-[10px] font-medium text-[#92400E]"
        >
          {{ groupBadgeText }}
        </span>
        <span
          class="min-w-0 flex-1 overflow-hidden text-ellipsis whitespace-nowrap"
          :title="groupSummary"
        >{{ groupSummary }}</span>
        <span class="shrink-0 inline-flex items-center gap-0.5 text-[11px]">
          <svg
            class="h-3 w-3 transition-transform"
            :class="groupExpanded ? 'rotate-90' : ''"
            viewBox="0 0 12 12"
            fill="none"
            aria-hidden="true"
          >
            <path
              d="M4.5 2.5L8 6l-3.5 3.5"
              stroke="currentColor"
              stroke-width="1.4"
              stroke-linecap="round"
              stroke-linejoin="round"
            />
          </svg>
          <span class="whitespace-nowrap">{{ groupExpanded ? "收起" : "展开" }}</span>
        </span>
      </button>

      <div v-if="groupExpanded" class="min-w-0 max-w-full border-t border-black/5">
        <div class="scroll-thin max-h-72 max-w-full min-w-0 divide-y divide-black/5 overflow-y-auto">
          <div v-for="tool in tools" :key="tool.callId" class="min-w-0 max-w-full">
            <button
              type="button"
              class="flex w-full min-w-0 max-w-full items-center gap-1.5 overflow-hidden px-2.5 py-1.5 text-left"
              :class="canExpand(tool) ? 'cursor-pointer' : 'cursor-default'"
              :disabled="!canExpand(tool)"
              @click="toggle(tool.callId)"
            >
              <span
                v-if="isBusy(tool)"
                class="breathing-dot h-1.5 w-1.5 shrink-0 rounded-full bg-accent"
              ></span>
              <span v-else-if="tool.status === 'ok'" class="shrink-0 text-[11px] font-semibold text-[#047857]">✓</span>
              <span
                v-else
                class="shrink-0 rounded-[var(--radius-xs)] bg-[#FEF3C7] px-1 text-[10px] font-medium text-[#92400E]"
              >
                {{ badge(tool) }}
              </span>
              <span
                class="min-w-0 flex-1 overflow-hidden text-ellipsis whitespace-nowrap"
                :title="tool.summary"
              >{{ tool.summary }}</span>
              <span v-if="canExpand(tool)" class="shrink-0 whitespace-nowrap text-[11px]">
                {{ expanded[tool.callId] ? "▾ 收起" : "▸ 展开" }}
              </span>
            </button>
            <div v-if="expanded[tool.callId]" class="min-w-0 max-w-full border-t border-black/5 px-2.5 py-1.5">
              <div
                v-if="tool.diffPreview"
                class="scroll-thin max-h-44 max-w-full min-w-0 overflow-y-auto overflow-x-hidden rounded-[var(--radius-xs)] bg-white px-2 py-1 font-mono text-[11px] leading-[17px]"
              >
                <div
                  v-for="(line, index) in diffLines(tool.diffPreview)"
                  :key="index"
                  class="whitespace-pre-wrap break-all"
                  :class="line.kind === 'add' ? 'diff-add' : line.kind === 'del' ? 'diff-del' : 'text-muted'"
                >
                  {{ line.kind === "add" ? "+" : line.kind === "del" ? "-" : "" }}{{ line.text }}
                </div>
              </div>
              <pre
                v-if="tool.detailText"
                class="scroll-thin max-h-40 max-w-full min-w-0 overflow-auto whitespace-pre-wrap break-all font-sans text-[11px] leading-[17px] text-muted"
              >{{ tool.detailText }}</pre>
            </div>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>
