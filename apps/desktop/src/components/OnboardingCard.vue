<script setup lang="ts">
import { computed, reactive, ref, watch } from "vue";
import { api, errorText, type BootstrapState, type ProviderInput } from "../api";

const emit = defineEmits<{ connected: [state: BootstrapState] }>();

interface PresetOption {
  id: string;
  label: string;
  base_url: string;
  model: string;
}

const presets: PresetOption[] = [
  { id: "deepseek", label: "DeepSeek", base_url: "https://api.deepseek.com", model: "deepseek-flash" },
  {
    id: "ark",
    label: "火山方舟",
    base_url: "https://ark.cn-beijing.volces.com/api/v3",
    model: "doubao-seed-1-6-250615",
  },
  {
    id: "siliconflow",
    label: "硅基流动",
    base_url: "https://api.siliconflow.cn/v1",
    model: "deepseek-ai/DeepSeek-V3",
  },
  { id: "openai", label: "OpenAI", base_url: "https://api.openai.com/v1", model: "gpt-4o-mini" },
  { id: "custom", label: "自定义", base_url: "", model: "" },
];

const presetId = ref("deepseek");
const baseUrl = ref(presets[0].base_url);
const model = ref(presets[0].model);
const apiKey = ref("");
const busy = ref(false);
const error = ref("");

const currentPreset = computed(() => presets.find((p) => p.id === presetId.value) ?? presets[0]);

watch(presetId, (id) => {
  const option = presets.find((p) => p.id === id);
  if (!option) return;
  baseUrl.value = option.base_url;
  model.value = option.model;
});

function fillCurrent() {
  const option = currentPreset.value;
  baseUrl.value = option.base_url;
  model.value = option.model;
}

async function submit() {
  if (busy.value) return;
  error.value = "";
  if (!baseUrl.value.trim()) {
    error.value = "请先填写服务地址。";
    return;
  }
  if (!model.value.trim()) {
    error.value = "请先填写模型名称。";
    return;
  }
  if (!apiKey.value.trim()) {
    error.value = "请先填写访问密钥。";
    return;
  }

  busy.value = true;
  const input: ProviderInput = {
    preset: presetId.value,
    base_url: baseUrl.value.trim(),
    model: model.value.trim(),
    api_key: apiKey.value.trim(),
    reasoning_effort: "low",
  };

  try {
    await api.testAndSaveProvider(input);
    apiKey.value = "";
    const state = await api.bootstrapState();
    emit("connected", state);
  } catch (err) {
    error.value = errorText(err);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="flex h-full flex-col items-center justify-center px-6 py-8">
    <div class="w-full max-w-[340px]">
      <div class="mb-6 flex flex-col items-center text-center">
        <div
          class="mb-3 flex h-12 w-12 items-center justify-center rounded-[14px] bg-accent text-[20px] font-semibold text-white"
        >
          u
        </div>
        <h1 class="text-[22px] font-semibold tracking-tight text-ink">uAre</h1>
        <p class="mt-1.5 text-[13px] leading-relaxed text-muted">
          先连上你的模型服务，挑一位顺眼的伙伴，就可以开聊了。
        </p>
      </div>

      <form
        class="rounded-[14px] border border-line bg-white p-4 shadow-[0_1px_2px_rgba(16,24,40,0.04)]"
        @submit.prevent="submit"
      >
        <label class="mb-1.5 block text-[12px] font-medium text-muted" for="preset">服务商</label>
        <select
          id="preset"
          v-model="presetId"
          class="mb-3 w-full rounded-[10px] border border-line bg-white px-3 py-2 text-[13px] text-ink outline-none focus:border-accent"
          :disabled="busy"
        >
          <option v-for="item in presets" :key="item.id" :value="item.id">{{ item.label }}</option>
        </select>

        <div class="mb-1.5 flex items-center justify-between">
          <label class="text-[12px] font-medium text-muted" for="base-url">服务地址</label>
          <button
            v-if="presetId === 'custom'"
            type="button"
            class="text-[12px] text-muted underline-offset-2 hover:text-ink hover:underline"
            @click="fillCurrent"
          >
            填入默认
          </button>
        </div>
        <input
          id="base-url"
          v-model="baseUrl"
          type="text"
          autocomplete="off"
          spellcheck="false"
          placeholder="https://..."
          class="mb-3 w-full rounded-[10px] border border-line bg-white px-3 py-2 text-[13px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
          :disabled="busy"
        />

        <label class="mb-1.5 block text-[12px] font-medium text-muted" for="model">模型名称</label>
        <input
          id="model"
          v-model="model"
          type="text"
          autocomplete="off"
          spellcheck="false"
          placeholder="例如 deepseek-flash"
          class="mb-3 w-full rounded-[10px] border border-line bg-white px-3 py-2 text-[13px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
          :disabled="busy"
        />

        <label class="mb-1.5 block text-[12px] font-medium text-muted" for="api-key">访问密钥</label>
        <input
          id="api-key"
          v-model="apiKey"
          type="password"
          autocomplete="off"
          placeholder="粘贴你的访问密钥"
          class="mb-4 w-full rounded-[10px] border border-line bg-white px-3 py-2 text-[13px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
          :disabled="busy"
        />

        <p
          v-if="error"
          class="mb-3 rounded-[10px] bg-[#FEF2F2] px-3 py-2 text-[12px] leading-relaxed text-[#B91C1C]"
        >
          {{ error }}
        </p>

        <button
          type="submit"
          class="flex h-10 w-full items-center justify-center gap-2 rounded-[10px] bg-accent text-[14px] font-medium text-white transition-opacity hover:opacity-90 disabled:opacity-60"
          :disabled="busy"
        >
          <span
            v-if="busy"
            class="h-3.5 w-3.5 animate-spin rounded-full border-2 border-white/40 border-t-white"
          ></span>
          {{ busy ? "正在连接…" : "连接并开始聊天" }}
        </button>

        <p class="mt-3 text-center text-[11px] leading-relaxed text-muted">
          密钥只会存在这台电脑的系统凭据里，不会写进配置文件。
        </p>
      </form>
    </div>
  </div>
</template>
