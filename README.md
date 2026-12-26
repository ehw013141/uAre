<div align="center">

<img src="apps/desktop/src-tauri/icons/icon.png" width="112" alt="uAre icon" />

# uAre

**一个把骨架做轻的本地桌面 AI Agent 聊天客户端**

像聊天软件一样顺手，而不是另一个 IDE 或参数控制台。

[中文](#中文) · [English](#english)

</div>

---

<a id="中文"></a>

## 中文

### 为什么做 uAre？

很多桌面 AI 工具越做越重：左边是复杂的文件树，中间是层层叠叠的面板，右边是一堆滑块和开关。写代码时 IDE 很好用，但日常想找个本地 AI 搭子聊两句、顺手帮忙整理文件、查网页、跑两条命令时，打开一个重型工作台未免太有负担。

`uAre` 的初衷很单纯——吸取轻量工具的交互克制与工程型 Agent 的底层纪律，**只把核心骨架焊牢，把界面做回一个干净的 IM 聊天窗口**：

- **表层极简**：零多余控制台，所有操作尽量收敛为聊天流里的折叠执行条与审批卡片，打开即聊。
- **底层稳健**：多步工具循环、双门权限模型、上下文预算滑窗、3 轮确定性熔断全沉在 Rust 引擎里默默兜底。
- **纯本地、纯文本资产**：数据 100% 留在本机，无账号绑定与云同步（仅将对话发送至你自行配置的模型接口）；人设（`SOUL.md`）、记忆（`MEMORY.md`）、技能（`SKILL.md`）与配置（`config.toml` / `policy.toml`）全是可读可改的纯文本文件。
- **把能力留给共创**：不提前堆砌大而全的功能面板，把骨架立稳后，剩下的习惯、记忆与技能，留给你和你的 Agent 在日常使用中一步步长出来。

### 核心特性

- **轻量原生桌面端**：基于 Rust + Tauri + Vue 3 + SQLite 构建，原生系统托盘、极简微圆角 IM 界面。
- **单 Agent 起步与「引导学习型」初始底色**：出厂默认只初始化 1 个伙伴，提供「引导学习型」与「空白自定义」两套初始人设模板。引导型模板不教你软件按钮怎么点，而是在帮你干活的过程中，循序渐进带你养成指挥 AI Agent 的协作习惯，熟练后自动退场。
- **透明可控的本地记忆**：基于纯文本 `MEMORY.md` 沉淀长期偏好与事实，记忆写入附带轻提示与一键撤销。
- **双门权限模型与行内审批卡**：
  - **专属空间（默认）**：伙伴只能在独立沙盒目录内自由读写文件，免打扰且物理安全，默认禁用终端命令。
  - **全局可见（需二次确认开启）**：允许只读本地文件；涉及**写入文件、移入回收站、执行命令**时弹出聊天流内审批卡（含 Diff 或完整命令预览），支持「允许这一次 / 本轮允许改文件 / 总是允许 / 拒绝」，并可在设置中一键恢复默认审批。
- **内置实用工具链**：
  - 文件读写与检索（`list_dir` / `read_file` / `search_text` / `write_file` / `delete_file`，删除走系统回收站）
  - 受控命令执行（`run_shell`，支持超时强杀子进程树与取消联动）
  - 网页正文抓取（`fetch_url`，内置 DNS/重定向每跳 SSRF 防护与正文提取）
  - 渐进式技能加载（`read_skill`，支持 `skills/<name>/SKILL.md` 或平铺 `skills/<name>.md`，仅向提示词注入轻量索引以保住 Prompt Cache）
- **引擎韧性护栏**：默认 60 步工具上限、110K 启发式上下文滑窗（遇小窗口模型 400 超长自动砍半重试）、3 轮确定性熔断（防连续报错、原地打转、同文件反复改坏死磕）。极客用户可直接编辑 `config.toml` 调整，界面零参数噪音。
- **任意气泡创建分支**：悬停任意历史消息即可一键「创建分支」，克隆分叉点前的完整上下文与独立附件拷贝，随时另开思路试错，父子会话互删互不干扰。

### 快速开始

> 当前主要面向 **Windows** 桌面环境构建与验证。

#### 环境依赖

- [Rust](https://www.rust-lang.org/)（包含 `cargo`）
- [Node.js](https://nodejs.org/) 与 `pnpm`
- Windows WebView2 运行时（Windows 10/11 通常已内置）

#### 拉取与运行

```bash
git clone https://github.com/ehw013141/uAre.git
cd uAre/apps/desktop
pnpm install

# 开发模式启动
pnpm tauri dev

# 打包本地独立可执行程序 / 安装包
pnpm tauri build
```

#### 首次使用

1. **配置模型**：启动后点击右上角 `⋯` 打开设置抽屉，填入兼容 OpenAI 接口的服务地址、模型名称与 API Key。
2. **开始对话**：默认处于安全隔离的「专属空间」模式，直接发消息或拖入文件即可开始协作。
3. **开启更多能力（按需）**：
   - 需要处理电脑其他目录的文件或跑命令时，在设置抽屉的「文件权限」中切换为 **全局可见**。
   - 需要挂载技能时，在设置抽屉点击 **打开技能目录**，放入含 `SKILL.md` 的文件夹（或单个 `.md` 技能文件），勾选启用即可。

### 本地数据目录

所有配置、对话记录与纯文本资产均保存在本地 **`%APPDATA%\uAre\`**（可在资源管理器地址栏直接输入回车直达）：

```text
%APPDATA%\uAre\
├── config.toml            # 模型配置与 [engine] 引擎上限参数
├── agents\
│   └── default\
│       ├── agent.toml     # 伙伴基础信息
│       ├── SOUL.md        # 伙伴人设底色
│       ├── onboarding.md  # 引导学习流程状态
│       ├── MEMORY.md      # 长期记忆（纯文本可手改）
│       └── policy.toml    # 权限范围、工具策略与已启用技能
├── data\
│   ├── chat.db            # 本地 SQLite 对话与工具审计记录
│   └── attachments\       # 按会话隔离的附件目录
├── skills\                # SKILL.md 技能文件夹或平铺 .md 文件
└── workspaces\
    └── default\           # 默认伙伴的专属安全空间
```

高级用户可在 `config.toml` 中自定义引擎护栏参数：

```toml
[engine]
max_tool_steps = 60
max_context_tokens = 110000
circuit_breaker_limit = 3
```

### 技术架构

- `crates/uare-storage`：本地路径解析、配置/策略/记忆/技能读写、SQLite 存储与分支事务
- `crates/uare-engine`：OpenAI 兼容流式客户端、多步工具循环、上下文滑窗预算、3 轮熔断器、受控 Shell 与 SSRF 网页抓取
- `apps/desktop`：Tauri Rust 桥接层（审批协程、流式事件、系统托盘）+ Vue 3 / TypeScript 轻量 IM 前端

---

<a id="english"></a>

## English

### Why uAre?

Most desktop AI apps grow heavier over time—crowded with IDE file trees, nested control panels, and endless parameter sliders. While great for heavy coding, opening a full workbench just to chat with a local AI companion, organize a few files, fetch a web page, or run quick tasks creates unnecessary friction.

`uAre` is built on a simple principle: **keep the bones light**. It combines the calm simplicity of a lightweight instant messenger with the engineering discipline of a capable local agent runtime:

- **IM-First Minimalism**: No cluttered dashboards or geek sliders. Agent actions appear cleanly inline as collapsible activity bars and ephemeral approval cards.
- **Solid Rust Core**: Multi-step tool execution, dual-gate permissions, sliding context budgets, and a 3-strike circuit breaker run quietly under the hood.
- **100% Local & Plain-Text Assets**: Data stays on your machine with no account binding or cloud sync—conversations go only to the model endpoint you configure. Personas (`SOUL.md`), memory (`MEMORY.md`), skills (`SKILL.md`), and configs (`config.toml`, `policy.toml`) live locally as transparent plain-text files.
- **Room to Grow Together**: Instead of hardcoding dozens of rigid features upfront, `uAre` nails the core skeleton so new workflows and skills can evolve naturally through conversation.

### Key Features

- **Native Lightweight Desktop App**: Built with Rust, Tauri, Vue 3, and SQLite, featuring system tray integration and a crisp IM layout.
- **Single-Agent Bootstrap & Guided-Learning Starter**: Starts cleanly with a single default agent and two starter persona templates (**Guided Learning** and **Blank Custom**). Rather than lecturing about UI menus, the guided template helps you get real tasks done while gently building AI Agent collaboration habits—and steps back automatically once you're fluent.
- **Transparent Local Memory**: Persists long-term preferences and facts in plain-text `MEMORY.md` with inline undo support.
- **Dual-Gate Permissions & Inline Approval Cards**:
  - **Workspace Mode (Default)**: Hassle-free file read/write inside an isolated sandbox folder; blocks out-of-bounds paths and disables shell execution.
  - **Global Mode (Explicit Opt-in)**: Allows silent read access across local directories while gating **file writes, Recycle Bin deletions, and shell commands** behind inline approval cards (with diff/command previews, *Allow Once / Allow Session / Allow Always / Deny*, and one-click policy reset).
- **Built-in Toolset**:
  - Local file operations (`list_dir`, `read_file`, `search_text`, `write_file`, `delete_file` via OS Recycle Bin)
  - Controlled shell execution (`run_shell` with UTF-8 output, timeout enforcement, cancellation, and process-tree termination)
  - Web content fetching (`fetch_url` with DNS/redirect SSRF protection and lightweight text extraction)
  - Progressive `SKILL.md` loading (`read_skill` supporting both `skills/<name>/SKILL.md` directories and flat `skills/<name>.md` files; injects only lightweight index entries into the system prompt to preserve Prompt Cache)
- **Engine Guardrails**: Defaults to 60 max tool steps, a 110K heuristic context window (with automatic half-window retry on HTTP 400 context-overflow errors), and a deterministic 3-strike circuit breaker (catching consecutive failures, identical loops, and repeated failing edits to the same file). Power users can tune limits directly in `config.toml`.
- **Conversation Branching**: Hover any message bubble and click **Create Branch** (`创建分支`) to fork into an independent conversation carrying all prior context and physically isolated attachment copies.

### Quick Start

> Currently built and tested primarily on **Windows**.

#### Prerequisites

- [Rust](https://www.rust-lang.org/) (`cargo`)
- [Node.js](https://nodejs.org/) & `pnpm`
- Windows WebView2 Runtime (pre-installed on modern Windows 10/11)

#### Clone & Run

```bash
git clone https://github.com/ehw013141/uAre.git
cd uAre/apps/desktop
pnpm install

# Run in development mode
pnpm tauri dev

# Build standalone executable / installer
pnpm tauri build
```

#### First Launch

1. **Configure Model**: Click `⋯` in the top-right corner to open Settings, then enter your OpenAI-compatible base URL, model name, and API key.
2. **Start Chatting**: Your agent starts safely inside its dedicated Workspace—send messages or attach files right away.
3. **Unlock More When Needed**:
   - Switch File Scope to **Global** (`全局可见`) in Settings if you want the agent to access folders outside its sandbox or run shell commands.
   - Click **Open Skills Folder** (`打开技能目录`) in Settings, drop in a skill folder containing `SKILL.md` (or a standalone `.md` skill file), and toggle it on.

### Local Data Directory

All configuration, SQLite history, and plain-text assets are stored locally under **`%APPDATA%\uAre\`**:

```text
%APPDATA%\uAre\
├── config.toml            # Model settings & [engine] guardrails
├── agents\
│   └── default\
│       ├── agent.toml     # Agent metadata
│       ├── SOUL.md        # Agent persona
│       ├── onboarding.md  # Guided-learning onboarding state
│       ├── MEMORY.md      # Long-term memory (plain text)
│       └── policy.toml    # Scope, tool approvals & enabled skills
├── data\
│   ├── chat.db            # Local SQLite database & audit logs
│   └── attachments\       # Per-conversation isolated attachments
├── skills\                # SKILL.md folders or flat .md skill files
└── workspaces\
    └── default\           # Isolated sandbox workspace
```

Engine guardrails can be customized in `config.toml`:

```toml
[engine]
max_tool_steps = 60
max_context_tokens = 110000
circuit_breaker_limit = 3
```

### Architecture Overview

- `crates/uare-storage`: Local path resolution, TOML/Markdown asset management, SQLite persistence, and transactional conversation forking.
- `crates/uare-engine`: OpenAI-compatible streaming client, multi-step tool loop, sliding context budget, 3-strike circuit breaker, controlled shell runner, and SSRF-safe web fetcher.
- `apps/desktop`: Tauri Rust backend (approval registry, streaming IPC, tray notifications) + Vue 3 / TypeScript IM frontend.
