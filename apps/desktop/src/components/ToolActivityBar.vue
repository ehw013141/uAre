<script setup lang="ts">
import { reactive } from "vue";
import type { BubbleTool } from "../composables/useChatRuntime";

defineProps<{
  tools: BubbleTool[];
}>();

const expanded = reactive<Record<string, boolean>>({});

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
          {{ expanded[tool.callId] ? "收起" : "展开" }}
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
  </div>
</template>
