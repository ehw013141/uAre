import { listen } from "@tauri-apps/api/event";
import { computed, reactive, ref } from "vue";
import {
  api,
  errorText,
  toGracefulError,
  type ApprovalDecision,
  type AttachmentRecord,
  type Conversation,
  type GenerationPhase,
  type GracefulError,
  type MemoryRevision,
  type MemoryUpdatedPayload,
  type Message,
  type PendingApproval,
  type RuntimeSnapshot,
  type StreamPayload,
  type ToolCallRecord,
  type UnreadClearedPayload,
} from "../api";
import { armNotifySound, listenNotifySound } from "../utils/sound";

export interface BubbleTool {
  callId: string;
  toolName: string;
  targetPath: string;
  status: string;
  summary: string;
  detailText?: string | null;
  diffPreview?: string | null;
}

export interface Bubble {
  key: string;
  role: "user" | "assistant";
  content: string;
  streaming?: boolean;
  messageId?: number;
  attachments?: AttachmentRecord[];
  tools?: BubbleTool[];
}

export interface ConversationRuntime {
  generation_id: number;
  phase: GenerationPhase;
  partial_text: string;
  started_at_ms: number;
}

export function avatarColor(agentId: string): string {
  if (agentId === "default") return "#12B76A";
  if (agentId === "xiaoman") return "#5B5BD6";
  return "#6B7280";
}

function pad2(value: number): string {
  return String(value).padStart(2, "0");
}

export function formatTime(ms: number): string {
  const date = new Date(ms);
  const now = new Date();
  const dayStart = (value: Date) =>
    new Date(value.getFullYear(), value.getMonth(), value.getDate()).getTime();
  const dayDiff = Math.round((dayStart(now) - dayStart(date)) / 86400000);
  if (dayDiff === 0) return `${pad2(date.getHours())}:${pad2(date.getMinutes())}`;
  if (dayDiff === 1) return "昨天";
  if (date.getFullYear() === now.getFullYear()) {
    return `${date.getMonth() + 1}月${date.getDate()}日`;
  }
  return `${date.getFullYear()}/${date.getMonth() + 1}/${date.getDate()}`;
}

export function phaseText(phase: GenerationPhase | undefined): string {
  if (phase === "typing") return "对方正在输入…";
  if (phase === "deep_thinking") return "正在仔细琢磨…";
  if (phase === "thinking") return "正在思考…";
  return "";
}

function toBubble(message: Message): Bubble {
  return {
    key: String(message.id),
    role: message.role === "user" ? "user" : "assistant",
    content: message.content,
    messageId: message.id,
    attachments: message.attachments ?? [],
  };
}

export function useChatRuntime(options: {
  onToast: (text: string) => void;
  activeAgentId?: () => string;
}) {
  const conversations = ref<Conversation[]>([]);
  const activeId = ref("");
  let lastAgentId = options.activeAgentId?.() ?? "";
  const messages = ref<Bubble[]>([]);
  const runtimes = reactive<Record<string, ConversationRuntime>>({});
  const failures = reactive<Record<string, GracefulError>>({});
  const revisions = reactive<Record<string, MemoryRevision[]>>({});
  const liveTools = reactive<Record<string, BubbleTool[]>>({});
  const approvals = reactive<Record<string, PendingApproval[]>>({});
  const totalUnread = ref(0);

  const maxGeneration: Record<string, number> = {};
  const pendingFinals: Record<string, Bubble> = {};
  const unlisteners: Array<() => void> = [];
  let loadSeq = 0;
  let loadPendingFor: string | null = null;

  const activeRuntime = computed<ConversationRuntime | null>(
    () => runtimes[activeId.value] ?? null,
  );
  const activeFailure = computed<GracefulError | null>(
    () => failures[activeId.value] ?? null,
  );
  const streaming = computed(() => activeRuntime.value !== null);
  const activeApprovals = computed<PendingApproval[]>(() => approvals[activeId.value] ?? []);
  const visibleMessages = computed<Bubble[]>(() => {
    const runtime = activeRuntime.value;
    if (!runtime) return messages.value;
    const tools = liveTools[activeId.value];
    return [
      ...messages.value,
      {
        key: `live-${runtime.generation_id}`,
        role: "assistant",
        content: runtime.partial_text,
        streaming: true,
        tools: tools && tools.length > 0 ? tools : undefined,
      },
    ];
  });
  const hasOtherUnread = computed(() =>
    conversations.value.some((conv) => conv.id !== activeId.value && conv.unread_count > 0),
  );

  function sortConversations(list: Conversation[]): Conversation[] {
    // 与后端 SQL 对齐：pinned DESC, updated_at DESC, created_at DESC
    return [...list].sort((a, b) => {
      if (a.pinned !== b.pinned) return a.pinned ? -1 : 1;
      if (a.updated_at !== b.updated_at) return b.updated_at - a.updated_at;
      return b.created_at - a.created_at;
    });
  }

  function patchConversation(id: string, patch: Partial<Conversation>) {
    const index = conversations.value.findIndex((item) => item.id === id);
    if (index < 0) return;
    conversations.value.splice(index, 1, { ...conversations.value[index], ...patch });
    conversations.value = sortConversations(conversations.value);
  }

  function ensureConversation(conv: Conversation | null) {
    if (!conv) return;
    if (conversations.value.some((item) => item.id === conv.id)) {
      patchConversation(conv.id, conv);
    } else {
      void refreshConversations();
    }
  }

  async function refreshConversations() {
    try {
      const list = await api.listConversations();
      conversations.value = list;
      totalUnread.value = list.reduce((sum, item) => sum + item.unread_count, 0);
    } catch (err) {
      options.onToast(errorText(err));
    }
  }

  async function reloadMessages(convId: string) {
    const seq = ++loadSeq;
    loadPendingFor = convId;
    try {
      const [list, revisionList, toolCallList] = await Promise.all([
        api.messages(convId),
        api.memoryRevisions(convId).catch(() => [] as MemoryRevision[]),
        api.getToolCalls(convId).catch(() => [] as ToolCallRecord[]),
      ]);
      if (seq !== loadSeq || activeId.value !== convId) return;
      const grouped = new Map<number, BubbleTool[]>();
      for (const record of toolCallList) {
        if (typeof record.message_id !== "number") continue;
        const tool: BubbleTool = {
          callId: record.id,
          toolName: record.tool_name,
          targetPath: record.target_path,
          status: record.status,
          summary: record.summary,
          detailText: record.detail_text ?? null,
          diffPreview: null,
        };
        const bucket = grouped.get(record.message_id) ?? [];
        bucket.push(tool);
        grouped.set(record.message_id, bucket);
      }
      messages.value = list.map((message) => {
        const bubble = toBubble(message);
        const tools = grouped.get(message.id);
        if (tools && tools.length > 0) bubble.tools = tools;
        return bubble;
      });
      revisions[convId] = revisionList;
      const deferred = pendingFinals[convId];
      delete pendingFinals[convId];
      if (deferred && !messages.value.some((item) => item.key === deferred.key)) {
        messages.value.push(deferred);
      }
    } catch (err) {
      options.onToast(errorText(err));
    } finally {
      if (seq === loadSeq) loadPendingFor = null;
    }
  }

  function queueFinal(
    convId: string,
    content: string,
    messageId: number | undefined,
    generationId: number,
    tools?: BubbleTool[],
  ) {
    if (!content && !(tools && tools.length > 0)) return;
    const bubble: Bubble = {
      key: String(messageId ?? `done-${convId}-${generationId}`),
      role: "assistant",
      content,
      messageId,
      tools: tools && tools.length > 0 ? tools : undefined,
    };
    if (loadPendingFor === convId) {
      pendingFinals[convId] = bubble;
      return;
    }
    if (messages.value.some((item) => item.key === bubble.key)) return;
    messages.value.push(bubble);
  }

  function upsertLiveTool(convId: string, entry: BubbleTool) {
    const list = liveTools[convId] ?? (liveTools[convId] = []);
    const index = list.findIndex((item) => item.callId === entry.callId);
    if (index >= 0) list.splice(index, 1, { ...list[index], ...entry });
    else list.push(entry);
  }

  function addPendingApproval(approval: PendingApproval) {
    const list =
      approvals[approval.conversation_id] ?? (approvals[approval.conversation_id] = []);
    const index = list.findIndex((item) => item.approval_id === approval.approval_id);
    if (index >= 0) list.splice(index, 1, approval);
    else list.push(approval);
  }

  function dropPendingApproval(convId: string, approvalId: string) {
    const list = approvals[convId];
    if (!list) return;
    const next = list.filter((item) => item.approval_id !== approvalId);
    if (next.length === 0) delete approvals[convId];
    else approvals[convId] = next;
  }

  function handleStream(payload: StreamPayload) {
    const convId = payload.conversation_id;
    const generationId = payload.generation_id;
    const known = maxGeneration[convId] ?? 0;
    if (generationId < known) return;
    maxGeneration[convId] = Math.max(known, generationId);

    if (payload.kind === "started") {
      const current = runtimes[convId];
      if (!current || current.generation_id < generationId) {
        runtimes[convId] = {
          generation_id: generationId,
          phase: payload.phase ?? "thinking",
          partial_text: "",
          started_at_ms: Date.now(),
        };
        liveTools[convId] = [];
      }
      return;
    }

    if (payload.kind === "phase_changed") {
      const current = runtimes[convId];
      if (current && current.generation_id === generationId && payload.phase) {
        current.phase = payload.phase;
      }
      return;
    }

    if (payload.kind === "delta") {
      const current = runtimes[convId];
      if (current && current.generation_id === generationId) {
        current.partial_text += payload.text ?? "";
      }
      return;
    }

    if (
      payload.kind === "tool_started" ||
      payload.kind === "approval_required" ||
      payload.kind === "tool_finished"
    ) {
      const tool = payload.tool;
      if (!tool) return;
      const callId = tool.call_id || `local-${generationId}-${tool.tool_name}`;
      if (payload.kind === "tool_started") {
        upsertLiveTool(convId, {
          callId,
          toolName: tool.tool_name,
          targetPath: tool.target_path,
          status: tool.status,
          summary: tool.summary,
          detailText: tool.detail_text ?? null,
          diffPreview: tool.diff_preview ?? null,
        });
        return;
      }
      if (payload.kind === "approval_required") {
        upsertLiveTool(convId, {
          callId,
          toolName: tool.tool_name,
          targetPath: tool.target_path,
          status: "pending_approval",
          summary: tool.summary,
          detailText: tool.detail_text ?? null,
          diffPreview: tool.diff_preview ?? null,
        });
        if (tool.approval_id) {
          addPendingApproval({
            approval_id: tool.approval_id,
            conversation_id: convId,
            generation_id: generationId,
            tool_name: tool.tool_name,
            target_path: tool.target_path,
            summary: tool.summary,
            diff_preview: tool.diff_preview ?? null,
            warning: tool.warning ?? null,
            created_at_ms: Date.now(),
          });
        }
        return;
      }
      upsertLiveTool(convId, {
        callId,
        toolName: tool.tool_name,
        targetPath: tool.target_path,
        status: tool.status,
        summary: tool.summary,
        detailText: tool.detail_text ?? null,
        diffPreview: null,
      });
      if (tool.approval_id) dropPendingApproval(convId, tool.approval_id);
      return;
    }

    const current = runtimes[convId];
    if (current && current.generation_id > generationId) return;
    delete runtimes[convId];
    const toolsSnapshot = [...(liveTools[convId] ?? [])];
    delete liveTools[convId];
    delete approvals[convId];

    if (payload.kind === "completed") {
      delete failures[convId];
      if (activeId.value === convId) {
        queueFinal(
          convId,
          payload.final_content ?? "",
          payload.message_id,
          generationId,
          toolsSnapshot,
        );
      }
      patchConversation(convId, {
        last_message_preview: payload.last_message_preview ?? "",
        updated_at: payload.updated_at ?? Date.now(),
        unread_count: payload.unread_count ?? 0,
      });
      if (typeof payload.total_unread === "number") totalUnread.value = payload.total_unread;
      if (!conversations.value.some((item) => item.id === convId)) {
        void refreshConversations();
      }
      return;
    }

    if (payload.kind === "aborted") {
      if (activeId.value === convId) {
        queueFinal(
          convId,
          payload.final_content ?? "",
          payload.message_id,
          generationId,
          toolsSnapshot,
        );
        options.onToast("已停止生成");
      }
      if (typeof payload.updated_at === "number") {
        patchConversation(convId, {
          last_message_preview: payload.last_message_preview ?? "",
          updated_at: payload.updated_at,
          unread_count: payload.unread_count ?? 0,
        });
      }
      if (typeof payload.total_unread === "number") totalUnread.value = payload.total_unread;
      return;
    }

    if (payload.kind === "failed") {
      failures[convId] = payload.error ?? {
        message: "出了点问题，请稍后再试。",
        action: "retry",
      };
      if (activeId.value === convId && payload.partial) {
        void reloadMessages(convId);
      }
    }
  }

  function handleUnreadCleared(payload: UnreadClearedPayload) {
    patchConversation(payload.conversation_id, { unread_count: 0 });
    totalUnread.value = payload.total_unread;
  }

  function upsertRevision(payload: MemoryUpdatedPayload) {
    const list = revisions[payload.conversation_id] ?? [];
    const index = list.findIndex((item) => item.id === payload.revision.id);
    if (index >= 0) list.splice(index, 1, payload.revision);
    else list.push(payload.revision);
    revisions[payload.conversation_id] = list;
  }

  function revisionForMessage(convId: string, messageId: number | undefined): MemoryRevision | null {
    if (!convId || typeof messageId !== "number") return null;
    const list = revisions[convId] ?? [];
    for (let i = list.length - 1; i >= 0; i -= 1) {
      const item = list[i];
      if (item.message_id === messageId && !item.undone) return item;
    }
    return null;
  }

  async function undoRevision(revision: MemoryRevision) {
    try {
      const updated = await api.undoMemoryRevision(revision.id);
      upsertRevision({ conversation_id: revision.conversation_id, revision: updated });
      options.onToast("已经撤销这条记忆");
    } catch (err) {
      options.onToast(errorText(err));
    }
  }

  async function start() {
    try {
      unlisteners.push(
        await listen<StreamPayload>("uare://stream", (event) => handleStream(event.payload)),
      );
      unlisteners.push(
        await listen<UnreadClearedPayload>("uare://unread_cleared", (event) =>
          handleUnreadCleared(event.payload),
        ),
      );
      unlisteners.push(await listenNotifySound());
      unlisteners.push(
        await listen<MemoryUpdatedPayload>("uare://memory_updated", (event) =>
          upsertRevision(event.payload),
        ),
      );
    } catch {
      options.onToast("实时消息监听没启动成功，重开一下应用试试");
    }

    await refreshConversations();
    try {
      const pending = await api.getPendingApprovals();
      for (const item of pending) addPendingApproval(item);
    } catch {
      options.onToast("待确认的文件操作没读到，稍后可能有遗漏");
    }
    try {
      const snapshots = await api.runtimeSnapshots();
      for (const snap of snapshots) mergeSnapshot(snap);
    } catch {
      options.onToast("后台任务状态没读到，稍后可能显示不完整");
    }

    if (conversations.value.length === 0) {
      try {
        await createConversationAndSelect("default");
      } catch (err) {
        options.onToast(errorText(err));
      }
      return;
    }
    await selectConversation(conversations.value[0].id);
  }

  function mergeSnapshot(snap: RuntimeSnapshot) {
    runtimes[snap.conversation_id] = {
      generation_id: snap.generation_id,
      phase: snap.phase,
      partial_text: snap.partial_text,
      started_at_ms: snap.started_at_ms,
    };
    maxGeneration[snap.conversation_id] = Math.max(
      maxGeneration[snap.conversation_id] ?? 0,
      snap.generation_id,
    );
  }

  function teardown() {
    while (unlisteners.length > 0) {
      const stop = unlisteners.pop();
      try {
        stop?.();
      } catch {
        continue;
      }
    }
  }

  async function selectConversation(id: string) {
    if (!id) return;
    activeId.value = id;
    const conv = conversations.value.find((item) => item.id === id);
    if (conv && conv.agent_id !== lastAgentId) {
      // 切到同一伙伴名下的历史会话无需写盘（switch_agent 会改 config.toml）。
      api.switchAgent(conv.agent_id).catch(() => {});
      lastAgentId = conv.agent_id;
    }
    await reloadMessages(id);
    try {
      const total = await api.setViewingConversation(id);
      totalUnread.value = total;
    } catch {
      return;
    }
  }

  async function createConversationAndSelect(agentId?: string) {
    const created = await api.createConversation(agentId);
    await refreshConversations();
    await selectConversation(created.id);
    return created;
  }

  async function forkFromMessage(messageId: number) {
    const convId = activeId.value;
    if (!convId || typeof messageId !== "number") return;
    try {
      const created = await api.forkConversation(convId, messageId);
      await refreshConversations();
      await selectConversation(created.id);
      options.onToast("已创建对话分支");
    } catch (err) {
      options.onToast(errorText(err));
    }
  }

  async function removeConversation(id: string) {
    try {
      await api.deleteConversation(id);
      delete runtimes[id];
      delete failures[id];
      delete pendingFinals[id];
      delete liveTools[id];
      delete approvals[id];
      maxGeneration[id] = -1;
      await refreshConversations();
      if (activeId.value !== id) return;
      activeId.value = "";
      messages.value = [];
      if (conversations.value.length > 0) {
        await selectConversation(conversations.value[0].id);
      } else {
        await createConversationAndSelect("default");
      }
    } catch (err) {
      options.onToast(errorText(err));
    }
  }

  async function acceptAck(convId: string, ack: { generation_id: number; conversation: Conversation | null }) {
    maxGeneration[convId] = Math.max(maxGeneration[convId] ?? 0, ack.generation_id);
    const current = runtimes[convId];
    if (!current || current.generation_id < ack.generation_id) {
      runtimes[convId] = {
        generation_id: ack.generation_id,
        phase: "thinking",
        partial_text: "",
        started_at_ms: Date.now(),
      };
    }
    ensureConversation(ack.conversation);
  }

  function reportInvokeError(convId: string, err: unknown) {
    const graceful = toGracefulError(err);
    if (graceful?.action === "check_key") {
      failures[convId] = graceful;
      return;
    }
    options.onToast(graceful?.message ?? errorText(err));
  }

  async function send(text: string, attachmentIds: string[] = []): Promise<boolean> {
    armNotifySound();
    const convId = activeId.value;
    const body = text.trim();
    if (!convId || (!body && attachmentIds.length === 0)) return false;
    if (runtimes[convId]) {
      options.onToast("上一条还在回复中，先点停止或稍等一会儿。");
      return false;
    }
    delete failures[convId];
    try {
      const ack = await api.sendMessage(convId, body, attachmentIds);
      await acceptAck(convId, ack);
      if (activeId.value === convId && ack.user_message) {
        const bubble = toBubble(ack.user_message);
        if (!messages.value.some((item) => item.key === bubble.key)) {
          messages.value.push(bubble);
        }
      }
      return true;
    } catch (err) {
      reportInvokeError(convId, err);
      return false;
    }
  }

  async function retry() {
    const convId = activeId.value;
    if (!convId || runtimes[convId]) return;
    delete failures[convId];
    try {
      const ack = await api.retryReply(convId);
      await acceptAck(convId, ack);
    } catch (err) {
      reportInvokeError(convId, err);
    }
  }

  async function stop() {
    const convId = activeId.value;
    if (!convId) return;
    try {
      await api.stopGeneration(convId);
    } catch (err) {
      options.onToast(errorText(err));
    }
  }

  function clearFailure(convId: string) {
    delete failures[convId];
  }

  async function resolveApproval(
    convId: string,
    approvalId: string,
    decision: ApprovalDecision,
  ) {
    try {
      const resolved = await api.resolveToolApproval(approvalId, decision);
      if (!resolved) {
        options.onToast("这张确认卡片已经失效，可能已超时或被取消。");
      }
    } catch (err) {
      options.onToast(errorText(err));
    } finally {
      dropPendingApproval(convId, approvalId);
    }
  }

  return {
    conversations,
    activeId,
    messages,
    visibleMessages,
    runtimes,
    failures,
    revisions,
    approvals,
    activeApprovals,
    totalUnread,
    activeRuntime,
    activeFailure,
    streaming,
    hasOtherUnread,
    start,
    teardown,
    refreshConversations,
    selectConversation,
    createConversationAndSelect,
    forkFromMessage,
    removeConversation,
    send,
    retry,
    stop,
    clearFailure,
    resolveApproval,
    revisionForMessage,
    undoRevision,
  };
}