<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";
import {
  api,
  errorText,
  type AgentMeta,
  type BootstrapState,
  type ProviderConfig,
  type ProviderInput,
  type SoulTemplate,
} from "../api";
import { providerPresets as presets } from "../constants/providers";
import AgentAvatar from "./AgentAvatar.vue";

const props = withDefaults(
  defineProps<{ hasApiKey?: boolean; provider?: ProviderConfig }>(),
  { hasApiKey: false },
);

const emit = defineEmits<{
  connected: [state: BootstrapState];
  completed: [];
}>();

const initialPreset =
  presets.find((p) => p.id === props.provider?.preset) ?? presets[0];
const presetId = ref(initialPreset.id);
const baseUrl = ref(props.provider?.base_url || initialPreset.base_url);
const model = ref(props.provider?.model || initialPreset.model);
const apiKey = ref("");
const busy = ref(false);
const error = ref("");
const step = ref<1 | 2>(props.hasApiKey ? 2 : 1);
const hasKey = ref(props.hasApiKey);
const editingProvider = ref(false);

const name = ref("");
const templates = ref<SoulTemplate[]>([]);
const templateId = ref("guided");
const draftAgent = ref<AgentMeta>({
  id: "default",
  name: "小芽",
  description: "",
  greeting: "",
  tags: [],
});
const avatarBusy = ref(false);
const finishing = ref(false);
const avatarHint = ref("");

const currentPreset = computed(() => presets.find((p) => p.id === presetId.value) ?? presets[0]);
const previewAgent = computed<AgentMeta>(() => ({
  ...draftAgent.value,
  name: name.value.trim() || "小芽",
}));

watch(presetId, (id) => {
  const option = presets.find((p) => p.id === id);
  if (!option) return;
  baseUrl.value = option.base_url;
  model.value = option.model;
});

onMounted(async () => {
  try {
    templates.value = await api.listSoulTemplates();
    if (!templates.value.some((item) => item.id === templateId.value)) {
      templateId.value = templates.value[0]?.id ?? "guided";
    }
  } catch {
    templates.value = [];
  }
});

function fillCurrent() {
  const option = currentPreset.value;
  baseUrl.value = option.base_url;
  model.value = option.model;
}

async function submitProvider() {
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
    hasKey.value = true;
    editingProvider.value = false;
    const state = await api.bootstrapState();
    emit("connected", state);
    step.value = 2;
  } catch (err) {
    error.value = errorText(err);
  } finally {
    busy.value = false;
  }
}

function goStep2() {
  if (hasKey.value) step.value = 2;
}

function backToStep1() {
  editingProvider.value = false;
  step.value = 1;
}

async function pickAvatar() {
  if (avatarBusy.value) return;
  avatarBusy.value = true;
  avatarHint.value = "";
  try {
    const meta = await api.pickAndSetAgentAvatar("default");
    if (meta) {
      draftAgent.value = meta;
      avatarHint.value = "头像已选好，点「开始聊天」就会生效。";
    }
  } catch (err) {
    avatarHint.value = errorText(err);
  } finally {
    avatarBusy.value = false;
  }
}

async function finish(skip: boolean) {
  if (finishing.value) return;
  finishing.value = true;
  error.value = "";
  try {
    const chosenName = skip ? null : name.value.trim() || null;
    const chosenTemplate = skip ? "guided" : templateId.value || null;
    const meta = await api.completeInitialSetup(chosenName, chosenTemplate);
    draftAgent.value = meta;
    emit("completed");
  } catch (err) {
    error.value = errorText(err);
  } finally {
    finishing.value = false;
  }
}
</script>

<template>
  <div class="flex h-full flex-col items-center justify-center px-6 py-8">
    <div class="w-full max-w-[340px]">
      <div class="mb-6 flex flex-col items-center text-center">
        <div
          class="mb-3 flex h-12 w-12 items-center justify-center rounded-[var(--radius-lg)] bg-accent text-[20px] font-semibold text-white"
        >
          u
        </div>
        <h1 class="text-[22px] font-semibold tracking-tight text-ink">uAre</h1>
        <p class="mt-1.5 text-[13px] leading-relaxed text-muted">
          {{ step === 1 ? "先连上你的模型服务，再给伙伴起个名字，就可以开聊了。" : "给伙伴起个名字，留空也没关系～" }}
        </p>
        <div class="mt-3 flex items-center gap-2 text-[11px] text-muted">
          <span :class="step === 1 ? 'font-medium text-ink' : ''">1 连接模型</span>
          <span class="text-line">——</span>
          <span :class="step === 2 ? 'font-medium text-ink' : ''">2 起个名字</span>
        </div>
      </div>

      <div
        v-if="step === 1"
        class="rounded-[var(--radius-lg)] border border-line bg-white p-4 shadow-[0_1px_2px_rgba(16,24,40,0.04)]"
      >
        <template v-if="hasKey && !editingProvider">
          <div class="flex flex-col items-center gap-1 py-2 text-center">
            <span
              class="flex h-9 w-9 items-center justify-center rounded-full bg-[#ECFDF5] text-[16px] text-[#047857]"
            >
              ✓
            </span>
            <p class="mt-1 text-[13px] font-medium text-ink">已检测到本机模型配置，直接下一步</p>
            <p class="text-[11px] leading-relaxed text-muted">
              {{ model }} · {{ baseUrl }}
            </p>
          </div>
          <button
            type="button"
            class="mt-3 flex h-10 w-full items-center justify-center rounded-[var(--radius-sm)] bg-accent text-[14px] font-medium text-white transition-opacity hover:opacity-90"
            @click="goStep2"
          >
            下一步
          </button>
          <button
            type="button"
            class="mt-2 w-full text-center text-[12px] text-muted underline-offset-2 hover:text-ink hover:underline"
            @click="editingProvider = true"
          >
            修改模型配置
          </button>
        </template>

        <form v-else @submit.prevent="submitProvider">
          <label class="mb-1.5 block text-[12px] font-medium text-muted" for="preset">服务商</label>
          <select
            id="preset"
            v-model="presetId"
            class="mb-3 w-full rounded-[var(--radius-sm)] border border-line bg-white px-3 py-2 text-[13px] text-ink outline-none focus:border-accent"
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
            class="mb-3 w-full rounded-[var(--radius-sm)] border border-line bg-white px-3 py-2 text-[13px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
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
            class="mb-3 w-full rounded-[var(--radius-sm)] border border-line bg-white px-3 py-2 text-[13px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
            :disabled="busy"
          />

          <label class="mb-1.5 block text-[12px] font-medium text-muted" for="api-key">访问密钥</label>
          <input
            id="api-key"
            v-model="apiKey"
            type="password"
            autocomplete="off"
            placeholder="粘贴你的访问密钥"
            class="mb-4 w-full rounded-[var(--radius-sm)] border border-line bg-white px-3 py-2 text-[13px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
            :disabled="busy"
          />

          <p
            v-if="error"
            class="mb-3 rounded-[var(--radius-sm)] bg-[#FEF2F2] px-3 py-2 text-[12px] leading-relaxed text-[#B91C1C]"
          >
            {{ error }}
          </p>

          <button
            type="submit"
            class="flex h-10 w-full items-center justify-center gap-2 rounded-[var(--radius-sm)] bg-accent text-[14px] font-medium text-white transition-opacity hover:opacity-90 disabled:opacity-60"
            :disabled="busy"
          >
            <span
              v-if="busy"
              class="h-3.5 w-3.5 animate-spin rounded-full border-2 border-white/40 border-t-white"
            ></span>
            {{ busy ? "正在连接…" : "连接并继续" }}
          </button>
          <p class="mt-3 text-center text-[11px] leading-relaxed text-muted">
            密钥只会存在这台电脑的系统凭据里，不会写进配置文件。
          </p>
        </form>
      </div>

      <div
        v-else
        class="rounded-[var(--radius-lg)] border border-line bg-white p-4 shadow-[0_1px_2px_rgba(16,24,40,0.04)]"
      >
        <div class="flex flex-col items-center">
          <button
            type="button"
            class="rounded-full outline-none disabled:opacity-60"
            :disabled="avatarBusy"
            title="点击上传头像"
            aria-label="上传头像"
            @click="pickAvatar"
          >
            <AgentAvatar :agent="previewAgent" size="xl" clickable />
          </button>
          <p class="mt-2 text-[11px] text-muted">点击头像可以上传一张图片</p>
          <p v-if="avatarHint" class="mt-1 text-[11px] text-muted">{{ avatarHint }}</p>
        </div>

        <label class="mt-4 mb-1.5 block text-[12px] font-medium text-muted" for="agent-name">
          伙伴名字
        </label>
        <input
          id="agent-name"
          v-model="name"
          type="text"
          autocomplete="off"
          maxlength="20"
          placeholder="给你的伙伴起个名字，留空则叫「小芽」"
          class="w-full rounded-[var(--radius-sm)] border border-line bg-white px-3 py-2 text-[13px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
          :disabled="finishing"
        />

        <p class="mt-4 mb-1.5 text-[12px] font-medium text-muted">人设风格</p>
        <div class="space-y-2">
          <button
            v-for="item in templates"
            :key="item.id"
            type="button"
            class="flex w-full items-start gap-2.5 rounded-[var(--radius-md)] border px-3 py-2.5 text-left transition-colors"
            :class="
              templateId === item.id
                ? 'border-accent bg-canvas'
                : 'border-line bg-white hover:bg-canvas'
            "
            :disabled="finishing"
            @click="templateId = item.id"
          >
            <span
              class="mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center rounded-full border"
              :class="templateId === item.id ? 'border-accent' : 'border-line'"
            >
              <span
                v-if="templateId === item.id"
                class="h-2 w-2 rounded-full bg-accent"
              ></span>
            </span>
            <span class="min-w-0 flex-1">
              <span class="block text-[13px] font-medium text-ink">{{ item.name }}</span>
              <span class="mt-0.5 block text-[11px] leading-relaxed text-muted">
                {{ item.description }}
              </span>
            </span>
          </button>
        </div>

        <p
          v-if="error"
          class="mt-3 rounded-[var(--radius-sm)] bg-[#FEF2F2] px-3 py-2 text-[12px] leading-relaxed text-[#B91C1C]"
        >
          {{ error }}
        </p>

        <button
          type="button"
          class="mt-4 flex h-10 w-full items-center justify-center gap-2 rounded-[var(--radius-sm)] bg-accent text-[14px] font-medium text-white transition-opacity hover:opacity-90 disabled:opacity-60"
          :disabled="finishing"
          @click="finish(false)"
        >
          <span
            v-if="finishing"
            class="h-3.5 w-3.5 animate-spin rounded-full border-2 border-white/40 border-t-white"
          ></span>
          {{ finishing ? "正在准备…" : "开始聊天" }}
        </button>
        <button
          type="button"
          class="mt-2 flex h-9 w-full items-center justify-center rounded-[var(--radius-sm)] border border-line bg-white text-[12px] font-medium text-muted transition-colors hover:bg-canvas hover:text-ink disabled:opacity-60"
          :disabled="finishing"
          @click="finish(true)"
        >
          跳过，直接开始
        </button>
        <button
          type="button"
          class="mt-2 w-full text-center text-[11px] text-muted underline-offset-2 hover:text-ink hover:underline"
          :disabled="finishing"
          @click="backToStep1"
        >
          返回上一步
        </button>
      </div>
    </div>
  </div>
</template>
