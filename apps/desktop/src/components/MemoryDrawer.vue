<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { api, errorText, type MemoryState } from "../api";

const props = defineProps<{
  active: boolean;
  agentId: string;
  agentName: string;
}>();

const emit = defineEmits<{
  toast: [text: string];
}>();

interface CategoryDef {
  key: "about" | "preference" | "recent";
  label: string;
  empty: string;
}

const categories: CategoryDef[] = [
  { key: "about", label: "关于你", empty: "还没记下关于你的事" },
  { key: "preference", label: "偏好与习惯", empty: "还没记下你的喜好和习惯" },
  { key: "recent", label: "近期事", empty: "最近没有记下值得留着的事" },
];

const memory = ref<MemoryState | null>(null);
const loading = ref(false);
const saving = ref(false);
const editingKey = ref("");
const editingText = ref("");
const addingCategory = ref<CategoryDef["key"] | "">("");
const addingText = ref("");

const progressColor = computed(() => {
  const percent = memory.value?.percent ?? 0;
  if (percent > 95) return "#EF4444";
  if (percent >= 85) return "#F59E0B";
  return "#12B76A";
});

async function load() {
  if (!props.agentId) return;
  loading.value = true;
  try {
    memory.value = await api.memory(props.agentId);
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    loading.value = false;
  }
}

watch(
  () => [props.active, props.agentId] as const,
  ([active]) => {
    if (active) void load();
  },
  { immediate: true },
);

function itemsOf(key: CategoryDef["key"]): string[] {
  return memory.value ? memory.value[key] : [];
}

function docFromMemory(): { about: string[]; preference: string[]; recent: string[] } {
  const current = memory.value;
  return {
    about: [...(current?.about ?? [])],
    preference: [...(current?.preference ?? [])],
    recent: [...(current?.recent ?? [])],
  };
}

async function persist(doc: { about: string[]; preference: string[]; recent: string[] }) {
  if (saving.value) return false;
  saving.value = true;
  try {
    memory.value = await api.saveMemory(props.agentId, doc);
    return true;
  } catch (err) {
    emit("toast", errorText(err));
    return false;
  } finally {
    saving.value = false;
  }
}

async function toggleAuto() {
  if (!memory.value || saving.value) return;
  const next = !memory.value.auto_remember;
  try {
    const saved = await api.setAutoRemember(next);
    memory.value = { ...memory.value, auto_remember: saved };
  } catch (err) {
    emit("toast", errorText(err));
  }
}

function startEdit(category: CategoryDef["key"], index: number) {
  if (saving.value) return;
  editingKey.value = `${category}-${index}`;
  editingText.value = itemsOf(category)[index] ?? "";
}

function cancelEdit() {
  editingKey.value = "";
  editingText.value = "";
}

async function commitEdit(category: CategoryDef["key"], index: number) {
  const text = editingText.value.trim();
  const doc = docFromMemory();
  if (!text) {
    doc[category].splice(index, 1);
  } else {
    if (doc[category][index] === text) {
      cancelEdit();
      return;
    }
    doc[category][index] = text;
  }
  const ok = await persist(doc);
  if (ok) cancelEdit();
}

async function removeItem(category: CategoryDef["key"], index: number) {
  if (saving.value) return;
  const doc = docFromMemory();
  doc[category].splice(index, 1);
  await persist(doc);
  if (editingKey.value === `${category}-${index}`) cancelEdit();
}

function startAdd(category: CategoryDef["key"]) {
  addingCategory.value = category;
  addingText.value = "";
  editingKey.value = "";
}

async function commitAdd(category: CategoryDef["key"]) {
  const text = addingText.value.trim();
  if (!text) {
    addingCategory.value = "";
    return;
  }
  const doc = docFromMemory();
  doc[category].push(text);
  const ok = await persist(doc);
  if (ok) {
    addingCategory.value = "";
    addingText.value = "";
  }
}

function onEditKeydown(event: KeyboardEvent, category: CategoryDef["key"], index: number) {
  if (event.key === "Enter" && !event.isComposing) {
    event.preventDefault();
    void commitEdit(category, index);
  }
  if (event.key === "Escape") cancelEdit();
}

function onAddKeydown(event: KeyboardEvent, category: CategoryDef["key"]) {
  if (event.key === "Enter" && !event.isComposing) {
    event.preventDefault();
    void commitAdd(category);
  }
  if (event.key === "Escape") addingCategory.value = "";
}
</script>

<template>
  <section>
    <div class="mb-2 flex items-center justify-between">
      <h2 class="text-[12px] font-medium text-muted">{{ agentName }}记住的事</h2>
      <span v-if="memory" class="text-[11px] text-muted">记忆空间 {{ memory.percent }}%</span>
    </div>

    <div v-if="memory" class="rounded-[var(--radius-lg)] border border-line bg-white p-3">
      <div class="h-1.5 w-full overflow-hidden rounded-[var(--radius-xs)] bg-canvas">
        <div
          class="h-full rounded-[var(--radius-xs)] transition-all duration-300"
          :style="{ width: `${Math.min(memory.percent, 100)}%`, backgroundColor: progressColor }"
        ></div>
      </div>
      <p class="mt-1 text-[10px] text-muted">{{ memory.used_chars }} / {{ memory.limit }} 字符</p>

      <div class="mt-3 flex items-center gap-3 border-t border-line pt-3">
        <div class="min-w-0 flex-1">
          <p class="text-[13px] text-ink">自动记住重要信息</p>
          <p class="mt-0.5 text-[11px] leading-relaxed text-muted">聊天时顺手记下你的偏好和近况</p>
        </div>
        <button
          type="button"
          role="switch"
          :aria-checked="memory.auto_remember"
          aria-label="自动记住重要信息"
          class="relative h-6 w-11 shrink-0 rounded-[var(--radius-sm)] transition-colors"
          :class="memory.auto_remember ? 'bg-accent' : 'bg-line'"
          :disabled="saving"
          @click="toggleAuto"
        >
          <span
            class="absolute top-0.5 left-0.5 h-5 w-5 rounded-[var(--radius-xs)] bg-white shadow transition-transform"
            :class="memory.auto_remember ? 'translate-x-5' : 'translate-x-0'"
          ></span>
        </button>
      </div>
    </div>

    <p v-else-if="loading" class="mt-2 text-[11px] text-muted">正在读取记忆…</p>

    <div v-if="memory" class="mt-3 space-y-3">
      <div v-for="category in categories" :key="category.key" class="rounded-[var(--radius-lg)] border border-line bg-white p-3">
        <div class="mb-2 flex items-center justify-between">
          <p class="text-[12px] font-medium text-ink">{{ category.label }}</p>
          <button
            type="button"
            class="rounded-[var(--radius-sm)] px-2 py-0.5 text-[11px] text-accent transition-colors hover:bg-canvas disabled:opacity-50"
            :disabled="saving"
            @click="startAdd(category.key)"
          >
            + 记一条
          </button>
        </div>

        <p v-if="itemsOf(category.key).length === 0" class="text-[11px] text-muted">
          {{ category.empty }}
        </p>

        <ul class="space-y-1.5">
          <li v-for="(item, index) in itemsOf(category.key)" :key="`${category.key}-${index}`">
            <div
              v-if="editingKey === `${category.key}-${index}`"
              class="flex items-center gap-1.5"
            >
              <input
                v-model="editingText"
                type="text"
                class="min-w-0 flex-1 rounded-[var(--radius-sm)] border border-accent bg-canvas px-2 py-1 text-[12px] text-ink outline-none"
                :disabled="saving"
                @keydown="onEditKeydown($event, category.key, index)"
                @blur="commitEdit(category.key, index)"
              />
            </div>
            <div v-else class="group flex items-start gap-1.5 rounded-[var(--radius-sm)] px-1.5 py-1 hover:bg-canvas">
              <button
                type="button"
                class="min-w-0 flex-1 text-left text-[12px] leading-relaxed text-ink"
                :disabled="saving"
                @click="startEdit(category.key, index)"
              >
                {{ item }}
              </button>
              <button
                type="button"
                class="shrink-0 rounded-[var(--radius-xs)] px-1 text-[11px] leading-[18px] text-muted opacity-0 transition-opacity hover:text-[#B91C1C] group-hover:opacity-100"
                :aria-label="`删除：${item}`"
                :disabled="saving"
                @click="removeItem(category.key, index)"
              >
                删除
              </button>
            </div>
          </li>
        </ul>

        <div v-if="addingCategory === category.key" class="mt-1.5 flex items-center gap-1.5">
          <input
            v-model="addingText"
            type="text"
            placeholder="写点想让我记住的事…"
            class="min-w-0 flex-1 rounded-[var(--radius-sm)] border border-accent bg-canvas px-2 py-1 text-[12px] text-ink outline-none placeholder:text-muted/60"
            :disabled="saving"
            @keydown="onAddKeydown($event, category.key)"
            @blur="commitAdd(category.key)"
          />
        </div>
      </div>
    </div>
  </section>
</template>
