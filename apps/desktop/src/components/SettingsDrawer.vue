<script setup lang="ts">
import { computed, reactive, ref, watch } from "vue";
import { getVersion } from "@tauri-apps/api/app";
import {
  api,
  errorText,
  type AgentMeta,
  type NotificationsConfig,
  type PermissionScope,
  type ProviderConfig,
  type ProviderProfile,
  type ReasoningEffort,
  type SkillDetail,
  type SkillMeta,
  type SoulTemplate,
  type UpdateStatus,
  type UsageBucket,
  type UsageSummary,
} from "../api";
import { providerPresets } from "../constants/providers";
import MemoryDrawer from "./MemoryDrawer.vue";
import AgentAvatar from "./AgentAvatar.vue";

type SettingsTab = "partner" | "capability" | "model" | "general";
type SettingsMode = "partner" | "system";

const props = defineProps<{
  open: boolean;
  initialTab?: SettingsTab;
  mode?: SettingsMode;
  activeId: string;
  activeName: string;
  presets: AgentMeta[];
  provider: ProviderConfig;
  notifications: NotificationsConfig;
  updateStatus: UpdateStatus;
}>();

const emit = defineEmits<{
  close: [];
  "switch-agent": [agentId: string];
  "preferences-updated": [
    payload: {
      reasoning_effort: ReasoningEffort;
      notifications: NotificationsConfig;
      provider?: ProviderConfig;
    },
  ];
  "agent-updated": [agent: AgentMeta];
  "key-cleared": [];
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
const scope = ref<PermissionScope>("workspace");
const workspacePath = ref("");
const hasCustomApprovals = ref(false);
const enabledSkills = ref<string[]>([]);
const availableSkills = ref<SkillMeta[]>([]);
const policyLoading = ref(false);
const scopeSaving = ref(false);
const resettingPolicy = ref(false);
const savingSkills = ref(false);
const confirmOpen = ref(false);
const confirmChecked = ref(false);
const soulTemplates = ref<SoulTemplate[]>([]);
const soulText = ref("");
const soulDraft = ref("");
const soulExpanded = ref(false);
const savingSoul = ref(false);
const pendingTemplate = ref<SoulTemplate | null>(null);
const applyingSoul = ref(false);

const SOUL_MAX_CHARS = 3000;
const SKILL_DESCRIPTION_MAX_CHARS = 500;
const SKILL_NAME_MAX_CHARS = 64;
const SKILL_CONTENT_MAX_CHARS = 16000;

const soulPreview = computed(() =>
  soulText.value
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean)
    .slice(0, 3)
    .join("\n"),
);
const soulCharCount = computed(() => Array.from(soulDraft.value).length);
const soulOverLimit = computed(() => soulCharCount.value > SOUL_MAX_CHARS);
const soulBlank = computed(() => soulDraft.value.trim().length === 0);
const soulCanSave = computed(
  () => !savingSoul.value && !soulOverLimit.value && !soulBlank.value && soulDraft.value !== soulText.value,
);

const skillView = ref<"list" | "edit">("list");
const skillEditing = ref(false);
const skillLoading = ref(false);
const skillSaving = ref(false);
const skillDeleting = ref(false);
const skillDeleteConfirm = ref(false);
const skillError = ref("");
const skillName = ref("");
const skillDescription = ref("");
const skillContent = ref("");
const nameDraft = ref(props.activeName);
const savingName = ref(false);
const avatarBusy = ref(false);
const clearKeyOpen = ref(false);
const clearingKey = ref(false);
const savedPresets = ref<string[]>([]);
const profiles = ref<Record<string, ProviderProfile>>({});
// 按 preset 做会话内内存缓存：动态拉取的模型列表。
const dynamicModels = ref<Record<string, string[]>>({});
const modelDropdownOpen = ref(false);
const modelFilterActive = ref(false);

const providerOptions = providerPresets;

const isPresetSaved = computed(() => savedPresets.value.includes(presetId.value));
const selectedProviderLabel = computed(
  () => providerPresets.find((item) => item.id === presetId.value)?.label ?? presetId.value,
);
// 已选模型/预设推荐置顶，其余动态模型按字典序排在下方。
const orderedModelOptions = computed<string[]>(() => {
  const option = providerPresets.find((item) => item.id === presetId.value);
  const recommended = option?.models ?? [];
  const dynamic = dynamicModels.value[presetId.value] ?? [];
  const ordered: string[] = [];
  const push = (value: string) => {
    const id = value.trim();
    if (id && !ordered.includes(id)) ordered.push(id);
  };
  const selected = model.value.trim();
  if (selected && (recommended.includes(selected) || dynamic.includes(selected))) push(selected);
  recommended.forEach(push);
  [...dynamic].sort((a, b) => a.localeCompare(b)).forEach(push);
  return ordered;
});
const visibleModelOptions = computed<string[]>(() => {
  const ordered = orderedModelOptions.value;
  const query = model.value.trim().toLowerCase();
  if (!modelFilterActive.value || !query) return ordered;
  return ordered.filter((item) => item.toLowerCase().includes(query));
});

const mode = computed<SettingsMode>(() => props.mode ?? "partner");
const tabSets: Record<SettingsMode, { key: SettingsTab; label: string }[]> = {
  partner: [
    { key: "partner", label: "伙伴" },
    { key: "capability", label: "能力" },
  ],
  system: [
    { key: "model", label: "模型" },
    { key: "general", label: "通用" },
  ],
};
const tabs = computed(() => tabSets[mode.value]);
const drawerTitle = computed(() => (mode.value === "system" ? "系统设置" : "伙伴设置"));
function firstTabFor(target: SettingsMode): SettingsTab {
  return target === "system" ? "model" : "partner";
}
function tabBelongsTo(target: SettingsMode, tab: SettingsTab | undefined): tab is SettingsTab {
  return tab !== undefined && tabSets[target].some((item) => item.key === tab);
}
const activeTab = ref<SettingsTab>(
  tabBelongsTo(mode.value, props.initialTab) ? props.initialTab : firstTabFor(mode.value),
);
const scrollEl = ref<HTMLElement | null>(null);
const hasUpdateBadge = computed(
  () =>
    props.updateStatus.kind === "ready_to_restart" ||
    props.updateStatus.kind === "portable_available",
);

function selectTab(tab: SettingsTab) {
  activeTab.value = tab;
  scrollEl.value?.scrollTo({ top: 0 });
}

watch(
  () => props.open,
  (open, prev) => {
    if (open && !prev) {
      activeTab.value = tabBelongsTo(mode.value, props.initialTab)
        ? props.initialTab
        : firstTabFor(mode.value);
      scrollEl.value?.scrollTo({ top: 0 });
    }
  },
);

watch(mode, (next) => {
  if (!tabBelongsTo(next, activeTab.value)) {
    activeTab.value = firstTabFor(next);
    scrollEl.value?.scrollTo({ top: 0 });
  }
});

// 用量参考（仅「模型」页签拉取，失败静默不影响其他设置）。
const usage = ref<UsageSummary | null>(null);
const usageLoading = ref(false);
const usageClearOpen = ref(false);
const clearingUsage = ref(false);

function formatTokens(value: number): string {
  if (value < 1000) return String(value);
  if (value < 10000) return `${(value / 1000).toFixed(1)} 千`;
  return `${(value / 10000).toFixed(1)} 万`;
}

function usageBucketText(bucket: UsageBucket): string {
  if (bucket.request_count === 0 && bucket.estimated_count === 0) return "暂无记录";
  return `输入 ${formatTokens(bucket.prompt_tokens)} · 输出 ${formatTokens(bucket.completion_tokens)}`;
}

const cacheHitPercent = computed(() => {
  const total = usage.value?.total;
  if (!total || total.cached_tokens <= 0 || total.prompt_tokens <= 0) return 0;
  return Math.round((total.cached_tokens / total.prompt_tokens) * 100);
});

async function loadUsage() {
  usageLoading.value = true;
  try {
    usage.value = await api.usageSummary();
  } catch {
    // 用量卡片失败时静默保持旧数据，不弹错误。
  } finally {
    usageLoading.value = false;
  }
}

function cancelClearUsage() {
  usageClearOpen.value = false;
}

async function confirmClearUsage() {
  if (clearingUsage.value) return;
  clearingUsage.value = true;
  try {
    usage.value = await api.clearUsageSummary();
    usageClearOpen.value = false;
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    clearingUsage.value = false;
  }
}

// 注意：此 watch 必须位于 `const activeTab` 声明之后——immediate 会同步读取 activeTab.value。
watch(
  () => [props.open, activeTab.value],
  ([open, tab]) => {
    if (open && tab === "model") {
      usageClearOpen.value = false;
      void loadUsage();
      void loadProviderProfiles();
    }
  },
  { immediate: true },
);

const activeAgent = computed<AgentMeta>(() => {
  const found = props.presets.find((item) => item.id === props.activeId);
  if (found) return found;
  return {
    id: props.activeId,
    name: props.activeName,
    description: "",
    greeting: "",
    tags: [],
  };
});

watch(
  () => [props.activeId, props.activeName],
  () => {
    nameDraft.value = props.activeName;
  },
);

async function saveName() {
  if (savingName.value) return;
  const next = nameDraft.value.trim();
  if (!next) {
    emit("toast", "名字不能为空。");
    return;
  }
  if (next === props.activeName) return;
  savingName.value = true;
  try {
    const meta = await api.updateAgentName(props.activeId, next);
    nameDraft.value = meta.name;
    emit("agent-updated", meta);
    emit("toast", `名字已改为「${meta.name}」`);
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    savingName.value = false;
  }
}

async function uploadAvatar() {
  if (avatarBusy.value) return;
  avatarBusy.value = true;
  try {
    const meta = await api.pickAndSetAgentAvatar(props.activeId);
    if (meta) {
      emit("agent-updated", meta);
      emit("toast", "头像已更新");
    }
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    avatarBusy.value = false;
  }
}

async function resetAvatar() {
  if (avatarBusy.value) return;
  avatarBusy.value = true;
  try {
    const meta = await api.clearAgentAvatar(props.activeId);
    emit("agent-updated", meta);
    emit("toast", "已恢复默认文字头像");
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    avatarBusy.value = false;
  }
}

function askClearKey() {
  clearKeyOpen.value = true;
}

function cancelClearKey() {
  clearKeyOpen.value = false;
}

async function loadProviderProfiles() {
  try {
    const view = await api.providerProfiles();
    savedPresets.value = view.saved_presets;
    profiles.value = view.profiles;
  } catch {
    // 读不到档案时沿用静态预设，不弹错。
  }
  if (isPresetSaved.value) apiKey.value = "";
  void fetchProviderModels(presetId.value);
}

async function fetchProviderModels(id: string, force = false) {
  if (!savedPresets.value.includes(id)) return;
  if (!force && dynamicModels.value[id]) return;
  const base =
    (presetId.value === id ? baseUrl.value.trim() : "") ||
    profiles.value[id]?.base_url?.trim() ||
    providerPresets.find((item) => item.id === id)?.base_url?.trim() ||
    "";
  if (!base) return;
  try {
    const list = await api.listProviderModels(id, base);
    if (list.length > 0) {
      dynamicModels.value = { ...dynamicModels.value, [id]: list };
    }
  } catch {
    // 失败静默退回静态推荐清单，不阻塞切换。
  }
}

const modelFieldEl = ref<HTMLElement | null>(null);

function expandModelDropdown() {
  modelFilterActive.value = false;
  modelDropdownOpen.value = visibleModelOptions.value.length > 0;
}

function onModelInput() {
  modelFilterActive.value = true;
  modelDropdownOpen.value = visibleModelOptions.value.length > 0;
}

function closeModelDropdown() {
  modelDropdownOpen.value = false;
  modelFilterActive.value = false;
}

function toggleModelDropdown() {
  if (modelDropdownOpen.value) {
    closeModelDropdown();
    return;
  }
  expandModelDropdown();
}

function onModelEsc(event: KeyboardEvent) {
  if (!modelDropdownOpen.value) return;
  event.preventDefault();
  event.stopPropagation();
  closeModelDropdown();
}

function onModelFieldFocusOut(event: FocusEvent) {
  const next = event.relatedTarget as Node | null;
  if (!next || !modelFieldEl.value?.contains(next)) closeModelDropdown();
}

function selectModel(id: string) {
  model.value = id;
  closeModelDropdown();
}

async function confirmClearKey() {
  if (clearingKey.value) return;
  clearingKey.value = true;
  try {
    const result = await api.clearProviderApiKey(presetId.value);
    savedPresets.value = result.saved_presets;
    apiKey.value = "";
    clearKeyOpen.value = false;
    connectError.value = "";
    connectOk.value = "";
    if (result.all_cleared) {
      emit("key-cleared");
    } else {
      emit("toast", `已清除「${selectedProviderLabel.value}」的本地密钥`);
    }
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    clearingKey.value = false;
  }
}

async function loadPolicy() {
  if (!props.activeId) return;
  policyLoading.value = true;
  try {
    const [view, skills] = await Promise.all([
      api.getAgentPolicy(props.activeId),
      api.listAvailableSkills(),
    ]);
    applyPolicyView(view);
    availableSkills.value = skills;
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    policyLoading.value = false;
  }
}

function applyPolicyView(view: {
  scope: PermissionScope;
  workspace_path: string;
  enabled_skills: string[];
  has_custom_approvals: boolean;
}) {
  scope.value = view.scope;
  workspacePath.value = view.workspace_path;
  enabledSkills.value = [...view.enabled_skills];
  hasCustomApprovals.value = view.has_custom_approvals;
}

async function resetPolicyDefaults() {
  if (resettingPolicy.value) return;
  resettingPolicy.value = true;
  try {
    const view = await api.resetAgentPolicyDefaults(props.activeId);
    applyPolicyView(view);
    emit("toast", "已恢复默认审批，修改和删除前会重新请你确认");
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    resettingPolicy.value = false;
  }
}

function skillEnabled(name: string): boolean {
  return enabledSkills.value.includes(name);
}

async function toggleSkill(name: string) {
  if (savingSkills.value) return;
  savingSkills.value = true;
  const next = skillEnabled(name)
    ? enabledSkills.value.filter((item) => item !== name)
    : [...enabledSkills.value, name];
  try {
    const view = await api.setAgentSkills(props.activeId, next);
    applyPolicyView(view);
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    savingSkills.value = false;
  }
}

async function openSkillsDir() {
  try {
    await api.openSkillsDir();
    emit("toast", "已打开技能目录");
  } catch (err) {
    emit("toast", errorText(err));
  }
}

function resetSkillEditor() {
  skillName.value = "";
  skillDescription.value = "";
  skillContent.value = "";
  skillError.value = "";
  skillDeleteConfirm.value = false;
}

function startNewSkill() {
  skillEditing.value = false;
  resetSkillEditor();
  skillView.value = "edit";
}

async function openSkill(skill: SkillMeta) {
  if (skillLoading.value) return;
  skillEditing.value = true;
  resetSkillEditor();
  skillView.value = "edit";
  skillLoading.value = true;
  try {
    const detail: SkillDetail = await api.getSkillDetail(skill.name);
    skillName.value = detail.name;
    skillDescription.value = detail.description;
    skillContent.value = detail.content;
  } catch (err) {
    skillView.value = "list";
    emit("toast", errorText(err));
  } finally {
    skillLoading.value = false;
  }
}

function backToSkills() {
  if (skillSaving.value || skillDeleting.value) return;
  resetSkillEditor();
  skillView.value = "list";
}

async function saveSkill() {
  if (skillSaving.value || skillLoading.value) return;
  const name = skillName.value.trim();
  const description = skillDescription.value.trim();
  const content = skillContent.value.trim();
  if (!name) {
    skillError.value = "请填写技能名称。";
    return;
  }
  if (Array.from(name).length > SKILL_NAME_MAX_CHARS) {
    skillError.value = `技能名称最多 ${SKILL_NAME_MAX_CHARS} 个字。`;
    return;
  }
  if (!description) {
    skillError.value = "请填写一句话说明。";
    return;
  }
  if (Array.from(description).length > SKILL_DESCRIPTION_MAX_CHARS) {
    skillError.value = `一句话说明最多 ${SKILL_DESCRIPTION_MAX_CHARS} 个字。`;
    return;
  }
  if (!content) {
    skillError.value = "请填写技能步骤。";
    return;
  }
  if (Array.from(content).length > SKILL_CONTENT_MAX_CHARS) {
    skillError.value = `技能步骤最多 ${SKILL_CONTENT_MAX_CHARS} 个字。`;
    return;
  }
  skillSaving.value = true;
  skillError.value = "";
  try {
    const meta = await api.saveSkillManual(props.activeId, name, description, content);
    await loadPolicy();
    resetSkillEditor();
    skillView.value = "list";
    emit("toast", `已保存并启用技能「${meta.name}」`);
  } catch (err) {
    skillError.value = errorText(err);
  } finally {
    skillSaving.value = false;
  }
}

async function deleteSkill() {
  if (skillDeleting.value || skillSaving.value || !skillEditing.value) return;
  const name = skillName.value;
  skillDeleting.value = true;
  skillError.value = "";
  try {
    await api.deleteSkillManual(props.activeId, name);
    await loadPolicy();
    resetSkillEditor();
    skillView.value = "list";
    emit("toast", `已删除技能「${name}」，可从回收站恢复`);
  } catch (err) {
    skillError.value = errorText(err);
  } finally {
    skillDeleting.value = false;
  }
}

async function applyScope(next: PermissionScope) {
  scopeSaving.value = true;
  try {
    const view = await api.setAgentScope(props.activeId, next);
    applyPolicyView(view);
    emit(
      "toast",
      next === "global"
        ? `「${props.activeName}」现在可以查看电脑上的文件了`
        : `「${props.activeName}」已回到专属空间`,
    );
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    scopeSaving.value = false;
  }
}

function chooseScope(next: PermissionScope) {
  if (scopeSaving.value || policyLoading.value || next === scope.value) return;
  if (next === "global") {
    confirmChecked.value = false;
    confirmOpen.value = true;
    return;
  }
  void applyScope("workspace");
}

function cancelGlobal() {
  confirmOpen.value = false;
  confirmChecked.value = false;
}

async function confirmGlobal() {
  if (!confirmChecked.value || scopeSaving.value) return;
  cancelGlobal();
  await applyScope("global");
}

async function openWorkspace() {
  try {
    await api.openAgentWorkspace(props.activeId);
    emit("toast", "已打开专属空间");
  } catch (err) {
    emit("toast", errorText(err));
  }
}

watch(
  () => [props.open, props.activeId],
  () => {
    if (props.open) {
      void loadPolicy();
      void loadSoulTemplates();
      void loadSoul();
    }
  },
  { immediate: true },
);

watch(
  () => props.open,
  (value) => {
    if (!value) {
      cancelGlobal();
      cancelTemplate();
      soulExpanded.value = false;
      soulDraft.value = soulText.value;
      if (skillView.value === "edit" && !skillSaving.value && !skillDeleting.value) {
        resetSkillEditor();
        skillView.value = "list";
      }
    }
  },
);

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
  const option = providerPresets.find((p) => p.id === id);
  const profile = profiles.value[id];
  const savedBase = profile?.base_url?.trim();
  const savedModel = profile?.model?.trim();
  baseUrl.value = savedBase || option?.base_url || "";
  model.value = savedModel || option?.model || "";
  apiKey.value = "";
  connectError.value = "";
  connectOk.value = "";
  closeModelDropdown();
  void fetchProviderModels(id);
});

function chooseAgent(agent: AgentMeta) {
  emit("switch-agent", agent.id);
}

async function loadSoulTemplates() {
  try {
    soulTemplates.value = await api.listSoulTemplates();
  } catch (err) {
    emit("toast", errorText(err));
  }
}

async function loadSoul() {
  if (!props.activeId) return;
  try {
    soulText.value = await api.readAgentSoul(props.activeId);
    soulDraft.value = soulText.value;
  } catch (err) {
    soulText.value = "";
    soulDraft.value = "";
    emit("toast", errorText(err));
  }
}

function toggleSoulEditor() {
  if (soulExpanded.value) {
    soulDraft.value = soulText.value;
    soulExpanded.value = false;
    return;
  }
  soulDraft.value = soulText.value;
  soulExpanded.value = true;
}

function cancelSoulEdit() {
  soulDraft.value = soulText.value;
  soulExpanded.value = false;
}

async function saveSoul() {
  if (savingSoul.value || soulOverLimit.value || soulBlank.value) return;
  savingSoul.value = true;
  try {
    const saved = await api.saveAgentSoul(props.activeId, soulDraft.value);
    soulText.value = saved;
    soulDraft.value = saved;
    soulExpanded.value = false;
    emit("toast", "人设已保存");
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    savingSoul.value = false;
  }
}

function chooseTemplate(template: SoulTemplate) {
  if (applyingSoul.value) return;
  if (soulText.value.trim()) {
    pendingTemplate.value = template;
    return;
  }
  void applyTemplate(template);
}

function cancelTemplate() {
  pendingTemplate.value = null;
}

async function applyTemplate(template: SoulTemplate) {
  if (applyingSoul.value) return;
  applyingSoul.value = true;
  try {
    await api.applySoulTemplate(props.activeId, template.id);
    soulText.value = await api.readAgentSoul(props.activeId);
    soulDraft.value = soulText.value;
    pendingTemplate.value = null;
    emit("toast", `已套用「${template.name}」人设模板`);
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    applyingSoul.value = false;
  }
}

async function confirmTemplate() {
  if (!pendingTemplate.value || applyingSoul.value) return;
  await applyTemplate(pendingTemplate.value);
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
  if (!isPresetSaved.value && !apiKey.value.trim()) {
    connectError.value = "请填写访问密钥后再测试连接。";
    return;
  }
  connecting.value = true;
  try {
    const saved = await api.testAndSaveProvider({
      preset: presetId.value,
      base_url: baseUrl.value.trim(),
      model: model.value.trim(),
      // 已存密钥的服务商传空串，由后端从本机凭据管理器复用，界面不回传密钥。
      api_key: isPresetSaved.value ? "" : apiKey.value.trim(),
      reasoning_effort: effort.value,
    });
    apiKey.value = "";
    baseUrl.value = saved.base_url;
    model.value = saved.model;
    if (!savedPresets.value.includes(saved.preset)) {
      savedPresets.value = [...savedPresets.value, saved.preset];
    }
    profiles.value = {
      ...profiles.value,
      [saved.preset]: { base_url: saved.base_url, model: saved.model },
    };
    closeModelDropdown();
    void fetchProviderModels(saved.preset, true);
    connectOk.value = "连接成功，新的模型设置已保存。";
    emit("preferences-updated", {
      reasoning_effort: saved.reasoning_effort,
      notifications: { ...notify },
      provider: saved,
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

const currentVersion = ref("");
const checkingUpdate = ref(false);
const installingUpdate = ref(false);

async function loadVersion() {
  if (currentVersion.value) return;
  try {
    currentVersion.value = await getVersion();
  } catch {
    // 读不到版本号时只显示「当前版本」文字，不影响检查更新。
  }
}

watch(
  () => props.open,
  (open) => {
    if (open) void loadVersion();
  },
  { immediate: true },
);

const updateChecking = computed(
  () => checkingUpdate.value || props.updateStatus.kind === "checking",
);
const updateBusy = computed(
  () =>
    updateChecking.value ||
    props.updateStatus.kind === "downloading" ||
    props.updateStatus.kind === "ready_to_restart",
);

async function checkUpdate() {
  if (checkingUpdate.value) return;
  checkingUpdate.value = true;
  try {
    await api.checkForUpdate();
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    checkingUpdate.value = false;
  }
}

async function restartAndUpdate() {
  if (installingUpdate.value) return;
  installingUpdate.value = true;
  try {
    await api.installReadyUpdate();
  } catch (err) {
    emit("toast", errorText(err));
    installingUpdate.value = false;
  }
}

async function openRelease(url: string) {
  try {
    await api.openReleasePage(url);
  } catch (err) {
    emit("toast", errorText(err));
  }
}

const notifyRows: { key: keyof NotificationsConfig; label: string; hint: string }[] = [
  { key: "sound_enabled", label: "提示音", hint: "收到回复时播放提示音" },
  { key: "flash_enabled", label: "闪烁提醒", hint: "任务栏或托盘图标闪一闪" },
];
</script>

<template>
  <div
    class="fixed inset-0 z-30 bg-black/20 transition-opacity duration-200"
    :class="open ? 'opacity-100' : 'pointer-events-none opacity-0'"
    @click="emit('close')"
  ></div>

  <aside
    class="fixed top-0 right-0 bottom-0 z-40 flex w-[360px] max-w-[92vw] flex-col bg-white shadow-[-8px_0_24px_rgba(16,24,40,0.08)] transition-transform duration-200 ease-out"
    :class="open ? 'translate-x-0' : 'pointer-events-none translate-x-full'"
    aria-label="设置"
  >
    <div class="flex h-[52px] shrink-0 items-center justify-between border-b border-line px-4">
      <span class="text-[14px] font-semibold text-ink">{{ drawerTitle }}</span>
      <button
        type="button"
        class="flex h-8 w-8 items-center justify-center rounded-[var(--radius-sm)] text-[18px] leading-none text-muted hover:bg-canvas hover:text-ink"
        aria-label="关闭设置"
        @click="emit('close')"
      >
        ×
      </button>
    </div>

    <div class="shrink-0 border-b border-line px-4 py-2">
      <div
        class="grid grid-cols-2 gap-1 rounded-[var(--radius-sm)] bg-canvas p-1"
        role="tablist"
        aria-label="设置分类"
      >
        <button
          v-for="tab in tabs"
          :key="tab.key"
          type="button"
          role="tab"
          :aria-selected="activeTab === tab.key"
          class="relative rounded-[var(--radius-sm)] py-1.5 text-[12px] transition-colors"
          :class="
            activeTab === tab.key
              ? 'bg-white font-medium text-ink shadow-[0_1px_2px_rgba(16,24,40,0.08)]'
              : 'text-muted hover:text-ink'
          "
          @click="selectTab(tab.key)"
        >
          {{ tab.label }}
          <span
            v-if="tab.key === 'general' && hasUpdateBadge"
            class="absolute right-1.5 top-1.5 h-[6px] w-[6px] rounded-full bg-[#22C55E]"
            aria-hidden="true"
          ></span>
        </button>
      </div>
    </div>

    <div ref="scrollEl" class="scroll-thin flex-1 space-y-6 overflow-x-hidden overflow-y-auto px-4 py-4">
      <template v-if="activeTab === 'partner'">
        <section v-if="presets.length > 1">
          <h2 class="mb-2 text-[12px] font-medium text-muted">切换伙伴</h2>
          <div class="space-y-2">
            <button
              v-for="agent in presets"
              :key="agent.id"
              type="button"
              class="flex w-full items-center gap-3 rounded-[var(--radius-lg)] border px-3 py-2.5 text-left transition-colors"
              :class="
                agent.id === activeId
                  ? 'border-accent bg-canvas'
                  : 'border-line bg-white hover:bg-canvas'
              "
              @click="chooseAgent(agent)"
            >
              <AgentAvatar :agent="agent" size="lg" />
              <span class="min-w-0 flex-1">
                <span class="flex items-center gap-1.5">
                  <span class="text-[13px] font-medium text-ink">{{ agent.name }}</span>
                  <span
                    v-if="agent.id === activeId"
                    class="rounded-[var(--radius-xs)] bg-accent px-1.5 py-0.5 text-[10px] text-white"
                    >当前</span
                  >
                </span>
                <span class="mt-0.5 block truncate text-[11px] text-muted">{{ agent.description }}</span>
              </span>
            </button>
          </div>
        </section>
        <section>
          <h2 class="mb-2 text-[12px] font-medium text-muted">伙伴</h2>
          <div class="rounded-[var(--radius-lg)] border border-line bg-white p-3">
            <div class="flex items-center gap-3">
              <button
                type="button"
                class="shrink-0 rounded-full outline-none disabled:opacity-60"
                :disabled="avatarBusy"
                title="点击上传自定义头像"
                aria-label="上传自定义头像"
                @click="uploadAvatar"
              >
                <AgentAvatar :agent="activeAgent" size="xl" clickable />
              </button>
              <div class="min-w-0 flex-1">
                <p class="text-[12px] font-medium text-ink">头像</p>
                <p class="mt-0.5 text-[11px] leading-relaxed text-muted">
                  点击头像上传一张图片，会自动裁成圆形显示。
                </p>
                <button
                  v-if="activeAgent.avatar"
                  type="button"
                  class="mt-1.5 text-[11px] font-medium text-accent hover:underline disabled:opacity-60"
                  :disabled="avatarBusy"
                  @click="resetAvatar"
                >
                  恢复默认文字头像
                </button>
              </div>
            </div>

            <div class="mt-3 border-t border-line pt-3">
              <label class="mb-1 block text-[11px] text-muted" for="drawer-agent-name">
                伙伴名字
              </label>
              <div class="flex gap-2">
                <input
                  id="drawer-agent-name"
                  v-model="nameDraft"
                  type="text"
                  autocomplete="off"
                  maxlength="20"
                  placeholder="给你的伙伴起个名字"
                  class="min-w-0 flex-1 rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-1.5 text-[12px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
                  :disabled="savingName"
                  @keydown.enter.prevent="saveName"
                />
                <button
                  type="button"
                  class="shrink-0 rounded-[var(--radius-sm)] border border-line bg-white px-3 py-1.5 text-[12px] font-medium text-ink transition-colors hover:bg-canvas disabled:opacity-60"
                  :disabled="savingName"
                  @click="saveName"
                >
                  保存
                </button>
              </div>
            </div>
          </div>
        </section>
        <section>
          <h2 class="mb-2 text-[12px] font-medium text-muted">人设</h2>
          <div class="rounded-[var(--radius-lg)] border border-line bg-white p-3">
            <p class="text-[11px] leading-relaxed text-muted">
              你可以随时查看和微调当前人设，也可以套用初始模板重新开始。
            </p>
            <div v-if="!soulExpanded" class="mt-2">
              <p
                v-if="soulPreview"
                class="rounded-[var(--radius-sm)] border border-line bg-canvas px-2.5 py-2 text-[11px] leading-relaxed whitespace-pre-wrap text-muted"
              >
                {{ soulPreview }}
              </p>
              <p v-else class="text-[11px] leading-relaxed text-muted">还没有人设内容。</p>
              <button
                type="button"
                class="mt-2 rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-1.5 text-[12px] font-medium text-ink transition-colors hover:bg-canvas"
                @click="toggleSoulEditor"
              >
                查看与微调
              </button>
            </div>
            <div v-else class="mt-2">
              <textarea
                v-model="soulDraft"
                rows="8"
                spellcheck="false"
                class="scroll-thin w-full resize-y rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-2 font-mono text-[11px] leading-[18px] text-ink outline-none focus:border-accent"
                :disabled="savingSoul"
              ></textarea>
              <div class="mt-1.5 flex items-center justify-between gap-2">
                <span
                  class="text-[11px]"
                  :class="soulOverLimit ? 'font-medium text-[#B91C1C]' : 'text-muted'"
                >
                  {{ soulCharCount }} / {{ SOUL_MAX_CHARS }} 字
                </span>
                <div class="flex items-center gap-1.5">
                  <button
                    type="button"
                    class="rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-1 text-[11px] text-ink transition-colors hover:bg-canvas disabled:opacity-50"
                    :disabled="savingSoul"
                    @click="cancelSoulEdit"
                  >
                    取消
                  </button>
                  <button
                    type="button"
                    class="rounded-[var(--radius-sm)] bg-accent px-3 py-1 text-[11px] font-medium text-white transition-opacity hover:opacity-90 disabled:opacity-40"
                    :disabled="!soulCanSave"
                    @click="saveSoul"
                  >
                    保存
                  </button>
                </div>
              </div>
              <p v-if="soulOverLimit" class="mt-1 text-[11px] leading-relaxed text-[#B91C1C]">
                超过 3000 字上限了，精简一下再保存；具体流程可以沉淀到技能里。
              </p>
            </div>
            <div class="mt-3 border-t border-line pt-2.5">
              <p class="text-[11px] leading-relaxed text-muted">
                套用初始模板会替换「{{ activeName }}」当前的人设。
              </p>
              <div class="mt-2 grid grid-cols-2 gap-2">
                <button
                  v-for="template in soulTemplates"
                  :key="template.id"
                  type="button"
                  class="rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-1.5 text-[12px] font-medium text-ink transition-colors hover:bg-canvas disabled:opacity-60"
                  :disabled="applyingSoul"
                  :title="template.description"
                  @click="chooseTemplate(template)"
                >
                  {{ template.name }}
                </button>
              </div>
            </div>
          </div>
        </section>
        <MemoryDrawer
          :active="open"
          :agent-id="activeId"
          :agent-name="activeName"
          @toast="emit('toast', $event)"
        />
      </template>

      <template v-else-if="activeTab === 'capability'">
        <section>
          <h2 class="mb-2 text-[12px] font-medium text-muted">文件权限</h2>
          <div class="rounded-[var(--radius-lg)] border border-line bg-white p-3">
            <div class="grid grid-cols-2 gap-1 rounded-[var(--radius-sm)] bg-canvas p-1">
              <button
                type="button"
                class="rounded-[var(--radius-sm)] py-1.5 text-[12px] transition-colors"
                :class="
                  scope === 'workspace'
                    ? 'bg-white font-medium text-ink shadow-[0_1px_2px_rgba(16,24,40,0.08)]'
                    : 'text-muted hover:text-ink'
                "
                :disabled="scopeSaving || policyLoading"
                @click="chooseScope('workspace')"
              >
                当前空间
              </button>
              <button
                type="button"
                class="rounded-[var(--radius-sm)] py-1.5 text-[12px] transition-colors"
                :class="
                  scope === 'global'
                    ? 'bg-white font-medium text-ink shadow-[0_1px_2px_rgba(16,24,40,0.08)]'
                    : 'text-muted hover:text-ink'
                "
                :disabled="scopeSaving || policyLoading"
                @click="chooseScope('global')"
              >
                全局可见
              </button>
            </div>
            <p class="mt-2 text-[11px] leading-relaxed text-muted">
              {{
                scope === "workspace"
                  ? "只能动专属空间里的文件，想看别处先切到「全局可见」。"
                  : "可以读取电脑上的文件，修改或删除前仍会逐次确认。"
              }}
            </p>
            <p v-if="workspacePath" class="mt-1 truncate text-[11px] text-muted" :title="workspacePath">
              {{ workspacePath }}
            </p>
            <button
              type="button"
              class="mt-2.5 flex h-8 w-full items-center justify-center rounded-[var(--radius-sm)] border border-line bg-white text-[12px] font-medium text-ink transition-colors hover:bg-canvas"
              :disabled="policyLoading"
              @click="openWorkspace"
            >
              打开专属空间
            </button>
          </div>
          <div
            v-if="hasCustomApprovals"
            class="mt-2 flex items-center gap-2 rounded-[var(--radius-md)] border border-line bg-canvas px-3 py-2"
          >
            <p class="min-w-0 flex-1 text-[11px] leading-relaxed text-muted">
              有些操作已设为「总是允许」，不再逐次确认。
            </p>
            <button
              type="button"
              class="shrink-0 rounded-[var(--radius-sm)] border border-line bg-white px-2 py-1 text-[11px] text-ink transition-colors hover:bg-canvas disabled:opacity-60"
              :disabled="resettingPolicy"
              @click="resetPolicyDefaults"
            >
              恢复默认审批
            </button>
          </div>
        </section>
        <section>
          <div class="mb-2 flex items-center justify-between">
            <h2 class="text-[12px] font-medium text-muted">技能</h2>
            <button
              v-if="skillView === 'list'"
              type="button"
              class="rounded-[var(--radius-sm)] border border-line bg-white px-2 py-1 text-[11px] font-medium text-ink transition-colors hover:bg-canvas"
              @click="startNewSkill"
            >
              + 新建
            </button>
          </div>
          <div class="rounded-[var(--radius-lg)] border border-line bg-white p-3">
            <template v-if="skillView === 'list'">
              <p v-if="availableSkills.length === 0" class="text-[11px] leading-relaxed text-muted">
                还没有技能。聊顺一套固定流程后可以让伙伴帮你沉淀，或点右上角新建。
              </p>
              <div v-else class="space-y-2">
                <div
                  v-for="skill in availableSkills"
                  :key="skill.name"
                  class="flex items-start gap-2 text-[12px] leading-relaxed"
                >
                  <input
                    type="checkbox"
                    class="mt-0.5 h-3.5 w-3.5 shrink-0 accent-[#18181b]"
                    :checked="skillEnabled(skill.name)"
                    :disabled="savingSkills"
                    :aria-label="`启用技能 ${skill.name}`"
                    @change="toggleSkill(skill.name)"
                  />
                  <div class="min-w-0 flex-1">
                    <p class="break-all font-medium text-ink">{{ skill.name }}</p>
                    <p
                      v-if="skill.description"
                      class="text-[11px] text-muted skill-desc"
                      :title="skill.description"
                    >
                      {{ skill.description }}
                    </p>
                  </div>
                  <button
                    type="button"
                    class="shrink-0 rounded-[var(--radius-xs)] px-1.5 py-0.5 text-[11px] text-muted transition-colors hover:bg-canvas hover:text-ink"
                    @click="openSkill(skill)"
                  >
                    查看
                  </button>
                </div>
              </div>
              <button
                type="button"
                class="mt-2.5 flex h-8 w-full items-center justify-center rounded-[var(--radius-sm)] border border-line bg-white text-[12px] font-medium text-ink transition-colors hover:bg-canvas"
                @click="openSkillsDir"
              >
                打开技能目录
              </button>
            </template>
            <template v-else>
              <button
                type="button"
                class="mb-2 text-[11px] font-medium text-muted transition-colors hover:text-ink disabled:opacity-50"
                :disabled="skillSaving || skillDeleting"
                @click="backToSkills"
              >
                ← 返回列表
              </button>
              <p v-if="skillLoading" class="py-4 text-center text-[11px] text-muted">正在读取…</p>
              <template v-else>
                <label class="mb-1 block text-[11px] text-muted" for="drawer-skill-name">
                  技能名称
                </label>
                <input
                  id="drawer-skill-name"
                  v-model="skillName"
                  type="text"
                  autocomplete="off"
                  :maxlength="SKILL_NAME_MAX_CHARS"
                  :readonly="skillEditing"
                  :class="
                    skillEditing
                      ? 'bg-canvas text-muted'
                      : 'bg-white text-ink focus:border-accent'
                  "
                  placeholder="给技能起个简短明确的名字"
                  class="mb-2 w-full rounded-[var(--radius-sm)] border border-line px-2.5 py-1.5 text-[12px] outline-none placeholder:text-muted/60"
                  :disabled="skillSaving || skillDeleting"
                />
                <label class="mb-1 block text-[11px] text-muted" for="drawer-skill-description">
                  一句话说明
                </label>
                <input
                  id="drawer-skill-description"
                  v-model="skillDescription"
                  type="text"
                  autocomplete="off"
                  :maxlength="SKILL_DESCRIPTION_MAX_CHARS"
                  placeholder="这个技能用来做什么、什么时候用"
                  class="mb-2 w-full rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-1.5 text-[12px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
                  :disabled="skillSaving || skillDeleting"
                />
                <label class="mb-1 block text-[11px] text-muted" for="drawer-skill-content">
                  技能步骤
                </label>
                <textarea
                  id="drawer-skill-content"
                  v-model="skillContent"
                  rows="10"
                  spellcheck="false"
                  placeholder="写清楚每一步怎么做"
                  class="scroll-thin w-full resize-y rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-2 text-[12px] leading-relaxed text-ink outline-none placeholder:text-muted/60 focus:border-accent"
                  :disabled="skillSaving || skillDeleting"
                ></textarea>
                <p v-if="skillError" class="mt-1.5 text-[11px] leading-relaxed text-[#B91C1C]">
                  {{ skillError }}
                </p>
                <div class="mt-2.5 flex items-center justify-end gap-1.5">
                  <button
                    v-if="skillEditing"
                    type="button"
                    class="mr-auto rounded-[var(--radius-sm)] border border-[#FCA5A5] bg-white px-2.5 py-1.5 text-[12px] text-[#B91C1C] transition-colors hover:bg-[#FEF2F2] disabled:opacity-50"
                    :disabled="skillSaving || skillDeleting"
                    @click="skillDeleteConfirm = true"
                  >
                    删除
                  </button>
                  <button
                    type="button"
                    class="rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-1.5 text-[12px] text-ink transition-colors hover:bg-canvas disabled:opacity-50"
                    :disabled="skillSaving || skillDeleting"
                    @click="backToSkills"
                  >
                    取消
                  </button>
                  <button
                    type="button"
                    class="rounded-[var(--radius-sm)] bg-accent px-3 py-1.5 text-[12px] font-medium text-white transition-opacity hover:opacity-90 disabled:opacity-40"
                    :disabled="skillSaving || skillDeleting"
                    @click="saveSkill"
                  >
                    保存
                  </button>
                </div>
                <div
                  v-if="skillDeleteConfirm"
                  class="mt-2 rounded-[var(--radius-sm)] border border-[#FCA5A5] bg-[#FEF2F2] px-2.5 py-2"
                >
                  <p class="text-[11px] leading-relaxed text-[#991B1B]">
                    删除技能将移入回收站，确认删除？
                  </p>
                  <div class="mt-1.5 flex justify-end gap-1.5">
                    <button
                      type="button"
                      class="rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-1 text-[11px] text-ink transition-colors hover:bg-canvas disabled:opacity-50"
                      :disabled="skillDeleting"
                      @click="skillDeleteConfirm = false"
                    >
                      取消
                    </button>
                    <button
                      type="button"
                      class="rounded-[var(--radius-sm)] bg-[#B91C1C] px-2.5 py-1 text-[11px] font-medium text-white transition-opacity hover:opacity-90 disabled:opacity-40"
                      :disabled="skillDeleting"
                      @click="deleteSkill"
                    >
                      确认删除
                    </button>
                  </div>
                </div>
              </template>
            </template>
          </div>
        </section>
      </template>

      <template v-else-if="activeTab === 'model'">
        <section>
          <h2 class="mb-2 text-[12px] font-medium text-muted">模型连接</h2>
          <div class="rounded-[var(--radius-lg)] border border-line bg-white p-3">
            <label class="mb-1 block text-[11px] text-muted" for="drawer-preset">服务商</label>
            <select
              id="drawer-preset"
              v-model="presetId"
              class="mb-2 w-full rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-1.5 text-[12px] text-ink outline-none focus:border-accent"
              :disabled="connecting"
            >
              <option v-for="item in providerOptions" :key="item.id" :value="item.id">
                {{ item.label }}{{ savedPresets.includes(item.id) ? "（已连接）" : "" }}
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
              class="mb-2 w-full rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-1.5 text-[12px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
              :disabled="connecting"
            />

            <label class="mb-1 block text-[11px] text-muted" for="drawer-model">模型名称</label>
            <div ref="modelFieldEl" class="relative mb-2" @focusout="onModelFieldFocusOut">
              <input
                id="drawer-model"
                v-model="model"
                type="text"
                autocomplete="off"
                spellcheck="false"
                placeholder="例如 deepseek-flash"
                class="w-full rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-1.5 pr-8 text-[12px] text-ink outline-none placeholder:text-muted/60 focus:border-accent"
                :disabled="connecting"
                @focus="expandModelDropdown"
                @input="onModelInput"
                @keydown.esc="onModelEsc"
              />
              <button
                type="button"
                class="absolute top-1/2 right-1 flex h-6 w-6 -translate-y-1/2 items-center justify-center rounded-[var(--radius-xs)] text-muted transition-colors hover:text-ink disabled:opacity-60"
                aria-label="展开模型列表"
                :disabled="connecting"
                @mousedown.prevent
                @click="toggleModelDropdown"
              >
                <span
                  class="text-[9px] leading-none transition-transform"
                  :class="modelDropdownOpen ? 'rotate-180' : ''"
                  >▼</span
                >
              </button>
              <div
                v-if="modelDropdownOpen && visibleModelOptions.length > 0"
                class="scroll-thin absolute top-full right-0 left-0 z-20 mt-1 max-h-[220px] overflow-x-hidden overflow-y-auto rounded-[var(--radius-sm)] border border-line bg-white py-1 shadow-[0_8px_24px_rgba(16,24,40,0.12)]"
                role="listbox"
                aria-label="模型列表"
              >
                <button
                  v-for="item in visibleModelOptions"
                  :key="item"
                  type="button"
                  role="option"
                  :aria-selected="item === model.trim()"
                  class="flex w-full items-center justify-between gap-2 px-2.5 py-1.5 text-left text-[12px] transition-colors"
                  :class="
                    item === model.trim()
                      ? 'bg-canvas font-medium text-accent'
                      : 'text-ink hover:bg-canvas'
                  "
                  @mousedown.prevent
                  @click="selectModel(item)"
                >
                  <span class="min-w-0 flex-1 truncate">{{ item }}</span>
                  <span
                    v-if="item === model.trim()"
                    class="shrink-0 text-[11px] font-semibold text-accent"
                    >✓</span
                  >
                </button>
              </div>
            </div>

            <label class="mb-1 block text-[11px] text-muted" for="drawer-api-key">访问密钥</label>
            <input
              id="drawer-api-key"
              v-model="apiKey"
              type="password"
              autocomplete="off"
              :placeholder="isPresetSaved ? '已保存本地密钥，无需重填' : '重新连接时填写'"
              class="mb-2.5 w-full rounded-[var(--radius-sm)] border px-2.5 py-1.5 text-[12px] outline-none placeholder:text-muted/60 focus:border-accent"
              :class="
                isPresetSaved
                  ? 'bg-canvas text-muted cursor-not-allowed border-line'
                  : 'bg-white text-ink border-line'
              "
              :disabled="connecting || isPresetSaved"
            />

            <p
              v-if="connectError"
              class="mb-2 rounded-[var(--radius-sm)] bg-[#FEF2F2] px-2.5 py-1.5 text-[11px] leading-relaxed text-[#B91C1C]"
            >
              {{ connectError }}
            </p>
            <p
              v-if="connectOk"
              class="mb-2 rounded-[var(--radius-sm)] bg-[#ECFDF5] px-2.5 py-1.5 text-[11px] leading-relaxed text-[#047857]"
            >
              {{ connectOk }}
            </p>

            <button
              type="button"
              class="flex h-8 w-full items-center justify-center gap-1.5 rounded-[var(--radius-sm)] bg-accent text-[12px] font-medium text-white transition-opacity hover:opacity-90 disabled:opacity-60"
              :disabled="connecting"
              @click="connectProvider"
            >
              <span
                v-if="connecting"
                class="h-3 w-3 animate-spin rounded-full border-2 border-white/40 border-t-white"
              ></span>
              {{ connecting ? "正在测试…" : "测试并保存" }}
            </button>

            <button
              v-if="isPresetSaved"
              type="button"
              class="mt-2 flex h-8 w-full items-center justify-center rounded-[var(--radius-sm)] border border-line bg-white text-[12px] font-medium text-[#B91C1C] transition-colors hover:bg-canvas disabled:opacity-60"
              :disabled="connecting"
              @click="askClearKey"
            >
              清除当前密钥
            </button>

          </div>
        </section>
        <section>
          <h2 class="mb-2 text-[12px] font-medium text-muted">思考深度</h2>
          <div class="rounded-[var(--radius-lg)] border border-line bg-white p-3">
            <div class="grid grid-cols-4 gap-1 rounded-[var(--radius-sm)] bg-canvas p-1">
              <button
                v-for="item in efforts"
                :key="item.value"
                type="button"
                class="rounded-[var(--radius-sm)] py-1.5 text-[12px] transition-colors"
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
        </section>
        <section>
          <div class="mb-2 flex items-center justify-between">
            <h2 class="text-[12px] font-medium text-muted">用量参考</h2>
            <button
              v-if="usage && (usage.total.request_count > 0 || usage.total.estimated_count > 0)"
              type="button"
              class="shrink-0 rounded-[var(--radius-sm)] border border-line bg-white px-2 py-1 text-[11px] font-medium text-ink transition-colors hover:bg-canvas disabled:opacity-60"
              :disabled="clearingUsage"
              @click="usageClearOpen = !usageClearOpen"
            >
              清零
            </button>
          </div>
          <div class="rounded-[var(--radius-lg)] border border-line bg-white p-3">
            <p v-if="usageLoading && !usage" class="text-[11px] text-muted">加载中…</p>
            <template v-else-if="usage">
              <div class="space-y-1.5">
                <div
                  v-for="row in [
                    { label: '今日', bucket: usage.today },
                    { label: '近 7 天', bucket: usage.last_7_days },
                    { label: '累计', bucket: usage.total },
                  ]"
                  :key="row.label"
                  class="flex items-center justify-between gap-2"
                >
                  <span class="shrink-0 text-[12px] text-ink">{{ row.label }}</span>
                  <span class="truncate text-[12px] text-muted" :title="usageBucketText(row.bucket)">
                    {{ usageBucketText(row.bucket) }}
                  </span>
                </div>
              </div>
              <p
                v-if="usage.total.cached_tokens > 0 && usage.total.prompt_tokens > 0"
                class="mt-2 text-[11px] leading-relaxed text-muted"
              >
                累计缓存命中 {{ cacheHitPercent }}%（复用前缀可省额度）
              </p>
              <p v-if="usage.total.estimated_count > 0" class="mt-1 text-[11px] leading-relaxed text-muted">
                部分模型未返回明细，已按字数估算补全。
              </p>
              <div
                v-if="usageClearOpen"
                class="mt-2 flex items-center justify-between gap-2 rounded-[var(--radius-sm)] bg-canvas px-2.5 py-2"
              >
                <span class="text-[11px] text-muted">清空本地用量记录？</span>
                <span class="flex shrink-0 gap-2">
                  <button
                    type="button"
                    class="rounded-[var(--radius-sm)] border border-line bg-white px-2 py-1 text-[11px] text-ink transition-colors hover:bg-canvas"
                    @click="cancelClearUsage"
                  >
                    取消
                  </button>
                  <button
                    type="button"
                    class="rounded-[var(--radius-sm)] bg-[#B91C1C] px-2 py-1 text-[11px] font-medium text-white disabled:opacity-60"
                    :disabled="clearingUsage"
                    @click="confirmClearUsage"
                  >
                    确认清零
                  </button>
                </span>
              </div>
            </template>
            <p v-else class="text-[11px] text-muted">暂无记录</p>
          </div>
        </section>
      </template>

      <template v-else-if="activeTab === 'general'">
        <section>
          <h2 class="mb-2 text-[12px] font-medium text-muted">提醒设置</h2>
          <div class="divide-y divide-line rounded-[var(--radius-lg)] border border-line bg-white px-3">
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
                class="relative h-6 w-11 shrink-0 rounded-[var(--radius-sm)] transition-colors"
                :class="notify[row.key] ? 'bg-accent' : 'bg-line'"
                :disabled="savingNotify"
                @click="toggleNotify(row.key)"
              >
                <span
                  class="absolute top-0.5 left-0.5 h-5 w-5 rounded-[var(--radius-xs)] bg-white shadow transition-transform"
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
            class="flex h-9 w-full items-center justify-center rounded-[var(--radius-sm)] border border-line bg-white text-[12px] font-medium text-ink transition-colors hover:bg-canvas"
            @click="openDataDir"
          >
            打开数据文件夹
          </button>
        </section>
        <section>
          <h2 class="mb-2 text-[12px] font-medium text-muted">版本</h2>
          <div class="rounded-[var(--radius-lg)] border border-line bg-white p-3">
            <div class="flex items-center justify-between gap-2">
              <span class="text-[12px] font-medium text-ink">
                当前版本{{ currentVersion ? ` v${currentVersion}` : "" }}
              </span>
              <button
                type="button"
                class="shrink-0 rounded-[var(--radius-sm)] border border-line bg-white px-2.5 py-1 text-[11px] font-medium text-ink transition-colors hover:bg-canvas disabled:opacity-40"
                :disabled="updateBusy"
                @click="checkUpdate"
              >
                {{ updateChecking ? "检查中…" : "检查更新" }}
              </button>
            </div>

            <p
              v-if="updateStatus.kind === 'downloading'"
              class="mt-2 text-[11px] leading-relaxed text-muted"
            >
              正在后台下载新版本 v{{ updateStatus.version }}…
            </p>

            <div
              v-else-if="updateStatus.kind === 'ready_to_restart'"
              class="mt-2 rounded-[var(--radius-sm)] bg-canvas p-2.5"
            >
              <p class="text-[12px] font-medium text-ink">
                新版本 v{{ updateStatus.version }} 已就绪
              </p>
              <p
                v-if="updateStatus.notes"
                class="scroll-thin mt-1 max-h-16 overflow-x-hidden overflow-y-auto whitespace-pre-wrap break-words text-[11px] leading-relaxed text-muted [overflow-wrap:anywhere]"
              >
                {{ updateStatus.notes }}
              </p>
              <button
                type="button"
                class="mt-2 h-8 w-full rounded-[var(--radius-sm)] bg-accent text-[12px] font-medium text-white disabled:opacity-40"
                :disabled="installingUpdate"
                @click="restartAndUpdate"
              >
                {{ installingUpdate ? "正在重启…" : "重启并更新" }}
              </button>
            </div>

            <div
              v-else-if="updateStatus.kind === 'portable_available'"
              class="mt-2 rounded-[var(--radius-sm)] bg-canvas p-2.5"
            >
              <p class="text-[12px] font-medium text-ink">
                发现新版本 v{{ updateStatus.version }}（便携版）
              </p>
              <p class="mt-1 text-[11px] leading-relaxed text-muted">
                便携版需要手动替换：打开下载页拿到新版本文件即可。
              </p>
              <button
                type="button"
                class="mt-2 h-8 w-full rounded-[var(--radius-sm)] border border-line bg-white text-[12px] font-medium text-ink transition-colors hover:bg-canvas"
                @click="openRelease(updateStatus.release_url)"
              >
                打开下载页
              </button>
            </div>

            <p
              v-else-if="updateStatus.kind === 'up_to_date'"
              class="mt-2 text-[11px] leading-relaxed text-muted"
            >
              已是最新版本。
            </p>

            <p
              v-else-if="updateStatus.kind === 'failed'"
              class="mt-2 text-[11px] leading-relaxed text-[#B91C1C]"
            >
              {{ updateStatus.message }}
            </p>
          </div>
        </section>
      </template>
    </div>
  </aside>

  <div
    v-if="open && confirmOpen"
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/30 p-6"
    @click.self="cancelGlobal"
  >
    <div
      class="w-[300px] max-w-full rounded-[var(--radius-lg)] bg-white p-4 shadow-[0_12px_32px_rgba(16,24,40,0.18)]"
    >
      <h3 class="text-[14px] font-semibold text-ink">开启「全局可见」？</h3>
      <p class="mt-2 text-[12px] leading-relaxed text-muted">
        开启后该伙伴可读取电脑上的文件，修改或删除文件前仍会发卡片请你确认。
      </p>
      <label class="mt-3 flex items-start gap-2 text-[12px] leading-relaxed text-ink">
        <input v-model="confirmChecked" type="checkbox" class="mt-0.5 h-3.5 w-3.5 accent-[#18181b]" />
        <span>我已了解，确认让「{{ activeName }}」查看电脑上的文件</span>
      </label>
      <div class="mt-4 flex justify-end gap-2">
        <button
          type="button"
          class="rounded-[var(--radius-sm)] border border-line bg-white px-3 py-1.5 text-[12px] text-ink"
          @click="cancelGlobal"
        >
          取消
        </button>
        <button
          type="button"
          class="rounded-[var(--radius-sm)] bg-accent px-3 py-1.5 text-[12px] font-medium text-white disabled:opacity-40"
          :disabled="!confirmChecked"
          @click="confirmGlobal"
        >
          确认开启
        </button>
      </div>
    </div>
  </div>

  <div
    v-if="open && clearKeyOpen"
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/30 p-6"
    @click.self="cancelClearKey"
  >
    <div
      class="w-[300px] max-w-full rounded-[var(--radius-lg)] bg-white p-4 shadow-[0_12px_32px_rgba(16,24,40,0.18)]"
    >
      <h3 class="text-[14px] font-semibold text-ink">清除「{{ selectedProviderLabel }}」的密钥？</h3>
      <p class="mt-2 text-[12px] leading-relaxed text-muted">
        清除后这台电脑不再保存该服务商的访问密钥，密钥框会恢复为可填写状态；其他服务商保存的密钥不受影响。
        <template v-if="savedPresets.length <= 1"
          >清除后已无可用密钥，界面会回到首次引导页。</template
        >
      </p>
      <div class="mt-4 flex justify-end gap-2">
        <button
          type="button"
          class="rounded-[var(--radius-sm)] border border-line bg-white px-3 py-1.5 text-[12px] text-ink"
          @click="cancelClearKey"
        >
          取消
        </button>
        <button
          type="button"
          class="rounded-[var(--radius-sm)] bg-[#B91C1C] px-3 py-1.5 text-[12px] font-medium text-white disabled:opacity-40"
          :disabled="clearingKey"
          @click="confirmClearKey"
        >
          确认清除
        </button>
      </div>
    </div>
  </div>

  <div
    v-if="open && pendingTemplate"
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/30 p-6"
    @click.self="cancelTemplate"
  >
    <div
      class="w-[300px] max-w-full rounded-[var(--radius-lg)] bg-white p-4 shadow-[0_12px_32px_rgba(16,24,40,0.18)]"
    >
      <h3 class="text-[14px] font-semibold text-ink">套用「{{ pendingTemplate.name }}」？</h3>
      <p class="mt-2 text-[12px] leading-relaxed text-muted">
        将替换当前伙伴的人设设定，确认继续？
      </p>
      <div class="mt-4 flex justify-end gap-2">
        <button
          type="button"
          class="rounded-[var(--radius-sm)] border border-line bg-white px-3 py-1.5 text-[12px] text-ink"
          @click="cancelTemplate"
        >
          取消
        </button>
        <button
          type="button"
          class="rounded-[var(--radius-sm)] bg-accent px-3 py-1.5 text-[12px] font-medium text-white disabled:opacity-40"
          :disabled="applyingSoul"
          @click="confirmTemplate"
        >
          确认替换
        </button>
      </div>
    </div>
  </div>
</template>
