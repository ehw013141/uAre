# uAre 架构宪法

> 本文件是 uAre 的最高工程约束。任何功能、重构或第三方引入，与本文冲突时以本文为准；确需突破时，先改本文并留下决策记录，再改代码。

## 1. 定位

uAre 是一个**本地优先、单窗轻量、可携带**的桌面 AI 伙伴：

- 用户拥有自己的数据目录、自己的模型连接与自己的访问密钥。
- 伙伴的人格来自可读、可改、可替换的本地文本（`SOUL.md` / `onboarding.md` / `MEMORY.md`），而不是藏在云端。
- 界面像聊天软件一样安静，只保留“和伙伴说话”这一件事。

## 2. 目标

1. 双击即用：首次启动完成自展开，填入访问密钥并通过一次真实对话探针后即可进入聊天。
2. 双模式数据：默认落在 `%APPDATA%\uAre\`；可执行文件同级放置 `portable.flag` 时落在同级 `.\data\`。
3. 底模可升级、用户数据零丢失：内嵌模板只在“目标不存在”时展开，永不覆盖用户文件。
4. 凭据隔离：访问密钥只存 Windows Credential Manager，任何配置文件、日志、界面回传都不含明文密钥。
5. 单 Agent 默认起步：全新数据目录只初始化 1 个默认伙伴（`default`），模板不写死称呼，只有在首次引导留空或跳过时才启用默认名「小芽」；底层多伙伴目录隔离与切换能力保留，老用户已有的多个伙伴原样兼容；另提供 `引导学习型` / `空白自定义` 两套极简初始人设模板，可随时在设置里套用。
6. 全界面大白话：面向普通用户，不出现工程术语与内部实现名词。

## 3. 非目标（红线）

以下能力在本阶段明确**不做**，也禁止顺手加壳：

- 不建 `uare-cards` / `uare-extension` 等未到阶段的空壳 crate（`uare-engine` 已于 Phase 1B-1 按批准范围建立）。
- Phase 1A 只用 TOML + 文件目录；Phase 1B-1 起对话数据使用 `uare-storage/src/db.rs` 的本地 SQLite（`<data_dir>/data/chat.db`）。
- 不做 LLM 流式对话循环、多轮上下文管理、思维链清洗（Phase 1A 红线；Phase 1B-1 已按批准范围接入）。
- 不做系统 Toast 弹窗（`toast_enabled` 仅维持配置持久化，留待 v0.2 审批与提醒）；音效与任务栏闪烁已于 Phase 1B-2A 按批准范围接入。
- 不引入 MCP、插件市场、PNG 卡片渲染、多窗口工作台；全局热键仅限 Phase 1B-2A 批准的 `Alt+Space` 主窗呼出/隐藏（决策记录见 §10）。
- 不引入第二套 UI 组件库，前端只允许 Vue 3 + Tailwind CSS。
- 不在配置或界面暴露 `temperature` 及类似采样参数。
- 不在 `config.toml`、日志、`localStorage`、IPC 返回值中出现明文 `api_key`。
- 不修改数据目录以外的系统文件或其它项目目录。

## 4. 隐藏思维链与工具流铁律

1. **思维链永不外显**：模型返回的隐藏推理内容（如 `reasoning_content` 等厂商扩展字段）一律在接入层丢弃，不落盘、不入库、不进日志、不写记忆、不回传界面。
2. **只展示可交付结果**：界面只呈现面向用户的正文、明确的步骤摘要与工具调用结果；任何“内心独白”式内容都不属于产品输出。
3. **工具流可审计但受限**：工具调用必须经过白名单授权，参数与结果可记录；记录中不得夹带密钥、凭据或隐藏推理。
4. **不依赖私有推理字段**：请求协议只使用公开的标准字段；`reasoning_effort` 仅作为公开的思考深度档位透传，不解析厂商私有载荷。
5. **最小权限**：工具与命令按需申请、用完即收；外发、删除、结构变更类操作必须由用户明确确认。

## 5. 分层

```
apps/desktop             Tauri 2 + Vue 3 + TypeScript + Tailwind CSS
  src/                   两步式首次引导卡片（连接模型 → 起名字/头像/人设）/ 极简单窗聊天（ChatShell 编排 + SidebarList + MessageStream + ToolActivityBar + ApprovalCard + SettingsDrawer + MemoryDrawer + AgentAvatar）
  src/composables/       useChatRuntime（全局流事件路由、未读与代次门禁）
  src/utils/             sound（Web Audio 轻提示音）
  src-tauri/             lib.rs 启动、挂载、`tauri-plugin-single-instance` 全局单实例（重复启动不新开进程，直接唤起已有主窗口，含托盘/最小化恢复）与 `uare-asset` 只读协议（`/agent-avatar/<agent_id>` 读取伙伴头像；其余按附件 id 仅放行登记为图片的附件；返回 Content-Type，成功 `private, max-age=31536000, immutable`、错误态 `no-store`）/ runtime.rs 并发任务表、可见性状态机、审批登记与进程内附件暂存队列 / tray.rs 托盘、热键、静止红点与 550ms 双态闪动（三态图标 `OnceLock` 预缓存、单例 `CancellationToken` 闪动器）/ updater.rs 全收口 Rust 侧的静默更新（5 秒后台检查、便携版降级打开下载页、安装版后台下载 + Ed25519 验签、`uare://update_status` 事件）/ commands.rs 纯 IPC 转发与桌面壳（`DesktopApprovalGate` + `DesktopRunnerHooks` + `ReservationGuard`，只负责事件发射、审批交互与注入凭据）
crates/uare-storage      纯同步本地存储层（无网络与异步运行时依赖）
  paths.rs               %APPDATA%\uAre 与 portable.flag 双模式
  bootstrap.rs           rust-embed 首次启动幂等展开（缺失才补齐）
  config.rs              config.toml 强类型读写，拒绝明文密钥；`[provider_profiles]` 按服务商记住上次 `base_url` / `model`
  agents.rs              伙伴资料卡（含可选 `avatar` 文件名与读取时填充的 `avatar_version`）、官方模板列举、按需实例化、切换、已有本地伙伴兼容列举、头像 256×256 中心裁切落盘/清除与改名
  soul_templates.rs      初始人设模板清单（引导学习型 / 空白自定义）读取、套用写入与设置页人设读取/原子保存（`SOUL_MAX_CHARS = 3000`，仅桌面界面可写，不开放 AI 工具）
  vault.rs               Windows Credential Manager 封装：密钥按服务商分槽 `provider.<preset>.api_key`（preset 规范化复用 `is_safe_id`，空或非法回退 `custom`）；旧全局槽 `provider.default.api_key` 仅在活跃入口首次按活跃服务商一次性迁移并随即清理，常规读写/删除严格只操作目标单槽，杜绝跨服务商泄露与删键复活
  db.rs                  SQLite（WAL）多会话、消息、附件索引、记忆修订、工具调用记录、文件修改台账、未读计数、用量日聚合（usage_daily）、Dream 复盘游标（dream_state）与 FTS5 检索（支持空格多词：全词 ≥3 字走 FTS5 AND，短词回退逐词 LIKE AND）
  policy.rs              伙伴 policy.toml 权限策略读写、缺省兜底、总是允许持久化与恢复默认、核心数据自保路径判定（`is_core_data_path` 覆盖 `agents/{id}/notes/` 及其 `.md`，`recall`/`remember` 恒 `Auto`）；`save_skill` 无论 `workspace`/`global` 恒 `Ask` 且不可设为总是允许；`enable_skill`/`disable_skill` 幂等维护 `enabled_skills`
  skills.rs              {data_dir}/skills/<name>/SKILL.md 扫描、frontmatter 解析与按名读取（防路径穿越）；设置页创建/更新技能（名称/说明/正文安全校验、YAML 双引号转义往返一致、同名原子覆写、新技能安全目录 slug + 防重名）与移入系统回收站删除（目录型删整目录、扁平单文件删单文件，支持注入 `trash_fn` 单测）
  workspace.rs           伙伴专属工作区初始化、防重名 slug 与路径规范化/越界校验
  attachments.rs         附件纯内存暂存（StagedBlob：字节 + SHA-256）、blobs/{sha256}.{ext} 去重落盘、图片缩放重编码、文本与 PDF 提取、受控读取（双路径兼容旧版按会话目录）
  memory.rs              伙伴 MEMORY.md 三分区解析、进程内文件锁、容量守卫、隐私过滤、Prompt Injection 轻量拦截、标准化去重、热记忆硬截断（`truncate_memory_for_prompt`，2400 字）与双层撤销
  notes.rs               三页冷本子纯文本存储（`agents/{id}/notes/{journal,lessons,ideas}.md`，每条 `- [YYYY-MM-DD] 内容` ≤300 字）：计数/读取/增删改/搜索（多词命中优先，空查询仅单一本子返最近 N 条）/手动保存/按 `target` 分流撤销
crates/uare-engine       纯 Rust 对话能力层（零 UI 依赖）
  provider.rs            模型服务 10 秒探针、test_and_save_provider（仅 2xx 才写凭据与 config.toml；`api_key` 留空时复用该服务商已存密钥）与 8 秒动态模型列表 list_provider_models（`GET <base_url>/models`，解析 OpenAI 格式 `data[].id` 去空/去重/字典序；原属 uare-storage）
  prompt.rs              系统提示词组装（冷→热排布稳定前缀：SOUL → 身份段「你当前的名字是：{agent.name}。」→ 模型元信息 → 「诚实与边界」铁律 → 文件权限 → 已启用技能 → 当前日期 → 新手引导 → 冷本子计数指针（有条目才出现）→ 长期记忆（经 `truncate_memory_for_prompt` 硬截断），利于 Prompt Cache 命中）、policy 由调用方读一次传入
  sanitizer.rs           双路隐藏思维链流式清洗状态机
  shell.rs               run_shell 子进程执行：tokio::process 零轮询异步读取（512KB 上限、UTF-8）、超时与取消经 tokio::select! 联动 taskkill 强杀进程树
  web.rs                 fetch_url（async）：仅 http/https、传输层自定义 DNS 解析器拦截内网/回环/混合地址（防 DNS Rebinding）、字面量 IP 逐跳复检、最多 5 跳、2MB 流式上限与 HTML 正文提取
  client.rs              OpenAI 兼容流式 SSE（复用全局 reqwest::Client）、tools/tool_calls 多步循环（步数上限取自 `[engine]`）、只读工具波次并发（上限 4，写/删/命令为屏障，写回顺序确定）、110K 启发式滑窗与 400 超长砍半重试、旧工具结果折叠（保留最近 6 条原文）、3 轮确定性熔断、多模态装配与中文报错
  ptc.rs                 内嵌只读 JS 沙箱（rquickjs 0.9，`default-features = false`）：`run_script` 在 `spawn_blocking` 里跑一次性隔离 VM，注入 `Object.freeze` 的 6 只同步只读原语 `uare.list_dir/read_file/search_text/recall/read_skill/fetch_url`（复用 `resolve_tool_path` 边界校验并强制拦截 `is_protected_data_path`），`set_memory_limit(32MB)` + `set_interrupt_handler` 联动取消与墙钟超时（纯计算 10s / 已联网 30s），配额 60 次 `uare.*`、5 次 `fetch_url`、4MB 累计字节、8000 字输出截断，读取不写入防覆写哈希表
  tools.rs               受控工具 12 只（list_dir/read_file/search_text/write_file/delete_file/run_shell/fetch_url/read_skill/save_skill/recall/remember/run_script）：`recall` 只读免批（聚合冷本子与伙伴历史对话，4000 字封顶），`remember` 受控写入但免弹窗（落盘 `memory_revisions` 且 `message_id = 0`，记录 `pending_revision_ids` 与 `wrote_hot_memory`），`save_skill` 需审批确认后原子保存并自动为当前伙伴启用且永不免批，`run_script` 只读免批且恒串行（转发 `ptc.rs` 沙箱，`workspace`/`global` 均可用）；自身 Send+Sync 的异步 ToolSession（policy RwLock / hashes Mutex，阻塞 I/O 走 spawn_blocking）、路径内存写锁、SHA-256 防覆写与回收站删除抽象
  memory_extractor.rs    零成本门控（`PERIODIC_ROUNDS = 6`）与后台记忆抽取器；提示词注入当天日期，recent 条目强制 `[YYYY-MM-DD]` 前缀，发现完结或超 30 天条目主动产出 `remove`
  dream.rs               桌面版事件驱动 Dream 复盘：按 `agent_id` 进程内防重入 Guard；自动门禁 `should_auto_dream`（`auto_remember` + 跨自然日 + 新增用户轮数 ≥ `AUTO_DREAM_MIN_USER_ROUNDS = 6`）；`build_dream_digest` 按会话分组拼净文本（单条 ≤300 字、整体 8000 字封顶从最新保留）；单次 800 token / 35 秒高门槛调用（三段参数降级），解析 JSON 后走 `memory::apply_and_record` 与 `notes::apply_note_op_and_record`（`conversation_id = "__dream__"`、`message_id = 0`），仅成功才推进游标并记 `usage_daily`
  runner.rs              零 UI 依赖的会话编排层：prepare_turn / run_turn / run_memory_extraction、RunnerToolBridge（会话级写入授权、总是允许持久化、审计落库、删除不可免批；`save_skill` 收到 `AllowAlways`/`AllowSessionWrite` 一律降级为仅本次放行且永不持久化）、ApprovalGate 与 RunnerHooks（PersistDecision、`on_memory_updated`）反转依赖、api_key 由调用方注入；`remember` 修订在助手消息落库后经 `attach_memory_revisions_to_message` 绑定真实 `message_id`，本轮 `wrote_hot_memory == true` 时跳过后台自动抽取避免重复写入
templates/default-kit    编译内嵌的官方底模（无隐私、无私人路径）
```

依赖方向单向：`desktop -> uare-engine -> uare-storage`，能力层不依赖任何 UI 或 Tauri。

## 6. 数据目录

```
<data_dir>/
├── config.toml
├── agents/
│   └── default/  agent.toml  SOUL.md  onboarding.md  MEMORY.md  policy.toml  avatar.{png|jpg|webp}（可选）
│       └── notes/  journal.md  lessons.md  ideas.md（三页冷本子，按需创建，不预建空文件）
├── skills/       本地技能目录（预留）
├── workspaces/   伙伴专属工作区（{agent_id}/，静默创建；workspace 权限仅限此处）
└── data/
    ├── chat.db       对话、消息、附件索引、记忆修订（`memory_revisions.target` 区分 memory / journal / lessons / ideas）、用量日聚合 usage_daily 与 Dream 复盘游标 dream_state（SQLite WAL）
    └── attachments/  附件文件
        ├── blobs/              新版去重存储：{sha256}.{ext}（内容寻址，删会话按引用计数清理）
        └── {conversation_id}/  旧版历史附件（只读兼容，仍可读取、分叉拷贝与随会话删除）
    注：暂存区已迁入进程内存（AppState.staged_attachments，FIFO 上限 16）；启动时仍静默清理老版本遗留的 attachments/_staging/。
```

`config.toml` 契约（`schema_version = 1`）：

- `[active]`：`agent_id`、`onboarding_completed`、`setup_completed`（`#[serde(default)]`，与引导完成标记相互独立；旧配置缺字段时若 `onboarding_completed == true` 或 `chat.db` 已有对话记录则自动视为已完成并回写，绝不拉老用户回引导页）
- `[provider]`：`preset`、`base_url`、`model`、`reasoning_effort`（`none | low | medium | high`，默认 `low`）
- `[provider_profiles]`：可选段（`#[serde(default)]`，旧配置缺段无痛反序列化），键为服务商 preset，值为 `ProviderProfile { base_url, model }`，记录各已连通服务商上次保存的连接配置；不保存任何密钥
- `[notifications]`：`sound_enabled`、`flash_enabled`、`toast_enabled`（默认均为 `true`）
- `[memory]`：`auto_remember`（默认 `true`，缺省兼容旧配置）
- `[engine]`：`max_tool_steps`（默认 `60`，最小 `1`）、`max_context_tokens`（默认 `110000`，最小 `4096`）、`circuit_breaker_limit`（默认 `3`，最小 `1`）；旧配置缺段或自定义值过小时自动钳制，界面不暴露这三项参数

反序列化启用 `deny_unknown_fields`；出现 `api_key` 等未知字段即视为配置损坏，拒绝加载。

## 7. 连接与凭据

- 连通测试固定为 `POST <base_url>/chat/completions`，超时 10 秒，请求体 `{"model", "messages":[{"role":"user","content":"hi"}], "max_tokens":1}`；若 400/422 且错误提到 `max_tokens`（GPT-6 / o 系列拒收该字段），自动改用 `max_completion_tokens:1` 重试一次。400/422 的报错会附带上游 `error.message` 摘要，不再吞掉原因。
- `base_url` 规范化：去尾部 `/`，并折叠误贴的 `/chat/completions` 后缀。
- 仅当探针返回 2xx 才写入凭据与配置；失败一律映射为大白话中文错误且零写入。
- 凭据位置：Service `uAre.desktop`，按服务商分槽 User `provider.<preset>.api_key`（`preset` 规范化复用 `is_safe_id`，仅允许 ASCII 字母/数字/`-`/`_`、≤64，空或非法回退 `custom`）；旧单槽 `provider.default.api_key` 只在活跃入口（`load_active_provider_api_key` / `has_active_provider_api_key` / `list_saved_presets` / 活跃服务商保存复用密钥）首次一次性迁移到活跃槽并随即清理旧槽；`load_provider_api_key` / `has_provider_api_key` / `delete_provider_api_key` 严格只操作目标单槽、绝不回退读取或牵连删除旧槽。`clear_provider_api_key` 仅删指定服务商槽位，仅当所有已知服务商都无密钥时 `all_cleared = true`；`get_bootstrap_state` 按当前活跃 `provider.preset` 判定 `has_api_key`。
- 动态模型列表：`GET <base_url>/models`（`Authorization: Bearer <key>`，8 秒超时），解析 OpenAI 格式 `{"data":[{"id":"..."}]}`，去空、去重、字典序返回；失败一律返回空列表，前端静默退回静态推荐模型，绝不阻塞服务商切换。

## 8. 阶段

- **Phase 1A**：仓库骨架、双底模、路径与配置、凭据隔离、6 个 IPC、两个最小视图。
- **Phase 1B-1**：多会话 SQLite 存储与 FTS5 检索、`uare-engine` 流式对话、双路隐藏思维链清洗、思考深度映射与 400 自动降级、毫秒打断、大白话报错、630×640 双栏主界面与 420×640 侧栏收折。
- **Phase 1B-2A**：结构拆分、多会话后台并发（上限 4）、全局 `uare://stream` 事件路由、`unread_count` 未读角标、托盘常驻与红点、`Alt+Space` 热键、任务栏闪烁与 Web Audio 轻提示音。
- **Phase 1B-2B（v0.1 收官）**：多模态附件本地存储与预处理、`message_attachments` / `memory_revisions` 表、结构化 `MEMORY.md` 成长记忆与双层撤销、后台记忆抽取与 `uare://memory_updated`、提示词模型元信息、提示音增益调整。
- **Phase 1B 其余**：Windows Toast 弹窗真实触发。
- **Phase 2A**：伙伴专属工作区与 `policy.toml` 双层权限闸门、5 项受控文件工具（写锁 + 乐观哈希防覆写 + 回收站删除）、OpenAI 兼容 `tools`/`tool_calls` 多步循环（8 步上限与 400 降级）、协程挂起审批（5 分钟超时/取消联动/后台提醒）、内联审批卡与折叠执行条。
- **Phase 2B-1（TASK-UARE-007）**：`[engine]` 配置段与钳制（60 步 / 110000 Token / 3 轮熔断，界面零参数）；启发式 Token 估算滑窗与 400 超长砍半静默重试；连续失败、原地打转、同文件拉锯三条确定性熔断；`conversations` 幂等追加 `parent_conversation_id`、`forked_from_message_id` 并支持从任意历史气泡事务级分叉（克隆消息、工具调用与附件文件，溯源标题实时 JOIN，零 `memory_revisions` 副作用）。
- **Phase 2B-2（TASK-UARE-008）**：`run_shell` 受控命令执行（仅全局可见、超时/取消强杀进程树、输出截断）、`fetch_url` 轻量网页正文抓取（SSRF 校验与逐跳重定向复检、2MB 上限）、`SKILL.md` 两段式渐进加载（系统提示仅列已启用技能索引 + `read_skill` 按需读全文）、「总是允许」持久化审批与恢复默认审批。
- **Phase P1 性能优化（TASK-UARE-P1-PERF）**：Prompt Cache 冷热重排与内存滞回滑窗锚点（`window_anchors`，高水位 100% 触发、一次性回落至约 70% 低水位）、旧工具结果条件折叠（仅折叠第 6 条之前的 `role: "tool"`，保留 `tool_call_id` 配对）；LLM 共用 `OnceLock` 单例 `reqwest::Client`，`fetch_url` 以自定义 `Resolve` 在 DNS 解析层拦截非公网地址；`ToolSession` 异步化与只读波次并发；`send_message` 经 `SendAck.user_message` 增量返回落库用户消息，前端取消发送后整表重载与无谓 `switch_agent` 写盘。
- **Phase P2-A（TASK-UARE-P2A）**：`uare-storage` 彻底剥离 `reqwest`/`tokio` 回归纯同步层，探针迁入 `uare-engine/src/provider.rs`；附件暂存迁入进程内存，新附件按 SHA-256 落 `data/attachments/blobs/{sha256}.{ext}` 去重（分叉零拷贝复用、删会话按引用计数清理、兼容旧版 `{conversation_id}/` 路径）；Tauri 注册 `uare-asset` 只读协议替代前端 Base64 预览；`file_audit_logs` 加 500 条滚动上限并移除审批前跨伙伴 24 小时查询；全仓 ASCII 安全 ID 校验收敛为 `uare_storage::is_safe_id`。
- **Phase P2-B（TASK-UARE-P2B）**：会话编排下沉 `uare-engine::runner`（零 Tauri 依赖，`api_key` 由调用方注入），`commands.rs` 瘦身为纯 IPC 转发与桌面适配壳；最近 3 轮用户图片收敛为 `ACTIVE_IMAGE_USER_ROUNDS` 单一事实源；`client.rs` 400 重试折叠载荷同步写回收口；补齐脱离 Tauri 的引擎端到端集成测试。
- **Phase P2-C（TASK-UARE-UX-AVATAR-ONBOARDING）**：`config.toml` `[active]` 增量追加 `setup_completed`；`agent.toml` 增量追加可选 `avatar`（仅文件名）并由读取时 mtime 填充 `avatar_version`；`uare-asset` 新增 `/agent-avatar/<agent_id>` 只读路由；伙伴头像上传（`image` crate 中心方裁 256×256，含透明通道存 PNG，其余 85% JPEG，原子落盘并清理旧扩展名）、清除与改名 IPC；`prompt.rs` 身份段注入当前名字；模板 `SOUL.md`/`onboarding.md` 去除「小芽」硬编码，默认名仅在引导留空或跳过时启用；首次引导改两步式（连接模型 → 起名字/头像/人设）并支持清除本地密钥回到引导；任务栏/输入区改 WeChat 风格贴底滚动与「回到底部」悬浮胶囊。零新依赖、零 DB Schema 变更、无自动更新。
- **Phase P2-D（TASK-UARE-UPDATER-TRAY）**：接入官方 `tauri-plugin-updater`，更新流程全收口 Rust 侧（`updater.rs`：启动 5 秒后后台静默检查、便携版发现新版只进 `PortableAvailable` 并打开下载页、安装版自动后台下载 + Ed25519 验签后进 `ReadyToRestart`、`uare://update_status` 事件与 4 个极简 IPC）；签名发布分离：`tauri.conf.json` 保持 `createUpdaterArtifacts = false`（本地无私钥可编译），CI 用 `tauri.release.conf.json` 叠加开启并注入 `TAURI_SIGNING_PRIVATE_KEY(_PASSWORD)`；托盘图标新增 `unread ↔ 全透明` 双态 550ms 闪动（单例 `CancellationToken`，5 处严格停闪），窗口仍可见但失焦继续闪任务栏、藏入托盘改为闪托盘图标；前端只在 `⋯` 亮绿点、设置页底部加版本区，无催更弹窗。
- **Phase P1-A（TASK-UARE-P1A-MEMORY-CORE）**：四层记忆底座——热记忆护栏（标准化去重、轻量 Prompt Injection 拦截、注入硬截断 2400 字）、三页冷本子 `notes.rs`、`memory_revisions.target` 幂等迁移、新工具 `recall` / `remember`（工具集 8→10，免审批卡）、`prompt.rs` 冷区「诚实与边界」铁律 + 冷本子计数指针、`policy.rs` 核心数据自保扩展到 `notes/*.md`、记忆抽屉四分页与滚动条/文本溢出修复、`MessageStream` 撤销前缀按 `target` 分流。
- **Phase P1-B（TASK-UARE-P1B-DREAM-REVIEW）**：桌面版事件驱动 Dream 复盘——`chat.db` 增量建 `dream_state` 游标表；`uare-engine/src/dream.rs` 按 `agent_id` 防重入、自动门禁（跨自然日 + 6 轮用户消息 + 自动记忆开启）、8000 字全景 Digest、单次高门槛复盘调用（热记忆清理/合并，冷本子只记里程碑/教训/点子），成功才落盘并推进游标；启动 8 秒后静默尝试 + `MemoryDrawer` 自动记忆卡片内「整理复盘」按钮与极轻灰 `上次整理` 日期；顺手收口 P1-A 五条 P2（`recall` 纳入只读并发白名单、`parse_line` 只认 `* ` 前缀、跨页搜索按 `(matched, date, idx)` 降序、`search_agent_history` 多词查询、注入正则只拦后接角色劫持词的句式）。
- **Phase P2（TASK-UARE-P2-SKILL-SOUL）**：工具集 10→11 新增受控 `save_skill`（恒需内联审批，`workspace`/`global` 均可用且永不可「总是允许」或「本轮允许改文件」；确认后落盘并自动为当前伙伴启用）；设置抽屉升级为人设可视化微调（前 3 行预览 + 编辑上限 3000 字，界面直写、不开放 AI 工具）与技能卡片内新建/查看/编辑/回收站删除（保存后自动启用，删除从 `enabled_skills` 摘除）；`ApprovalCard` 为保存技能渲染专属友好文案且仅「暂不保存 / 保存并启用」两键；零新增依赖、零 SQLite Schema 变更。
- **Phase P3（TASK-UARE-P3-PTC-SINGLE-INSTANCE）**：核心工具集 11→12，新增只读免批 `run_script`——内嵌 `rquickjs` 0.9（`default-features = false`，MSVC 零额外系统软件编过）JS 沙箱 `ptc.rs`，模型一段脚本同步编排 6 只只读原语（`list_dir`/`read_file`/`search_text`/`recall`/`read_skill`/`fetch_url`）一次返回精炼结果，替代逐个反复调用单文件工具；`spawn_blocking` 一次性隔离 VM + `Object.freeze(uare)` + 32MB 内存上限 + 取消/墙钟超时中断（纯计算 10s、已联网 30s）+ 60 次/5 次/4MB/8000 字四层配额，读取不写防覆写哈希表、强制拦截核心数据路径；`runner.rs` 对 `run_script` 恒串行（`is_parallel_safe = false`），冷区「诚实与边界」新增一句批量整理引导；桌面壳接入官方 `tauri-plugin-single-instance`（Builder 第一个插件注册，重复启动唤起已有主窗口，零新前端依赖、零 SQLite Schema 变更）。
- **v0.2+**：记忆、技能、卡片等扩展，均须先过本宪法红线审查。

## 9. 变更纪律

- 先核查现状，再增量修改；不覆盖用户文件，不顺手重排目录。
- 任何新增顶层目录或 crate，必须先更新本文并说明阶段归属。
- 每次改动以真实命令输出为准：`cargo fmt --check`、`cargo check`、`cargo test`、前端 `typecheck` / `build`、Tauri 本地验证。

## 10. 决策记录

- Phase P3（TASK-UARE-P3-PTC-SINGLE-INSTANCE）：JS 引擎锁定 `rquickjs 0.9.0`（`default-features = false`，无 features；Windows MSVC 下 `cargo check -p uare-engine` 一次编过，无需 LLVM/libclang，不回退 boa_engine）；`run_script` 恒 `ToolPolicyAction::Auto`（`workspace`/`global` 双模式免审批卡）且不进入 `is_askable_tool`，`GlobalPolicy::action_for` 在「总是允许」语义之外单列只读兜底；沙箱仅注入 6 只同步只读原语，全部经 `resolve_tool_path` 边界校验并额外强制 `is_protected_data_path` 拦截（`chat.db`/`config.toml`/`MEMORY.md`/`notes/` 等核心数据只能走 `recall`/`read_skill`），`uare.read_file` 不向 `ToolSession` 防覆写哈希表写入任何记录；固定硬限制 `PTC_PURE_TIMEOUT_SECS=10`、`PTC_NET_TIMEOUT_SECS=30`（首次 `fetch_url` 后 deadline 上抬）、`PTC_MEMORY_LIMIT_BYTES=32MB`、`PTC_MAX_CALLS=60`、`PTC_MAX_FETCH_CALLS=5`、`PTC_MAX_TOTAL_BYTES=4MB`、`PTC_MAX_OUTPUT_CHARS=8000`（截断附「（输出过长，已截断）」）、`PTC_MAX_CODE_CHARS=24000`；代码包裹 `(function(){ … })()` 支持直接 `return`，对象/数组自动紧凑 `JSON.stringify`，`console.log` 与返回值合并输出；`runner.rs` 将 `run_script` 排除出并发白名单（串行执行防多脚本叠加内存），`running_summary` 显示「正在批量整理」；桌面壳以 Builder 第一个插件接入 `tauri-plugin-single-instance = "2"`，回调直接复用 `tray::show_main_window` 唤起主窗口；新增依赖仅 `rquickjs` 与 `tauri-plugin-single-instance`，零 SQLite Schema 变更、零前端改动、未改 §1–§11 编号。

- Phase P2（TASK-UARE-P2-SKILL-SOUL）：新增 `save_skill` 为第 11 只受控工具（名称 ≤64 字且禁路径分隔符/控制字符，说明 ≤500 字，正文 ≤16000 字，复用 `is_private`/`is_prompt_injection` 拦截），`GlobalPolicy::action_for` 与 `AgentPolicy::action_for` 对其恒返回 `Ask` 且 `is_askable_tool` 不收录，`runner.rs` 收到 `AllowSessionWrite`/`AllowAlways` 一律降级为仅本次放行且不落盘持久化；审批卡对 `save_skill` 只显示「暂不保存 / 保存并启用」；`skills.rs` 的 frontmatter 统一双引号转义保证 `parse_skill_text` 往返一致，同名保存原子覆写原路径以保留辅助脚本，新技能以 ASCII slug + 防重名目录落盘，删除移入系统回收站（Windows/macOS/Linux 各自命令，测试注入 `trash_fn`）；`soul_templates.rs` 新增 `read_soul`/`save_soul`（`SOUL_MAX_CHARS = 3000`，`write_atomic`，不新增任何 AI 工具）并将 `apply_soul_template` 升级为原子写；设置抽屉人设卡片改前 3 行预览 + 「查看与微调」编辑器（计数超限标红禁存），技能卡片内新建/查看/编辑/删除二次确认，界面文案去除 `SKILL.md`/`SOUL.md`/`frontmatter` 黑话；新增 IPC `save_agent_soul`/`get_skill_detail`/`save_skill_manual`/`delete_skill_manual`；零新增 Cargo/npm 依赖、零 SQLite Schema 变更、未改 §1–§11 编号。

- TASK-UARE-MULTI-PROVIDER-MODELS：凭据由单一全局槽升级为按服务商分槽 `provider.<preset>.api_key`（`preset` 规范化复用 `is_safe_id`、≤64、空或非法回退 `custom`）；旧槽 `provider.default.api_key` 首次按活跃服务商一次性迁移并随即清理，此后单槽严格隔离防跨服务商泄露（`load_provider_api_key`/`has_provider_api_key`/`delete_provider_api_key` 只操作目标单槽，活跃入口才是唯一迁移触发点），旧 `save_api_key`/`load_api_key`/`has_api_key`/`delete_api_key` 保留兼容单测；`config.toml` 增量追加 `#[serde(default)] provider_profiles: BTreeMap<String, ProviderProfile>`（仅 `base_url`/`model`，`deny_unknown_fields` 拒绝任何 `api_key` 字段），`test_and_save_provider` 同步写 `cfg.provider` 与 `provider_profiles`，且 `api_key` 留空时调用 `load_provider_api_key(&preset)` 复用本地已存密钥；`uare-engine/src/provider.rs` 新增 `list_provider_models`（复用 `shared_llm_client()`，`GET <base_url>/models`，8 秒超时，解析 `data[].id` 去空去重字典序）；桌面壳所有密钥读取点（`send_message`/`retry_reply`/记忆抽取/`run_dream_now`/自动 Dream/`get_bootstrap_state`）统一按活跃 `cfg.provider.preset` 读取分槽，新增 IPC `get_provider_profiles` / `list_provider_models` / `clear_provider_api_key`（仅当所有已知服务商均无密钥时 `all_cleared = true`）并保留旧 `clear_api_key`；前端 `providers.ts` 每预设补 `models` 静态推荐保底，`SettingsDrawer` 模型页签：已连接服务商下拉选项追加「（已连接）」、切换时回填 `profiles` 或预设默认值、已存密钥时密钥框禁用置灰并清空（placeholder「已保存本地密钥，无需重填」）、「清除当前密钥」仅对已存预留并走内联二次确认且仅 `all_cleared` 才回退引导页、模型栏改为可手输 + 可展开下拉组合框（`max-h-[220px] overflow-y-auto overflow-x-hidden scroll-thin`，已选与推荐置顶、其余按字典序，选中行高亮加粗 + `✓`，动态列表按 preset 会话内缓存、失败静默退回静态清单）；零新增依赖、零主聊天窗按钮、未改 §1–§11 编号。

- TASK-UARE-P1A-MEMORY-CORE：`memory_revisions` 幂等追加 `target TEXT NOT NULL DEFAULT 'memory'`（旧库零新表零新依赖），`MemoryRevision.target` 驱动撤销分流 `notes::undo_revision_any`；新建 `crates/uare-storage/src/notes.rs`（三页冷本子纯文本，日期由调用方注入——`uare-storage` 无 `chrono`，复用 `memory::agent_lock` 进程内锁与原子写）；`tools.rs` 新增只读免批 `recall`（`scope: all|history|journal|lessons|ideas`，`limit` 默认 8 上限 20，输出 4000 字封顶）与受控免弹窗 `remember`（`target: memory|journal|lessons|ideas`，`op: add|replace|remove`，免审批卡 + 回复下方可撤销小条），落盘修订先以 `message_id = 0` 记录，助手消息落库后由 `runner` 绑定真实 `message_id` 并推送 `uare://memory_updated`；本轮用 `remember` 写过热记忆则跳过 `run_memory_extraction` 避免双写；`PERIODIC_ROUNDS` 4→6，`build_extractor_messages` 新增 `today` 日期注入与过滤准则；`prompt.rs` 在模型元信息后新增冷区「诚实与边界」，热区新增冷本子计数指针与 `truncate_memory_for_prompt`；新增 IPC `get_agent_notes` / `save_agent_notes`，`MemoryDrawer` 顶部四格分段（长期记忆 | 纪事 | 教训 | 点子），条目文本 `min-w-0 flex-1 break-words [overflow-wrap:anywhere]`、近期事列表限高 168px 内部滚动、冷本子列表限高 340px，`SettingsDrawer` 滚动容器补 `scroll-thin overflow-x-hidden`；未改任何 `Cargo.toml` / 锁文件 / 依赖，未在主聊天窗新增顶级按钮。

- TASK-UARE-P1B-DREAM-REVIEW：`chat.db` 增量建 `dream_state(agent_id PRIMARY KEY, last_message_id, last_dream_day, last_summary, updated_at)`（`CREATE TABLE IF NOT EXISTS`，不改既有表、零新依赖、不起 24 小时守护进程）；`ChatDb` 新增 `get_dream_state` / `upsert_dream_state` / `list_messages_for_dream`（只取 user/assistant 非空消息，`id DESC LIMIT` 后翻转正序）；新建 `uare-engine/src/dream.rs`（`OnceLock<Mutex<HashSet<String>>>` + RAII Guard 防重入；`should_auto_dream` 门禁；`build_dream_digest` 单条 ≤300 字 / 整体 8000 字保留最新；LLM 复用 `shared_llm_client()` 与 `(Some("none"), false) → (None, false) → (None, true)` 三段降级，800 token / 35 秒；严格 JSON，`memory_ops ≤ 5`、`note_ops ≤ 5`；模型调用成功即静默记 `usage_daily`，LLM 失败或 JSON 解析失败绝不推进游标；落盘复用 `memory::apply_and_record` / `notes::apply_note_op_and_record`，`conversation_id = "__dream__"`、`message_id = 0`）；新增 IPC `get_dream_state` / `run_dream_now`（手动不受跨日与 6 轮门槛限制，无新消息返回 `ran = false`），启动 `setup` 延迟 8 秒静默尝试一次；前端 `api.ts` 新增 `DreamState` / `DreamOutcome` 与 `dreamState` / `runDreamNow`，`MemoryDrawer` 自动记忆卡片内单颗「整理复盘」按钮（`整理中…`）与极轻灰 `上次整理：YYYY-MM-DD`；同步收口 P1-A 五条 P2：`runner.rs` 只读并发白名单加 `recall`，`notes.rs` `parse_line` 收紧为 `strip_prefix("* ")`、`search_notes` 跨页按 `(matched, date, idx)` 降序并移除未用的 `total`，`db.rs` `search_agent_history` 支持空格多词（全词 ≥3 字走 FTS5 AND，短词回退逐词 LIKE AND），`memory.rs` 注入正则要求后接角色劫持词；未改任何 `Cargo.toml` / 锁文件 / 主聊天窗 UI，未改 §1–§11 编号。

- TASK-UARE-UI-LAYOUT-PHILOSOPHY：UI 人机交互哲学正式入宪（新增 §11，不动 §1–§10 编号）；`MessageStream` 滚动容器复用 `scroll-thin`，AI 回复列宽由 `max-w-[78%]` 改为 `max-w-[calc(100%-76px)]`，与左侧头像区（`16px + 28px + 10px = 54px`）严格对称，用户气泡仍为 `max-w-[78%]`；设置入口按心智模型拆流——左下角单齿轮直达「系统设置（模型 / 通用）」，顶栏 `⋯` 专管「伙伴设置（伙伴 / 能力）」，`SettingsDrawer` 新增 `mode?: "partner" | "system"` 并用互斥 `v-if` 链隔离四页签；更新绿点由 `⋯` 迁至左下角齿轮与侧栏收起态 `☰` 按钮，设置内仅在「通用」页签保留；错误横幅「去检查密钥 / 去换个模型」继续走 `openSettings("model")` 直达系统设置 → 模型；零后端、零契约、零依赖改动。

- TASK-UARE-USAGE-TRACKING：`chat.db` 增量新增 `usage_daily` 表（`PRIMARY KEY (day, model)`，向后兼容建表，不改既有表结构、零新依赖）；`uare-storage::db` 新增 `record_usage`（全零输入 no-op、`cached_tokens` 钳位、UPSERT 原子累加）、`get_usage_summary`（今日 / 近 7 天 / 累计三窗口）与 `clear_usage`；`client.rs` 新增 `TokenUsage` 与 `parse_usage_json`（兼容 OpenAI `cached_tokens`、DeepSeek `prompt_cache_hit_tokens` 与兼容网关 `cache_read_input_tokens`，钳位到 prompt），流式末包 `"choices": []` 携带的 `usage` 必须先于 delta 检查解析；`build_body` 增加 `include_usage`，上游 400/422 提及 `stream_options` 时立即摘掉重试、终态兜底前含图路径之外静默降级一次（保持既有 2 次请求断言），拿不到精确 usage 时按字数估算记 `estimated_requests`；`memory_extractor` 新增 `extract_ops_with_usage`（缺 usage 时按 system+user 与输出字数估算），`run_turn` 与记忆抽取静默入账（记账失败不影响主对话）；日期窗口由引擎 `runner::local_usage_dates`（chrono）统一提供，桌面壳零新依赖；新增 IPC `get_usage_summary` / `clear_usage_summary` 与「模型」页签「用量参考」卡片（今日/近 7 天/累计、缓存命中提示、估算兜底提示、内联二次确认清零）；不在聊天窗显示 Token 数字，不做费用换算与图表。

- Phase P2-D（TASK-UARE-UPDATER-TRAY）：更新只用官方 `tauri-plugin-updater`（唯一新增 Rust 依赖，零前端新依赖、不引入 `tauri-plugin-process`），`plugins.updater` 写入已核验公钥、`windows.installMode = "passive"` 与 GitHub Release 官方源 `releases/latest/download/latest.json`；`bundle.createUpdaterArtifacts` 在 `tauri.conf.json` 保持 `false`，CI 追加 `--config src-tauri/tauri.release.conf.json` 才开启签名产物并透传 `TAURI_SIGNING_PRIVATE_KEY(_PASSWORD)`，本地构建无需私钥；`UpdateManager` 托管 `UpdateStatus`（`kind` 标签序列化），`Checking`/`Downloading` 期间重复触发直接返回当前状态，已下载包仅存进程内存；`install_ready_update` 先 `cancel_all` + `deny_all` 再 `install` 并 `restart`；`open_release_page` 白名单仅放行 `https://github.com/ehw013141/uAre/releases` 前缀；`AppPaths::resolve().is_portable` 为真时只进 `PortableAvailable`，绝不下载安装器；静默检查失败保持 `Idle`，手动失败映射大白话；托盘三态图标 `OnceLock` 预缓存（原图 / 红点图 / 全透明帧），闪动器全局单例 `CancellationToken` 550ms 切换，幂等启动，`show_main_window`、主窗 `Focused(true)`、未读归零、关闭闪烁提醒、退出应用 5 处停闪并恢复静态图标；`emit_completion_notice` 改为按 `UiPresenceState::background_alert` 分流（可见但失焦闪任务栏，藏托盘闪托盘图标）；未改版本号（仍 0.1.2）、未改 DB Schema、未改 `capabilities/default.json`、未触碰任何私钥文件。

- Phase P2-C（TASK-UARE-UX-AVATAR-ONBOARDING）：新增 `ActiveConfig.setup_completed: bool` 与 `AgentMeta.avatar/avatar_version`（均 `#[serde(default)]`，旧配置与旧 `agent.toml` 原样反序列化）；`get_bootstrap_state` 返回 `setup_completed`，旧用户 `onboarding_completed == true` 或已有对话时在读取侧自动兼容并回写 `true`；新增 IPC `complete_initial_setup`（写名字并生成对应 greeting、套用人设模板、置 `setup_completed`）、`pick_and_set_agent_avatar`、`clear_agent_avatar`、`update_agent_name`、`clear_api_key`；`uare-asset` 在既有路由前先匹配 `/agent-avatar/<agent_id>`（`is_safe_id` 校验，只认固定文件名 `avatar.{png,jpg,webp}`），错误态下发 `no-store`；头像裁切缩放复用既有 `image` crate，不新增依赖；前端新增 `<AgentAvatar>` 统一首字色块/圆形图片（加载失败自动回退），`MessageStream` 改为贴底吸底滚动（阈值 64px、`ResizeObserver`、禁用平滑滚动）与「↓ 正在回复 / ↓ 回到底部」胶囊；`SOUL.md`/`onboarding.md` 不再写死称呼，默认名「小芽」只在留空或跳过时启用；未改 SQLite 表结构与依赖清单。

- Phase P2-B（TASK-UARE-P2B）：会话编排（准备轮次、流式驱动、工具审批、消息与工具调用落库、后台记忆抽取）从 `apps/desktop/src-tauri/src/commands.rs` 下沉至 `crates/uare-engine/src/runner.rs`，引擎不依赖 `tauri` 也不直接读取凭据（`api_key` 由调用方注入，端到端测试脱离本机凭据管理器）；以 `ApprovalGate`（异步返回 `(approval_id, ApprovalDecision)`）与 `RunnerHooks`（`is_deleting` / `on_phase` / `on_delta` / `on_tool_started` / `on_tool_finished` / `before_persist`）反转依赖，落库前由 `PersistDecision::{Discard, Persist { increment_unread }}` 决定去留（删除竞态零写入）；`RunnerToolBridge` 完整保留会话级写入授权、`AllowAlways` 持久化 `policy.toml`、`file_audit_logs` 与 `delete_file`/`run_shell` 不可免批语义；`budget.rs` 新增 `ACTIVE_IMAGE_USER_ROUNDS = 3` 与 `recent_user_indices`，`client.rs::build_messages` 与滑窗/图片装配共用该单一事实源；`client.rs` 400 重试在 `history_cap == Some(0)` 折叠 `retry_extra` 后同步写回 `turn_extra`，避免重复发送折叠载荷；桌面壳新增 `DesktopApprovalGate` / `DesktopRunnerHooks` 薄适配与 RAII `ReservationGuard` 托管生成位；引擎新增 4 条真实临时库 + 本地 Mock LLM 的端到端集成测试；未改依赖、前端、SQLite 表结构、IPC 契约与事件 payload。

- Phase P2-A（TASK-UARE-P2A）：`uare-storage` 移除 `reqwest` 与 `tokio`，100% 纯同步本地能力层；`probe_provider` 与 `test_and_save_provider` 迁至 `uare-engine/src/provider.rs`（复用 `shared_llm_client()` + 10 秒 `tokio::time::timeout`，保留「仅 2xx 才保存凭据与 config.toml」铁律）；全仓唯一 `is_safe_id`（非空、≤64、ASCII 字母/数字/`-`/`_`），`skills.rs::safe_skill_name` 保持独立不收紧；附件暂存改进程内存 `AppState.staged_attachments`（FIFO 上限 16），发送时按内容哈希落 `data/attachments/blobs/{sha256}.{ext}` 去重，分叉对 blob 直接复用 `rel_path`、删会话按 `message_attachments` 引用计数归零才删物理文件，旧版 `{conversation_id}/` 路径保持只读、分叉拷贝与删除；`uare-asset` 自定义只读协议只放行 `kind == "image"` 的登记附件，返回准确 Content-Type 与 `Cache-Control: private, max-age=31536000, immutable`，`read_attachment_preview` 保留兼容但前端主路径不再调用；`file_audit_logs` 保留写入并在写入后按 rowid 滚动保留最近 500 条，`write_file` 审批前不再查跨伙伴 24 小时记录（`warning` 字段保留为 `None`）；`map_conversation` 仅在预览含换行或 Markdown 残留时回退清洗；未改任何 SQLite 表结构，未新增第三方 crate（SHA-256 复用工作区既有 `sha2`）。

- Phase P1（TASK-UARE-P1-PERF）：系统提示词按「冷→热」重排，`policy` 由调用方读一次以 `&AgentPolicy` 传入；滑窗锚点存于 `AppState.window_anchors`（进程内，删除会话时清理），未触达 `max_context_tokens` 前前缀字节级稳定；`SendAck` 增量加 `user_message`（旧客户端忽略即可）；`uare-engine` 为既有 `tokio` 增加 `"process"` feature，`shell.rs` 改 `tokio::process`；`fetch_url` 不再自建 Tokio 运行时，SSRF 防护不降级（字面量 IP 校验 + DNS 解析器校验 + 逐跳复检）；存储层统一 `update_config` 读-改-写与 `write_atomic` 失败清理，未改表结构与迁移。

- Phase 1B-2A（TASK-UARE-003）：按批准范围接入托盘常驻、任务栏闪烁与单一全局热键 `Alt+Space`（主窗显示/隐藏切换），不构成多窗口工作台；数据库 `conversations` 增加 `unread_count`（幂等迁移默认 0）；关闭按钮改为隐藏到托盘。
- Phase 1B-2B（TASK-UARE-004）：新增 `message_attachments` 与 `memory_revisions` 表（增量建表兼容旧库）；附件文件落盘 `data/attachments/{conversation_id}/`，Base64 不落库；历史图片仅最近 3 条用户消息发送真实 `image_url`；不引入 PNG 卡片、二维码、本机文件工具、`SKILL.md` 加载器或 MCP。
- Phase 2B-2（TASK-UARE-008）：`policy.toml` 增量增加 `enabled_skills`、`global_policy.fetch_url = "auto"` 与 `global_policy.run_shell = "ask"`（均 `serde(default)` 兼容旧配置）；审批决定新增 `allow_always`，命中后持久化对应工具策略为 `auto`，`reset_agent_policy_defaults` 可一键恢复默认并保留 `scope` 与 `enabled_skills`；`run_shell` 在 `workspace` 模式硬拒、仅 `global` 下按策略审批或自动，超时 30 秒默认/120 秒上限并强杀进程树；`fetch_url` 双层 SSRF 校验（发起与每一跳重定向）与 2MB 截断；技能采用「系统提示仅列索引 + `read_skill` 按需读全文」两段加载，且只能读取已启用技能；不引入 PNG 卡片、二维码或 MCP。
- Phase 2B-1（TASK-UARE-007）：`conversations` 增量追加可空列 `parent_conversation_id` 与 `forked_from_message_id`；`parent_title` 由 `LEFT JOIN` 实时查出，原会话删除后自然为 `None`；分叉事务内克隆 `id <= message_id` 的消息、`message_tool_calls` 与附件并物理拷贝至分支专属附件目录，失败即清理目录并回滚；分叉不复制 `memory_revisions`，也不触发记忆提取；本轮不引入 `run_shell`、`fetch_url`、`SKILL.md` 加载器、PNG 卡片或 MCP。
- Phase 2A（TASK-UARE-006）：新增 `message_tool_calls` 与 `file_audit_logs` 表（增量建表兼容 v0.1.0）；伙伴 `policy.toml` 默认 `scope = "workspace"`，`global` 下按 `[global_policy]` 决定自动或审批，任何 scope 均硬拒修改/删除 `{data_dir}` 核心数据；流式事件扩展 `tool_started` / `approval_required` / `tool_finished`；审批仅存内存、按会话取消与超时自动拒绝，`allow_session_write` 仅本轮 `write_file` 有效；不引入 `run_shell`、`fetch_url`、`SKILL.md` 加载器、PNG 卡片或 MCP。

## 11. UI 人机交互哲学

> 总纲：**聊天软件的外壳（安静克制），主力 Agent 的内功**。普通人零学习成本，进阶用户本地明文全透明。

### 五大原则

1. **显性主路径、折叠过程噪音**：高频结果动作（「复制回答 / 创建分支」）常驻气泡底部；隐藏思维链永不外显（见 §4）；2 步及以上的工具调用自动折叠为单行汇总条，不逐条撑开聊天流；消息区保持微信式吸底滚动，新内容不打断阅读。
2. **全界面大白话、隔离工程黑话**：界面不出现 `temperature`、`max_tokens`、`SQLite`、`SOUL.md` 等术语或内部实现名词；报错必须译为大白话中文，并附一键可点击的出口（如「去检查密钥」「去换个模型」）。
3. **可感知、可控制、可反悔的陪伴安全感**：记忆与成长沉淀只在对应回复下挂极轻的「已记住 · 撤销」小条，绝不弹窗邀功；工具权限只读免批、修改与命令走内联审批、删除永不可免批；静默更新只亮绿点，不弹催更窗口。
4. **单窗空间纪律**：默认 `750×760` 单窗双栏，不加多窗口与花哨视觉功能；入口按用户心智模型分流——右上角 `⋯` 管当前伙伴（伙伴 / 能力），左下角齿轮管全局系统（模型 / 通用），统一 Vue 3 + Tailwind 浅色 Token。
5. **能力扩张铁律**：能用对话解决的不新造复杂表单；新能力落进既有容器（设置抽屉的既有页签、消息流、审批卡），不随版本演进在主窗堆积按钮。

### 六条 UI 一票否决红线

- 禁在界面暴露工程术语与采样参数（`temperature`、`max_tokens` 等）。
- 禁外显隐藏思维链或任何「内心独白」式内容。
- 禁多窗口、催更弹窗与无故模态打断。
- 禁把多步工具调用平铺展开撑爆聊天流。
- 禁无序拉长设置抽屉或新增零碎入口。
- 禁引入第二套 UI 框架或孤立样式（前端只允许 Vue 3 + Tailwind CSS，见 §3）。
