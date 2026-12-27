<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { api, errorText, type AgentNoteItem, type DreamState, type MemoryState } from "../api";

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

type NoteKind = "journal" | "lessons" | "ideas";
type DrawerTab = "memory" | NoteKind;

interface TabDef {
  key: DrawerTab;
  label: string;
}

const tabs: TabDef[] = [
  { key: "memory", label: "长期记忆" },
  { key: "journal", label: "纪事" },
  { key: "lessons", label: "教训" },
  { key: "ideas", label: "点子" },
];

const noteMeta: Record<NoteKind, { title: string; hint: string; empty: string; placeholder: string }> = {
  journal: {
    title: "合作纪事",
    hint: "一起做过的事、发过的版",
    empty: "还没有记下合作纪事",
    placeholder: "写点一起做过的事…",
  },
  lessons: {
    title: "踩坑与教训",
    hint: "踩过的坑，下次绕开",
    empty: "还没记下踩过的坑",
    placeholder: "踩了什么坑？",
  },
  ideas: {
    title: "灵感点子",
    hint: "冒出来但还没做的念头",
    empty: "还没记下点子",
    placeholder: "有什么新点子？",
  },
};

const categories: CategoryDef[] = [
  { key: "about", label: "关于你", empty: "还没记下关于你的事" },
  { key: "preference", label: "偏好与习惯", empty: "还没记下你的喜好和习惯" },
  { key: "recent", label: "近期事", empty: "最近没有记下值得留着的事" },
];

const activeTab = ref<DrawerTab>("memory");
const memory = ref<MemoryState | null>(null);
const dreamState = ref<DreamState | null>(null);
const dreaming = ref(false);
const loading = ref(false);
const saving = ref(false);
const editingKey = ref("");
const editingText = ref("");
const addingCategory = ref<CategoryDef["key"] | "">("");
const addingText = ref("");

const notes = ref<AgentNoteItem[]>([]);
const notesLoading = ref(false);
const notesSaving = ref(false);
const noteEditingIndex = ref(-1);
const noteEditingText = ref("");
const noteAdding = ref(false);
const noteAddingText = ref("");

const progressColor = computed(() => {
  const percent = memory.value?.percent ?? 0;
  if (percent > 95) return "#EF4444";
  if (percent >= 85) return "#F59E0B";
  return "#12B76A";
});

const currentNoteKind = computed<NoteKind | null>(() =>
  activeTab.value === "memory" ? null : activeTab.value,
);

const currentNoteMeta = computed(() => (currentNoteKind.value ? noteMeta[currentNoteKind.value] : null));

async function load() {
  if (!props.agentId) return;
  loading.value = true;
  try {
    memory.value = await api.memory(props.agentId);
    dreamState.value = await api.dreamState(props.agentId);
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    loading.value = false;
  }
}

async function loadNotes(kind: NoteKind) {
  if (!props.agentId) return;
  notesLoading.value = true;
  try {
    notes.value = await api.agentNotes(props.agentId, kind);
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    notesLoading.value = false;
  }
}

watch(
  () => [props.active, props.agentId] as const,
  ([active]) => {
    if (!active) return;
    activeTab.value = "memory";
    notes.value = [];
    void load();
  },
  { immediate: true },
);

watch(activeTab, (tab) => {
  if (!props.active) return;
  noteEditingIndex.value = -1;
  noteAdding.value = false;
  if (tab === "memory") {
    void load();
    return;
  }
  void loadNotes(tab);
});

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

async function runDream() {
  if (dreaming.value || saving.value || !props.agentId) return;
  dreaming.value = true;
  try {
    const outcome = await api.runDreamNow(props.agentId);
    dreamState.value = outcome.state;
    emit("toast", outcome.ran ? `整理完成：${outcome.summary}` : outcome.summary);
    if (outcome.ran) {
      await load();
      if (currentNoteKind.value) await loadNotes(currentNoteKind.value);
    }
  } catch (err) {
    emit("toast", errorText(err));
  } finally {
    dreaming.value = false;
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

async function persistNotes(next: AgentNoteItem[]) {
  const kind = currentNoteKind.value;
  if (!kind || notesSaving.value) return false;
  notesSaving.value = true;
  try {
    notes.value = await api.saveAgentNotes(props.agentId, kind, next);
    return true;
  } catch (err) {
    emit("toast", errorText(err));
    return false;
  } finally {
    notesSaving.value = false;
  }
}

function startNoteEdit(index: number) {
  if (notesSaving.value) return;
  noteEditingIndex.value = index;
  noteEditingText.value = notes.value[index]?.text ?? "";
  noteAdding.value = false;
}

function cancelNoteEdit() {
  noteEditingIndex.value = -1;
  noteEditingText.value = "";
}

async function commitNoteEdit(index: number) {
  const text = noteEditingText.value.trim();
  const next = notes.value.map((item) => ({ ...item }));
  if (!text) {
    next.splice(index, 1);
  } else {
    if (next[index]?.text === text) {
      cancelNoteEdit();
      return;
    }
    next[index] = { ...next[index], text };
  }
  if (await persistNotes(next)) cancelNoteEdit();
}

async function removeNote(index: number) {
  if (notesSaving.value) return;
  const next = notes.value.filter((_, idx) => idx !== index);
  await persistNotes(next);
  if (noteEditingIndex.value === index) cancelNoteEdit();
}

function startNoteAdd() {
  noteAdding.value = true;
  noteAddingText.value = "";
  cancelNoteEdit();
}

async function commitNoteAdd() {
  const text = noteAddingText.value.trim();
  if (!text) {
    noteAdding.value = false;
    return;
  }
  const next = [...notes.value.map((item) => ({ ...item })), { date: "", text }];
  if (await persistNotes(next)) {
    noteAdding.value = false;
    noteAddingText.value = "";
  }
}

function onNoteEditKeydown(event: KeyboardEvent, index: number) {
  if (event.key === "Enter" && !event.isComposing) {
    event.preventDefault();
    void commitNoteEdit(index);
  }
  if (event.key === "Escape") cancelNoteEdit();
}

function onNoteAddKeydown(event: KeyboardEvent) {
  if (event.key === "Enter" && !event.isComposing) {
    event.preventDefault();
    void commitNoteAdd();
  }
  if (event.key === "Escape") noteAdding.value = false;
}
</script>

<template>
  <section>
    <div class="mb-2 flex items-center justify-between">
      <h2 class="text-[12px] font-medium text-muted">{{ agentName }}记住的事</h2>
      <span v-if="memory" class="text-[11px] text-muted">记忆空间 {{ memory.percent }}%</span>
    </div>

    <div class="mb-3 grid grid-cols-4 gap-1 rounded-[var(--radius-md)] bg-canvas p-1">
      <button
        v-for="tab in tabs"
        :key="tab.key"
        type="button"
        class="rounded-[var(--radius-sm)] px-1 py-1.5 text-[11px] transition-colors"
        :class="
          activeTab === tab.key
            ? 'bg-white font-medium text-ink shadow-sm'
            : 'text-muted hover:text-ink'
        "
        @click="activeTab = tab.key"
      >
        {{ tab.label }}
      </button>
    </div>

    <template v-if="activeTab === 'memory'">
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

        <div class="mt-2 flex items-center justify-between gap-2 border-t border-line pt-2">
          <span class="min-w-0 truncate text-[10px] text-muted">
            <template v-if="dreamState?.last_dream_day">上次整理：{{ dreamState.last_dream_day }}</template>
          </span>
          <button
            type="button"
            class="shrink-0 rounded-[var(--radius-sm)] px-2 py-0.5 text-[11px] text-accent transition-colors hover:bg-canvas disabled:opacity-50"
            :disabled="dreaming || saving"
            @click="runDream"
          >
            {{ dreaming ? "整理中…" : "整理复盘" }}
          </button>
        </div>
      </div>

      <p v-else-if="loading" class="mt-2 text-[11px] text-muted">正在读取记忆…</p>

      <div v-if="memory" class="mt-3 space-y-3">
        <div
          v-for="category in categories"
          :key="category.key"
          class="rounded-[var(--radius-lg)] border border-line bg-white p-3"
        >
          <div class="mb-2 flex items-center justify-between gap-2">
            <p class="min-w-0 flex-1 text-[12px] font-medium text-ink">{{ category.label }}</p>
            <button
              type="button"
              class="shrink-0 rounded-[var(--radius-sm)] px-2 py-0.5 text-[11px] text-accent transition-colors hover:bg-canvas disabled:opacity-50"
              :disabled="saving"
              @click="startAdd(category.key)"
            >
              + 记一条
            </button>
          </div>

          <p v-if="itemsOf(category.key).length === 0" class="text-[11px] text-muted">
            {{ category.empty }}
          </p>

          <ul
            class="space-y-1.5"
            :class="
              category.key === 'recent'
                ? 'max-h-[168px] overflow-y-auto overflow-x-hidden scroll-thin pr-1'
                : ''
            "
          >
            <li
              v-for="(item, index) in itemsOf(category.key)"
              :key="`${category.key}-${index}`"
              class="min-w-0"
            >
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
              <div
                v-else
                class="group flex items-start gap-1.5 rounded-[var(--radius-sm)] px-1.5 py-1 hover:bg-canvas"
              >
                <button
                  type="button"
                  class="min-w-0 flex-1 break-words text-left text-[12px] leading-relaxed text-ink [overflow-wrap:anywhere]"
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
    </template>

    <template v-else-if="currentNoteKind && currentNoteMeta">
      <div class="rounded-[var(--radius-lg)] border border-line bg-white p-3">
        <div class="mb-2 flex items-center justify-between gap-2">
          <div class="min-w-0 flex-1">
            <p class="text-[12px] font-medium text-ink">{{ currentNoteMeta.title }}</p>
            <p class="mt-0.5 text-[10px] text-muted">{{ currentNoteMeta.hint }}</p>
          </div>
          <button
            type="button"
            class="shrink-0 rounded-[var(--radius-sm)] px-2 py-0.5 text-[11px] text-accent transition-colors hover:bg-canvas disabled:opacity-50"
            :disabled="notesSaving"
            @click="startNoteAdd"
          >
            + 记一条
          </button>
        </div>

        <p v-if="notesLoading" class="text-[11px] text-muted">正在读取笔记本…</p>
        <p v-else-if="notes.length === 0" class="text-[11px] text-muted">{{ currentNoteMeta.empty }}</p>

        <ul
          v-else
          class="max-h-[340px] space-y-1.5 overflow-x-hidden overflow-y-auto scroll-thin pr-1"
        >
          <li v-for="(note, index) in notes" :key="`note-${index}`" class="min-w-0">
            <div v-if="noteEditingIndex === index" class="flex items-center gap-1.5">
              <input
                v-model="noteEditingText"
                type="text"
                class="min-w-0 flex-1 rounded-[var(--radius-sm)] border border-accent bg-canvas px-2 py-1 text-[12px] text-ink outline-none"
                :disabled="notesSaving"
                @keydown="onNoteEditKeydown($event, index)"
                @blur="commitNoteEdit(index)"
              />
            </div>
            <div
              v-else
              class="group flex items-start gap-1.5 rounded-[var(--radius-sm)] px-1.5 py-1 hover:bg-canvas"
            >
              <button
                type="button"
                class="min-w-0 flex-1 break-words text-left text-[12px] leading-relaxed text-ink [overflow-wrap:anywhere]"
                :disabled="notesSaving"
                @click="startNoteEdit(index)"
              >
                <span v-if="note.date" class="mr-1 shrink-0 text-[10px] text-muted">{{ note.date }}</span>
                <span>{{ note.text }}</span>
              </button>
              <button
                type="button"
                class="shrink-0 rounded-[var(--radius-xs)] px-1 text-[11px] leading-[18px] text-muted opacity-0 transition-opacity hover:text-[#B91C1C] group-hover:opacity-100"
                :aria-label="`删除：${note.text}`"
                :disabled="notesSaving"
                @click="removeNote(index)"
              >
                删除
              </button>
            </div>
          </li>
        </ul>

        <div v-if="noteAdding" class="mt-1.5 flex items-center gap-1.5">
          <input
            v-model="noteAddingText"
            type="text"
            :placeholder="currentNoteMeta.placeholder"
            class="min-w-0 flex-1 rounded-[var(--radius-sm)] border border-accent bg-canvas px-2 py-1 text-[12px] text-ink outline-none placeholder:text-muted/60"
            :disabled="notesSaving"
            @keydown="onNoteAddKeydown"
            @blur="commitNoteAdd"
          />
        </div>
      </div>
    </template>
  </section>
</template>
