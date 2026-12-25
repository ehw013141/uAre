<script setup lang="ts">
import { computed } from "vue";
import type { ApprovalDecision, PendingApproval } from "../api";

const props = defineProps<{
  approval: PendingApproval;
  agentName: string;
}>();

const emit = defineEmits<{
  resolve: [decision: ApprovalDecision];
}>();

const isDelete = computed(() => props.approval.tool_name === "delete_file");
const title = computed(() =>
  isDelete.value ? `${props.agentName}想删除` : `${props.agentName}${props.approval.summary}`,
);
const diff = computed(() => {
  const text = props.approval.diff_preview ?? "";
  if (!text) return [];
  return text.split("\n");
});

function diffClass(line: string): string {
  if (line.startsWith("+")) return "diff-add";
  if (line.startsWith("-")) return "diff-del";
  return "text-muted";
}
</script>

<template>
  <div
    class="ml-[38px] max-w-[78%] overflow-hidden rounded-[var(--radius-md)] border bg-white text-[13px] shadow-[0_1px_2px_rgba(16,24,40,0.06)]"
    :class="isDelete ? 'border-[#FCA5A5]' : 'border-line'"
  >
    <div
      v-if="approval.warning"
      class="border-b border-[#FDE68A] bg-[#FFFBEB] px-3 py-1.5 text-[12px] leading-[18px] text-[#92400E]"
    >
      {{ approval.warning }}
    </div>
    <div
      v-if="isDelete"
      class="flex items-center gap-1.5 border-b border-[#FEE2E2] bg-[#FEF2F2] px-3 py-2 text-[13px] font-medium text-[#B91C1C]"
    >
      <span class="shrink-0">!</span>
      <span class="min-w-0 flex-1 truncate">{{ title }}</span>
    </div>
    <div v-else class="px-3 pt-2.5 text-[13px] font-medium text-ink">
      <span class="break-all">{{ title }}</span>
    </div>
    <div v-if="isDelete" class="px-3 py-2 text-[12px] leading-relaxed text-muted">
      <p class="break-all text-ink">{{ approval.target_path }}</p>
      <p class="mt-1">将移入系统回收站，可随时恢复。</p>
    </div>
    <div
      v-if="diff.length > 0"
      class="scroll-thin mx-3 mb-2 max-h-44 overflow-auto rounded-[var(--radius-xs)] border border-line bg-[#FAFAFA] px-2 py-1.5 font-mono text-[11px] leading-[17px]"
    >
      <div
        v-for="(line, index) in diff"
        :key="index"
        class="whitespace-pre-wrap break-all"
        :class="diffClass(line)"
      >
        {{ line }}
      </div>
    </div>
    <div class="flex items-center justify-end gap-1.5 border-t border-line px-3 py-2">
      <button
        type="button"
        class="rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-1 text-[12px] text-muted transition-colors hover:text-ink"
        @click="emit('resolve', 'deny')"
      >
        拒绝
      </button>
      <button
        v-if="!isDelete"
        type="button"
        class="rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-1 text-[12px] text-ink transition-colors hover:bg-canvas"
        @click="emit('resolve', 'allow_session_write')"
      >
        本轮允许改文件
      </button>
      <button
        type="button"
        class="rounded-[var(--radius-sm)] bg-accent px-3 py-1 text-[12px] font-medium text-white transition-opacity hover:opacity-90"
        @click="emit('resolve', 'allow_once')"
      >
        允许这一次
      </button>
    </div>
  </div>
</template>
