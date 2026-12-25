<script setup lang="ts">
import { reactive, ref, watch } from "vue";
import {
  api,
  errorText,
  type AgentMeta,
  type NotificationsConfig,
  type ProviderConfig,
  type ReasoningEffort,
} from "../api";

const props = defineProps<{
  open: boolean;
  activeId: string;
  presets: AgentMeta[];
  provider: ProviderConfig;
  notifications: NotificationsConfig;
}>();

const emit = defineEmits<{
  close: [];
  "switch-agent": [agentId: string];
  "preferences-updated": [payload: { reasoning_effort: ReasoningEffort; notifications: NotificationsConfig }];
  toast: [text: string];
}>();

const efforts: { value: ReasoningEffort; label: string; hint: string }[] = [
  { value: "none", label: "极速", hint: "最快回复，几乎不绕弯" },
  { value: "low", label: "轻度", hint: "默认推荐，省心又省量" },
  { value: "medium", label: "平衡", hint: "多想一步，适合稍复杂的事" },
  { value: "high", label: "深度", hint: "想得更透，回复会慢一些" },
];

const effort = ref<ReasoningEffort>(props.provider.reasoning_effort);
const notify = reactive<NotificationsConfig>({ ...props.notifications });
const presetId = ref(props.provider.preset);
const baseUrl = ref(props.provider.base_url);
const model = ref(props.provider.model);
const apiKey = ref("");
const savingEffort = ref(false);
const savingNotify = ref(false);
const connecting = ref(false);
const connectError = ref("");
const connectOk = ref("");

const providerPresets: Record<string, { base_url: string; model: string }> = {
  deepseek: { base_url: "https://api.deepseek.com", model: "deepseek-flash" },
  ark: { base_url: "https://ark.cn-beijing.volces.com/api/v3", model: "doubao-seed-1-6-250615" },
  siliconflow: { base_url: "https://api.siliconflow.cn/v1", model: "deepseek-ai/DeepSeek-V3" },
  openai: { base_url: "https://api.openai.com/v1", model: "gpt-4o-mini" },
  custom: { base_url: "", model: "" },
};

const providerOptions = [
  { id: "deepseek", label: "DeepSeek" },
  { id: "ark", label: "火山方舟" },
  { id: "siliconflow", label: "硅基流动" },
  { id: "openai", label: "OpenAI" },
  { id: "custom", label: "自定义" },
];

watch(
  () => props.provider,
  (value) => {
    presetId.value = value.preset;
    baseUrl.value = value.base_url;
    model.value = value.model;
    effort.value = value.reasoning_effort;
  },
  { deep: true },
);

watch(
  () => props.notifications,
  (value) => {
    Object.assign(notify, value);
  },
  { deep: true },
);

watch(presetId, (id) => {
  const option = providerPresets[id];
  if (!option) return;
  baseUrl.value = option.base_url;
  model.value = option.model;
  connectError.value = "";
  connectOk.value = "";
});

async function chooseAgent(agent: AgentMeta) {
  if (agent.id === props.activeId) return;
  try {
    emit("switch-agent", agent.id);
  } catch (err) {
    emit("toast", errorText(err));
  }
}

async function chooseEffort(value: ReasoningEffort) {
  if (savingEffort.value || value === effort.value) return;
  savingEffort.value = true;
  const next = value;
  try {
    await api.updatePreferences(next, { ...notify });
    effort.value = next;
    emit("preferences-updated", { reasoning_effort: next, notifications: { ...notify } });
    emit("toast", `思考深度已调整为「${efforts.find((e) => e.value === next)?.label ?? ""}」`);
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    savingEffort.value = false;
  }
}

async function toggleNotify(key: keyof NotificationsConfig) {
  if (savingNotify.value) return;
  savingNotify.value = true;
  const next: NotificationsConfig = { ...notify, [key]: !notify[key] };
  try {
    await api.updatePreferences(effort.value, next);
    Object.assign(notify, next);
    emit("preferences-updated", { reasoning_effort: effort.value, notifications: { ...next } });
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    savingNotify.value = false;
  }
}

async function connectProvider() {
  if (connecting.value) return;
  connectError.value = "";
  connectOk.value = "";
  if (!baseUrl.value.trim()) {
    connectError.value = "请先填写服务地址。";
    return;
  }
  if (!model.value.trim()) {
    connectError.value = "请先填写模型名称。";
    return;
  }
  if (!apiKey.value.trim()) {
    connectError.value = "请填写访问密钥后再测试连接。";
    return;
  }
  connecting.value = true;
  try {
    const saved = await api.testAndSaveProvider({
      preset: presetId.value,
      base_url: baseUrl.value.trim(),
      model: model.value.trim(),
      api_key: apiKey.value.trim(),
      reasoning_effort: effort.value,
    });
    apiKey.value = "";
    baseUrl.value = saved.base_url;
    model.value = saved.model;
    connectOk.value = "连接成功，新的模型设置已保存。";
    emit("preferences-updated", {
      reasoning_effort: saved.reasoning_effort,
      notifications: { ...notify },
    });
  } catch (err) {
    connectError.value = errorText(err);
  } finally {
    connecting.value = false;
  }
}

async function openDataDir() {
  try {
    await api.openDataDir();
    emit("toast", "已打开数据文件夹");
  } catch (err) {
    emit("toast", errorText(err));
  }
}

const notifyRows: { key: keyof NotificationsConfig; label: string; hint: string }[] = [
  { key: "sound_enabled", label: "提示音", hint: "后台收到消息时轻轻响一声" },
  { key: "flash_enabled", label: "闪烁提醒", hint: "任务栏图标闪一闪" },
  { key: "toast_enabled", label: "系统弹窗", hint: "重要事项和待确认的事弹窗提醒" },
];
</script>

<template>
  <div
    class="fixed inset-0 z-30 bg-black/20 transition-opacity duration-200"
    :class="open ? 'opacity-100' : 'pointer-events-none opacity-0'"
    @click="emit('close')"
  ></div>

  <aside
    class="fixed top-0 right-0 bottom-0 z-40 flex w-[320px] max-w-[88%] flex-col bg-white shadow-[-8px_0_24px_rgba(16,24,40,0.08)] transition-transform duration-200 ease-out"
    :class="open ? 'translate-x-0' : 'pointer-events-none translate-x-full'"
    aria-label="设置"
  >
    <div class="flex h-[52px] shrink-0 items-center justify-between border-b border-line px-4">
      <span class="text-[14px] font-semibold text-ink">设置</span>
      <button
        type="button"
        class="flex h-8 w-8 items-center justify-center rounded-full text-[18px] leading-none text-muted hover:bg-canvas hover:text-ink"
        aria-label="关闭设置"
        @click="emit('close')"
      >
        ×
      </button>
    </div>

    <div class="flex-1 space-y-6 overflow-y-auto px-4 py-4">
      <section>
        <h2 class="mb-2 text-[12px] font-medium text-muted">切换伙伴</h2>
        <div class="space-y-2">
          <button
            v-for="agent in presets"
            :key="agent.id"
            type="button"
            class="flex w-full items-center gap-3 rounded-[14px] border px-3 py-2.5 text-left transition-colors"
            :class="
              agent.id === activeId
                ? 'border-accent bg-canvas'
                : 'border-line bg-white hover:bg-canvas'
            "
            @click="chooseAgent(agent)"
          >
            <span
              class="flex h-9 w-9 shrink-0 items-center justify-center rounded-full text-[14px] font-semibold"
              :class="
                agent.id === activeId ? 'bg-accent text-white' : 'bg-canvas text-ink'
              "
            >
              {{ agent.name.slice(0, 1) }}
            </span>
            <span class="min-w-0 flex-1">
              <span class="flex items-center gap-1.5">
                <span class="text-[13px] font-medium text-ink">{{ agent.name }}</span>
                <span
                  v-if="agent.id === activeId"
                  class="rounded-full bg-accent px-1.5 py-0.5 text-[10px] text-white"
                  >当前</span
                >
              </span>
              <span class="mt-0.5 block truncate text-[11px] text-muted">{{ agent.description }}</span>
            </span>
          </button>
        </div>
      </section>

      <section>
        <h2 class="mb-2 text-[12px] font-medium text-muted">模型与思考深度</h2>
        <div class="rounded-[14px] border border-line bg-white p-3">
          <label class="mb-1 block text-[11px] text-muted" for="drawer-preset">服务商</label>
          <select
            id="drawer-preset"
            v-model="presetId"
            class="mb-2 w-full rounded-[10px] border border-line bg-white px-2.5 py-1.5 text-[12px] text-ink outline-none focus:border-accent"
            :disabled="connecting"
          >
            <option v-for="item in providerOptions" :key="item.id" :value="item.id">
              {{ item.label }}
            </option>
          </select>

          <label class="mb-1 block text-[11px] text-muted" for="drawer-base-url">服务地址</label>
          <input
            id="drawer-base-url"
            v-model="baseUrl"
            type="text"
            autocomplete="off"
            spellcheck="false"
            placeholder="https://..."
            class="mb-2 w-full rounded-[10px] border border-line bg-white px-2.5 py-1.5 text-[12px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
            :disabled="connecting"
          />

          <label class="mb-1 block text-[11px] text-muted" for="drawer-model">模型名称</label>
          <input
            id="drawer-model"
            v-model="model"
            type="text"
            autocomplete="off"
            spellcheck="false"
            placeholder="例如 deepseek-flash"
            class="mb-2 w-full rounded-[10px] border border-line bg-white px-2.5 py-1.5 text-[12px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
            :disabled="connecting"
          />

          <label class="mb-1 block text-[11px] text-muted" for="drawer-api-key">访问密钥</label>
          <input
            id="drawer-api-key"
            v-model="apiKey"
            type="password"
            autocomplete="off"
            placeholder="重新连接时填写"
            class="mb-2.5 w-full rounded-[10px] border border-line bg-white px-2.5 py-1.5 text-[12px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
            :disabled="connecting"
          />

          <p
            v-if="connectError"
            class="mb-2 rounded-[10px] bg-[#FEF2F2] px-2.5 py-1.5 text-[11px] leading-relaxed text-[#B91C1C]"
          >
            {{ connectError }}
          </p>
          <p
            v-if="connectOk"
            class="mb-2 rounded-[10px] bg-[#ECFDF5] px-2.5 py-1.5 text-[11px] leading-relaxed text-[#047857]"
          >
            {{ connectOk }}
          </p>

          <button
            type="button"
            class="flex h-8 w-full items-center justify-center gap-1.5 rounded-[10px] bg-accent text-[12px] font-medium text-white transition-opacity hover:opacity-90 disabled:opacity-60"
            :disabled="connecting"
            @click="connectProvider"
          >
            <span
              v-if="connecting"
              class="h-3 w-3 animate-spin rounded-full border-2 border-white/40 border-t-white"
            ></span>
            {{ connecting ? "正在测试…" : "测试并保存" }}
          </button>

          <div class="mt-3 border-t border-line pt-3">
            <p class="mb-2 text-[11px] text-muted">思考深度</p>
            <div class="grid grid-cols-4 gap-1 rounded-[10px] bg-canvas p-1">
              <button
                v-for="item in efforts"
                :key="item.value"
                type="button"
                class="rounded-[8px] py-1.5 text-[12px] transition-colors"
                :class="
                  effort === item.value
                    ? 'bg-white font-medium text-ink shadow-[0_1px_2px_rgba(16,24,40,0.08)]'
                    : 'text-muted hover:text-ink'
                "
                :disabled="savingEffort"
                :title="item.hint"
                @click="chooseEffort(item.value)"
              >
                {{ item.label }}
              </button>
            </div>
            <p class="mt-1.5 text-[11px] leading-relaxed text-muted">
              {{ efforts.find((e) => e.value === effort)?.hint }}
            </p>
          </div>
        </div>
      </section>

      <section>
        <h2 class="mb-2 text-[12px] font-medium text-muted">提醒设置</h2>
        <div class="divide-y divide-line rounded-[14px] border border-line bg-white px-3">
          <div v-for="row in notifyRows" :key="row.key" class="flex items-center gap-3 py-2.5">
            <div class="min-w-0 flex-1">
              <p class="text-[13px] text-ink">{{ row.label }}</p>
              <p class="mt-0.5 text-[11px] leading-relaxed text-muted">{{ row.hint }}</p>
            </div>
            <button
              type="button"
              role="switch"
              :aria-checked="notify[row.key]"
              :aria-label="row.label"
              class="relative h-6 w-11 shrink-0 rounded-full transition-colors"
              :class="notify[row.key] ? 'bg-accent' : 'bg-line'"
              :disabled="savingNotify"
              @click="toggleNotify(row.key)"
            >
              <span
                class="absolute top-0.5 left-0.5 h-5 w-5 rounded-full bg-white shadow transition-transform"
                :class="notify[row.key] ? 'translate-x-5' : 'translate-x-0'"
              ></span>
            </button>
          </div>
        </div>
      </section>

      <section>
        <h2 class="mb-2 text-[12px] font-medium text-muted">本地数据</h2>
        <button
          type="button"
          class="flex h-9 w-full items-center justify-center rounded-[10px] border border-line bg-white text-[12px] font-medium text-ink transition-colors hover:bg-canvas"
          @click="openDataDir"
        >
          打开数据文件夹
        </button>
      </section>
    </div>
  </aside>
</template>
