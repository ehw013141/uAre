<script setup lang="ts">
import { computed, ref } from "vue";
import { agentAvatarUrl, type AgentMeta } from "../api";
import { avatarColor } from "../composables/useChatRuntime";

const props = withDefaults(
  defineProps<{
    agent: Pick<AgentMeta, "id" | "name" | "avatar" | "avatar_version">;
    size?: "xs" | "sm" | "md" | "lg" | "xl";
    clickable?: boolean;
  }>(),
  { size: "md", clickable: false },
);

const emit = defineEmits<{ click: [] }>();

const sizeClass: Record<string, string> = {
  xs: "h-5 w-5 text-[10px]",
  sm: "h-7 w-7 text-[11px]",
  md: "h-8 w-8 text-[13px]",
  lg: "h-9 w-9 text-[14px]",
  xl: "h-[72px] w-[72px] text-[24px]",
};

const imageSizeClass: Record<string, string> = {
  xs: "h-5 w-5",
  sm: "h-7 w-7",
  md: "h-8 w-8",
  lg: "h-9 w-9",
  xl: "h-[72px] w-[72px]",
};

// 版本号变化（如刚上传新头像）后自动重试，不再沿用上一次的失败标记。
const renderKey = computed(
  () => `${props.agent.id}:${props.agent.avatar ?? ""}:${props.agent.avatar_version ?? 0}`,
);
const failedKey = ref<string | null>(null);
const src = computed(() =>
  props.agent.avatar ? agentAvatarUrl(props.agent.id, props.agent.avatar_version ?? null) : "",
);
const showImage = computed(() => !!src.value && failedKey.value !== renderKey.value);
const initial = computed(() => (props.agent.name || props.agent.id || "?").slice(0, 1));

function onError() {
  failedKey.value = renderKey.value;
}

function onClick() {
  if (props.clickable) emit("click");
}
</script>

<template>
  <span
    class="inline-flex shrink-0 items-center justify-center overflow-hidden select-none"
    :class="[showImage ? imageSizeClass[size] : sizeClass[size], clickable ? 'cursor-pointer' : '']"
    @click="onClick"
  >
    <img
      v-if="showImage"
      :src="src"
      :alt="agent.name"
      class="h-full w-full rounded-full object-cover"
      draggable="false"
      @error="onError"
    />
    <span
      v-else
      class="flex h-full w-full items-center justify-center rounded-[var(--radius-md)] font-semibold text-white"
      :style="{ backgroundColor: avatarColor(agent.id) }"
    >
      {{ initial }}
    </span>
  </span>
</template>
