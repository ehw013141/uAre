<div align="center">

<img src="apps/desktop/src-tauri/icons/icon.png" width="112" alt="uAre icon" />

# uAre

**一个把骨架做轻的本地桌面 AI 伙伴**

像聊天软件一样顺手，而不是另一个 IDE 或参数控制台。

[![release](https://img.shields.io/github/v/release/ehw013141/uAre?color=%231e9e55&label=release)](https://github.com/ehw013141/uAre/releases/latest)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](LICENSE-MIT)

[中文](#中文) · [English](#english) · [下载安装包](https://github.com/ehw013141/uAre/releases/latest) · [架构宪法](ARCHITECTURE.md)

</div>

---

<a id="中文"></a>

## 中文

### 先说说它是干嘛的

打开一个聊天窗口，对面是「小芽」——一个住在你本地的 AI 伙伴。图标上那个聊天气泡的尾巴，长出来就是一片小芽。

你可以跟它闲聊，也可以让它读你电脑里的文件、写草稿、查网页、跑两条命令；每次要动真格的东西（写文件、删文件、跑命令），它都会先递上一张卡片让你点头。就这样，没有文件树，没有面板墙，也没有一排你懒得看的滑块。

![uAre 主界面](apps/desktop/screenshots/chat.png)

### 为什么会有 uAre

桌面 AI 工具越做越重：左边一堆文件树，中间层层叠叠的面板，右边一串滑块和开关。写代码时 IDE 当然好用，可很多事根本没那么正式——**找个人把想法捋一捋、顺手整理一个文件夹、查篇资料、跑个小脚本**——为这些开一整台重型工作台，太累了。

uAre 的想法很单纯：**把底下的骨架焊牢，把界面做回一个干净的聊天窗口。**

- **表层极简**：所有操作收敛成聊天流里的折叠执行条和审批卡片，打开即聊。
- **底层稳健**：多步工具循环、双门权限、上下文预算滑窗、3 轮确定性熔断，全沉在 Rust 引擎里默默兜底。
- **纯本地、纯文本资产**：数据 100% 留在本机，无账号、无云同步（只有对话会发往你自己配的模型接口）。人设 `SOUL.md`、记忆 `MEMORY.md`、技能 `SKILL.md`、配置 `config.toml` / `policy.toml`，全是打开就能改的纯文本。
- **把能力留给共创**：不提前堆大而全的面板，骨架立稳，习惯、记忆和技能留给你和它日常里慢慢长出来。

### 几个日常会碰到的瞬间

**它先在自己的房间里动手。**
刚装上时，小芽的活动范围是「专属空间」——`%APPDATA%\uAre\workspaces\default\` 这一个文件夹，里面随便翻，出界一律拒掉，终端命令默认不开。要它看别处、跑命令，得你亲自去设置里切到「全局可见」。

**动真格之前，先递一张卡。**
即使切到「全局可见」，**写文件、移进回收站、执行命令**也一律弹审批卡，带着 Diff 或完整命令给你看：允许这一次 / 本轮允许改文件 / 总是允许 / 拒绝。手滑点了「总是允许」也没事，设置里一键恢复默认审批。

```text
你   ：把 D:\notes 里这三篇纪要合成一份周报
小芽 → [读取文件 ×3]                            ← 折叠执行条，点开看细节
      ┌ 想写入 D:\notes\周报草稿.md ──────────┐
      │ + 本周进展  + 风险  + 下周计划（Diff）  │
      │ [允许这一次] [本轮允许改文件] [拒绝]    │
      └──────────────────────────────────────┘
```

**记忆是一份你随时能打开改的文本。**
长期记忆就是 `MEMORY.md`，按「关于你 / 偏好与习惯 / 近期事」三块记，纯文本，手改随你。聊天里它顺手记下的每一条，都能一键撤销。

<img src="apps/desktop/screenshots/settings.png" width="460" alt="uAre 设置抽屉" />

**聊歪了就开分支。**
鼠标停在任意一条历史消息上，点「创建分支」，从那儿岔出一条带着完整上下文和独立附件拷贝的新会话；原会话留着，父子互删互不干扰。

**有些顺手的小事。**
托盘常驻，`Alt+Space` 呼出 / 收起主窗；新消息落地有托盘红点、任务栏闪烁和一声轻提示音；图片、文本、PDF 附件拖进去或直接粘贴就行；多会话可以后台并发（最多 4 个）各跑各的，侧栏挂未读角标。

**该拦的它自己会拦。**
默认 60 步工具上限、110K 启发式上下文滑窗（撞上小窗口模型报超长，会自动砍半重试）、3 轮确定性熔断——连续报错、原地打转、同文件反复改坏，都会停手。`run_shell` 超时或取消会连子进程树一起杀掉；`fetch_url` 发起和每一跳重定向都查一遍内网 / 回环地址。这三项参数就在 `config.toml` 的 `[engine]` 里，界面一个滑块都不暴露。

**出厂只给你一个伙伴。**
首次启动只初始化「小芽」这一个伙伴，另配「引导学习型 / 空白自定义」两套初始模板。引导型不教你按钮在哪，而是在帮你干活的过程中顺口带一两句协作习惯，等你熟练了自动退场。

### 手里的工具就这几个，够用就好

- **文件**：`list_dir` / `read_file` / `search_text` / `write_file` / `delete_file`（删除走系统回收站，改动带哈希防覆写）
- **命令**：`run_shell`（仅全局可见时可用，默认 30 秒超时、上限 120 秒，超时或取消强杀进程树）
- **网页**：`fetch_url`（仅 http/https，DNS 与每跳重定向双重 SSRF 拦截，正文提取，2MB 上限）
- **技能**：`read_skill`（`skills/<name>/SKILL.md` 或平铺 `skills/<name>.md`；系统提示里只放一行索引、按需读全文，不浪费 Prompt Cache）
- **模型**：内置 DeepSeek / 火山方舟 / 硅基流动 / NVIDIA NIM（GLM 免费）/ OpenAI 预设，也可填任意 OpenAI 兼容地址

### 它现在不做什么

说清楚免得误会：目前只面向 Windows；不做 MCP、插件市场、多窗口工作台、PNG 卡片渲染；系统 Toast 还没接（配置项先留着）；`temperature` 这类采样参数不暴露。这些不是忘了，是写在[架构宪法](ARCHITECTURE.md)里的红线。

### 安装

**直接下安装包**：去 [Releases](https://github.com/ehw013141/uAre/releases/latest) 下载 `uAre_0.3.2_x64-setup.exe`（或 `.msi`）。

**从源码跑**：

```bash
git clone https://github.com/ehw013141/uAre.git
cd uAre/apps/desktop
pnpm install

pnpm tauri dev     # 开发模式
pnpm tauri build   # 打包独立程序 / 安装包
```

需要：[Rust](https://www.rust-lang.org/)（含 `cargo`）、[Node.js](https://nodejs.org/) + `pnpm`、WebView2 运行时（Windows 10/11 一般自带）。

### 第一次打开

1. **配模型**：右上角 `⋯` 打开设置，选预设（或自定义），填服务地址、模型名、访问密钥，点「测试并保存」——探针通了才写入。
2. **直接聊**：默认待在安全的「专属空间」里，发消息或拖文件进去都行。
3. **按需解锁**：要处理别处的文件或跑命令，在设置里把文件权限切到「全局可见」；想挂技能，点「打开技能目录」，把带 `SKILL.md` 的文件夹（或单个 `.md` 文件）放进去勾选启用。

### 你的数据在哪

全在 `%APPDATA%\uAre\`（资源管理器地址栏输入回车直达）。想便携？把可执行文件放进一个文件夹，旁边放一个空的 `portable.flag`，数据就改落到同级 `./data\`。访问密钥只进 Windows 凭据管理器，任何配置文件、日志、界面回传里都没有明文。

```text
%APPDATA%\uAre\
├── config.toml            # 模型配置与 [engine] 护栏
├── agents\
│   └── default\
│       ├── agent.toml     # 伙伴资料卡
│       ├── SOUL.md        # 人设底色
│       ├── onboarding.md  # 引导流程状态
│       ├── MEMORY.md      # 长期记忆（纯文本，手改随你）
│       └── policy.toml    # 权限范围、工具策略、已启用技能
├── data\
│   ├── chat.db            # SQLite：会话、消息、工具审计
│   └── attachments\       # 按会话隔离的附件
├── skills\                # SKILL.md 技能文件夹 或 平铺 .md
└── workspaces\
    └── default\           # 默认伙伴的专属安全空间
```

高级用户在 `config.toml` 里调引擎护栏：

```toml
[engine]
max_tool_steps = 60
max_context_tokens = 110000
circuit_breaker_limit = 3
```

### 代码怎么分

- `crates/uare-storage`：路径解析、配置 / 权限 / 记忆 / 技能读写、SQLite 存储与分支事务
- `crates/uare-engine`：OpenAI 兼容流式客户端、多步工具循环、上下文预算、3 轮熔断、受控 Shell、SSRF 安全网页抓取
- `apps/desktop`：Tauri 2 Rust 桥接层（审批协程、流式事件、系统托盘）+ Vue 3 / TypeScript 前端

分层约束、阶段记录与不许碰的红线，都在 [ARCHITECTURE.md](ARCHITECTURE.md)。

### License

[MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE)，任选其一。

---

<a id="english"></a>

## English

### What it is

Open a chat window; on the other side is Sprout (`小芽`) — an AI companion that lives on your machine. The tail of the chat bubble in the app icon grows into a little sprout.

Chat with it, or let it read your files, draft documents, fetch web pages, and run a command or two. Whenever it's about to touch something real — writing a file, deleting one, running a shell command — it hands you a card first and waits for your nod. That's it: no file tree, no wall of panels, no sliders you'd rather not read.

![uAre main window](apps/desktop/screenshots/chat.png)

### Why uAre

Desktop AI apps keep getting heavier: file trees on the left, stacked panels in the middle, sliders on the right. An IDE is great for writing code, but most everyday asks are far less formal — *talk a thought through, tidy up a folder, look something up, run a small script* — and opening a full workbench for those feels like overkill.

uAre's idea is simple: **weld the skeleton solid, and make the interface a clean chat window again.**

- **Minimal on the surface**: actions collapse into inline activity bars and approval cards; open it and just talk.
- **Solid underneath**: multi-step tool loop, dual-gate permissions, sliding context budget, and a 3-strike circuit breaker all sit quietly in the Rust engine.
- **Local and plain-text**: 100% of your data stays on your machine, no account, no cloud sync (only conversations go to the model endpoint you configure). Persona `SOUL.md`, memory `MEMORY.md`, skills `SKILL.md`, configs `config.toml` / `policy.toml` — all plain text you can open and edit.
- **Room to grow**: no bloated dashboards shipped upfront. The skeleton holds; habits, memories, and skills grow with you over time.

### A few moments from everyday use

**It works inside its own room first.**
Out of the box, Sprout lives in a *Workspace* — the single folder `%APPDATA%\uAre\workspaces\default\`. Anything outside is refused, shell commands are off. Want it to see other folders or run commands? Switch to **Global** in Settings yourself.

**A card before anything real happens.**
Even in Global mode, **file writes, Recycle Bin deletions, and shell commands** always pop an approval card with a diff or the full command: Allow Once / Allow Session / Allow Always / Deny. Clicked "Always" by accident? One click in Settings restores the defaults.

```text
You    : merge these three notes in D:\notes into a weekly draft
Sprout → [read_file ×3]                          ← collapsible activity bar
        ┌ Write D:\notes\weekly-draft.md ───────┐
        │ + Progress  + Risks  + Next week (diff) │
        │ [Allow Once] [Allow Session] [Deny]     │
        └────────────────────────────────────────┘
```

**Memory is a text file you can edit.**
Long-term memory *is* `MEMORY.md`, split into "About You / Preferences & Habits / Recent Events", plain text, hand-editable. Anything it notes during a chat can be undone in one click.

<img src="apps/desktop/screenshots/settings.png" width="460" alt="uAre settings drawer" />

**Branch when a thread goes sideways.**
Hover any historical message and click **Create Branch** — you get a fork carrying the full prior context and physically copied attachments. The original stays; parent and child delete independently.

**Small conveniences.**
Lives in the system tray; `Alt+Space` toggles the window; tray dot, taskbar flash and a soft chime when a reply lands; drop or paste images, text, and PDFs; up to 4 conversations run concurrently in the background with unread badges in the sidebar.

**It stops itself when it should.**
60 tool steps by default, a 110K heuristic context window (auto-halves and retries when a small-window model reports overflow), and a deterministic 3-strike circuit breaker for repeated failures, spinning in place, or thrashing the same file. `run_shell` kills the whole process tree on timeout or cancel; `fetch_url` re-checks every redirect hop against private and loopback addresses. The three limits live in `[engine]` of `config.toml` — no sliders in the UI.

**One companion out of the box.**
First launch seeds a single persona (`小芽`) with two starter templates — **Guided Learning** and **Blank Custom**. The guided one doesn't lecture about buttons; it drops one collaboration habit at a time while getting real work done, and steps back once you're fluent.

### The toolset is small on purpose

- **Files**: `list_dir` / `read_file` / `search_text` / `write_file` / `delete_file` (via OS Recycle Bin, with hash protection against clobbering)
- **Shell**: `run_shell` (Global mode only, 30s default timeout, 120s max, kills the process tree)
- **Web**: `fetch_url` (http/https only, DNS + per-hop redirect SSRF checks, text extraction, 2MB cap)
- **Skills**: `read_skill` (`skills/<name>/SKILL.md` folders or flat `skills/<name>.md`; only an index line goes into the system prompt, full text loaded on demand to preserve Prompt Cache)
- **Models**: DeepSeek / Volcengine Ark / SiliconFlow / NVIDIA NIM (free GLM) / OpenAI presets, or any OpenAI-compatible endpoint

### What it doesn't do (yet)

To be upfront: Windows only for now; no MCP, no plugin marketplace, no multi-window workbench, no PNG card rendering; system Toast notifications aren't wired up yet (the config key is there); no `temperature`-style sampling knobs. None of that is forgotten — it's written into the non-goals of [ARCHITECTURE.md](ARCHITECTURE.md).

### Install

**Grab an installer**: head to [Releases](https://github.com/ehw013141/uAre/releases/latest) and download `uAre_0.3.2_x64-setup.exe` (or the `.msi`).

**From source**:

```bash
git clone https://github.com/ehw013141/uAre.git
cd uAre/apps/desktop
pnpm install

pnpm tauri dev     # development mode
pnpm tauri build   # standalone executable / installer
```

Requires: [Rust](https://www.rust-lang.org/) (`cargo`), [Node.js](https://nodejs.org/) + `pnpm`, WebView2 runtime (bundled with modern Windows 10/11).

### First launch

1. **Configure a model**: click `⋯` in the top-right, pick a preset (or Custom), enter base URL, model name, and API key, then hit **Test & Save** — nothing is written unless the probe succeeds.
2. **Start chatting**: you're in the safe Workspace by default; type a message or drop in a file.
3. **Unlock more as needed**: switch file scope to **Global** in Settings to touch files elsewhere or run commands; click **Open Skills Folder**, drop in a folder with `SKILL.md` (or a single `.md` skill file), and toggle it on.

### Where your data lives

Everything sits in `%APPDATA%\uAre\` (paste it into Explorer's address bar). Portable mode? Put an empty `portable.flag` next to the executable and data moves to `./data\` beside it. The API key only ever goes into Windows Credential Manager — never config files, logs, or IPC.

```text
%APPDATA%\uAre\
├── config.toml            # model settings & [engine] guardrails
├── agents\
│   └── default\
│       ├── agent.toml     # agent profile
│       ├── SOUL.md        # persona
│       ├── onboarding.md  # guided-learning state
│       ├── MEMORY.md      # long-term memory (plain text)
│       └── policy.toml    # scope, tool policy, enabled skills
├── data\
│   ├── chat.db            # SQLite: conversations, messages, tool audit
│   └── attachments\       # per-conversation attachments
├── skills\                # SKILL.md folders or flat .md skill files
└── workspaces\
    └── default\           # the default companion's sandbox
```

Power users can tune the engine guardrails in `config.toml`:

```toml
[engine]
max_tool_steps = 60
max_context_tokens = 110000
circuit_breaker_limit = 3
```

### How the code is laid out

- `crates/uare-storage`: path resolution, config / policy / memory / skills I/O, SQLite persistence and transactional branching
- `crates/uare-engine`: OpenAI-compatible streaming client, multi-step tool loop, context budget, 3-strike breaker, controlled shell, SSRF-safe web fetcher
- `apps/desktop`: Tauri 2 Rust bridge (approval coroutines, stream events, tray) + Vue 3 / TypeScript frontend

Layering rules, phase history, and the non-goal red lines live in [ARCHITECTURE.md](ARCHITECTURE.md).

### License

[MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE), at your option.
