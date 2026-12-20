# Changelog

All notable changes to Peer Agent are tracked here.

## 0.2.0-rc.1 - 2026-12-20

### 全新纯 Rust 原生桌面预览（`beta` 尝鲜通道）

- **彻底告别 Electron 与 Chromium**：桌面端以纯 Rust 原生重写并同步发布 macOS（Apple 芯片，macOS 14.0+）、Windows（x64，Windows 10/11）与 Linux（x64，GTK 4.14+）三端安装包，彻底移除 Electron、Playwright 与旧版前端外壳。
- **体积、内存与空转能效跃升**：相比上一代桌面包，macOS 生产签名 `.dmg` 安装包体积由约 180–230 MB 大幅缩减至约 53 MB，常驻内存与静置空转处理器占用显著下降，且 macOS Hardened Runtime 保持零 JIT 与零未签名可执行内存豁免。
- **全引擎平权与自主调度**：由自研 **Peer Core** 引擎驱动，与 Claude Code、Codex、OpenCode、Gemini CLI 及社区 ACP 执行器全引擎平权；全局 Peer、项目 Bot（含小猫头像工坊与三态原生托盘）、多 Bot 群聊、工作现场、托管 Git Worktree、离线画布预览、事件等待与定时自动化全面原生化。
- **三端跨代无缝升级与强验签更新**：内置 Ed25519 强验签增量更新引擎与旧版过渡清单桥接，支持 `v0.1.0-rc.55` 与 `v0.1.0` 老用户三端原地升级并完整保留 `~/.peer-agent` 历史数据与系统钥匙串凭据；同步合入 Windows NTFS SQLite WAL 重试修复。

### Highlights (English)

- **All-New Pure-Rust Native Desktop**: Permanently retires Electron, Chromium, and Playwright, shipping pure-Rust native desktop builds simultaneously for macOS (Apple silicon, macOS 14.0+), Windows (x64, Windows 10/11), and Linux (x64, GTK 4.14+).
- **Footprint, Memory & Zero-JIT Hardening**: Compared with the previous desktop shell, the signed macOS `.dmg` shrinks from ~180–230 MB to ~53 MB with significantly lower resident memory, near-zero idle CPU, and macOS Hardened Runtime with zero JIT or unsigned-executable-memory exemptions.
- **Equal Multi-Engine Autonomy at Native Speed**: Powered by **Peer Core** with Claude Code, Codex, OpenCode, Gemini CLI, and ACP agents as equals—bringing global Peer, Project Bots (with cat avatar workshop and three-state native tray), group chats, Work Panel, managed Git worktrees, offline canvas previews, Waits, and Automations to native speed.
- **Seamless Cross-Version Upgrades & Signed Updates**: Adds Ed25519-verified native delta updates alongside transition manifests so `v0.1.0-rc.55` and `v0.1.0` installs upgrade in place while keeping all `~/.peer-agent` history and OS keychain credentials, plus Windows NTFS SQLite WAL retry hardening.

## 0.1.0 - 2026-12-20

### 首个正式版概览（基于 `v0.1.0-rc.55` 基线定稿）

- **全仓文案与站点定稿**：基于经全平台验真的 `v0.1.0-rc.55` 基线，完成双语 README、官网与在线文档站（`docs/`）、npm 包说明、桌面端文案、原生 CLI/TUI 及移动端文案的系统清理，统一 **Peer Core** 命名，清除历史预发布占位、已退役功能说明与内部代号。
- **持久化 AI 同事工作台**：内置全局 **Peer**、按项目绑定的专属**项目 Bot**（支持小猫头像工坊）、2–6 位 Bot 群聊，以及本机异步邮箱、主题广播与独占资源租约协作。
- **全平权多执行引擎**：**Peer Core**（零外部 CLI 依赖）与 Codex CLI、Claude Code、OpenCode、Gemini CLI 及社区 ACP 执行器享有同等体验；支持同一对话中原地无缝切换引擎、模型与思考力度并静默续接上下文，支持异构子执行者派发。
- **任务书与工作现场**：单一连续主聊时间轴搭配右侧「工作现场」，支持编号任务书、托管 Git Worktree 自动隔离与逐行 Diff 审阅、结构化「需要你拍板」决策卡、一次性事件等待、本机定时自动化，以及隔离离线 HTML/SVG 画布实时预览。
- **统一 Rust 原生内核与多端一核**：桌面端（macOS / Windows / Linux x64）、原生终端 TUI 与可脚本化 `peer` CLI 共享同一纯 Rust 原生内核，配套 OS 级沙箱、五阶段生命周期检查、原生浏览器操控、统一渠道额度与用量卡，以及原生 iOS / Android 端到端加密远程访问。
- **升级与发布就绪修复**：自动更新通道上的 `v0.1.0-rc.55` 桌面端可直接毕业升级至 `v0.1.0`；同步修复升级矩阵对正式版 `0.1.0` 的校验逻辑、官网移动端下载直链优先指向正式版 tag，以及 CLI 未知命令提示文案。

### Highlights (English)

- **GA release on the verified `v0.1.0-rc.55` baseline**: Completed a repository-wide copy sweep across bilingual READMEs, website and user guide (`docs/`), npm package docs, Desktop UI, native CLI/TUI, and mobile clients—standardizing **Peer Core** naming and removing legacy preview wording, retired feature copy, and internal codenames.
- **Persistent AI Colleagues Workspace**: Pinned global **Peer**, folder-bound **Project Bots** with avatar workshop customization, 2–6 Bot group chats, and local async inter-Bot mail, topic broadcasts, and resource leases.
- **First-Class Multi-Engine Runtime**: **Peer Core** (zero external CLI dependencies) alongside Codex CLI, Claude Code, OpenCode, Gemini CLI, and community ACP agents, with in-place engine/model/effort switching in the same conversation and heterogeneous worker delegation.
- **Matters & Work Panel**: Continuous main conversation timeline paired with the right-hand Work Panel for numbered Matters, managed Git worktree isolation and line-by-line diffs, structured Needs You decision cards, one-shot event Waits, scheduled Automations, and isolated offline HTML/SVG canvas previews.
- **Unified Rust Core Across Surfaces**: Shared pure-Rust core powering Desktop (macOS, Windows, Linux x64), native TUI, and scriptable `peer` CLI, with OS-level execution sandboxing, five-stage lifecycle checks, built-in browser and Chrome 144+ tab attach, unified Usage & Quotas channel cards, and end-to-end encrypted native iOS/Android remote access.
- **GA Readiness & Upgrade Fixes**: Desktop builds on `v0.1.0-rc.55` using automatic updates graduate directly to `v0.1.0`; fixed upgrade matrix handling for stable `0.1.0`, updated website mobile download resolution to prefer `v0.1.0+` stable tags, and cleaned the CLI unknown-command message.

## 0.1.0-rc.55 - 2026-12-07

### 新增、改进与修复

- 已闭合的 HTML、SVG 和 `::peer-canvas` 文件在对话内离线预览，可切回源码或在工作现场全宽打开。公式与已闭合图表在本机渲染。未闭合内容和超过 512 KB 的内容只显示源码。同一长回复对照中，320 次活动快照收成 2 次画面提交，正文解析从 77.5 毫秒降到 5.6 毫秒。代码高亮离开主线程，长对话只测量可见行。
- 「额度与用量」与「设置 → 使用统计」共用一渠道一卡。综合可用度取最紧的窗口或子池，更紧的卡置顶，点开可下钻。Codex 5 小时窗口使用自己的重置时间。
- 活跃任务书、产出和历史只留在右侧工作现场。收起且仍有活跃任务书时，切换按钮显示中性数字。列表与封面状态一致。同一目标复用进行中的任务书；从未运行且不等待决定的空草稿可由 Bot 清理。多段回复合成一条时间轴，完整过程标题为「全部事件」。
- 输入框「工作树与基线」只记录托管工作树和每个仓库的默认起点，不改主工作目录的当前分支。分段控件改为纯色块，弹出菜单项不再套框，滑块使用中性轨道。只读历史底栏不再留白，也不再误报等待模型就绪。
- 自定义请求头写在连接上，同一连接的模型共用。编辑连接、从目录新建和手动添加都可以填写；给已有连接追加模型以及订阅登录不再单独填写。连接测试的报错会隐去请求头的值。表单比窗口高时可以滚到最后一项。
- 已经确认失效的旧目录保护，会在 Bot 或桌面请求关闭时由本机直接解除。「核查工作区保护」仍可查看还不能自动解除的记录。
- 任务书更新超出长度或条数限制时，把字段、当前字数和上限交回给 Bot 重试，不再中断整段任务。
- 任务规格、交付报告和真实代码改动分别落成 `spec.md`、`report.md` 和 `diff.json`，不再截断。交付卡分为结论、完整报告和可折叠代码改动。不同引擎可以平等协作、续跑，或在同一工作区里交接。命令行和移动端读取同一份记录。
- 内置引擎命名为 Peer Core。工作现场挤窄输入栏时，权限、分支和锁定引擎收成图标，引擎、模型、思考力度和发送按钮仍在一行内完整显示。
- macOS 菜单栏使用歪头实心小猫。空闲、推进中和待你处理分得开，推进中有轻盈微星动效，空闲时不占常驻处理器。点击打开按需加载的深浅主题小浮窗，藏起后收回；右键仍是极简系统菜单。
- 同步官网指南、双语 README 和站点更新日志。

### Highlights (English)

- Closed HTML, SVG and `::peer-canvas` files preview offline in the conversation, with source and a full-width Work Panel handoff. Math and closed diagrams render locally. Unfinished content and anything over 512 KB stay as source. In one long-reply comparison, 320 activity snapshots became 2 frame commits, and body parsing fell from 77.5 ms to 5.6 ms. Highlighting leaves the main thread, and long threads measure visible rows only.
- Usage & Quotas and Settings → Usage share one card per channel. Availability follows the tightest window or pool, tighter cards sort first, and a card opens into that channel’s windows. A Codex 5-hour window keeps its own reset time.
- Active Matters, outputs and history stay in the right-hand Work Panel. A collapsed panel with active work shows a neutral count. The list and cover share one status. The same goal reuses the open Matter, and a never-run draft that is not waiting on you can be cleared. A multi-part reply is one timeline, and the full view is titled All events.
- Worktrees & Baselines records managed worktrees and each repository’s default start without changing the branch in the main checkout. Selected segments are solid chips, popup rows have no nested frame, and sliders use a neutral track. Read-only history no longer leaves a footer gap or reports that the model is still getting ready.
- Custom request headers belong to the connection and are shared by its models. They can be edited on an existing connection, a new catalog connection, or a manual connection. Adding a model and subscription sign-in no longer ask for their own headers. Connection-test errors hide header values, and a tall form scrolls past the footer.
- Directory protection that is already known to be dead is released on this machine when the Bot or Desktop asks to close it. Review workspace protection remains for records that cannot be released automatically.
- A Matter update past a length or count limit returns the field, the current size, and the limit for a retry, instead of stopping the task.
- Specifications, delivery reports, and real code changes are saved as `spec.md`, `report.md`, and `diff.json` without truncation. The delivery card shows the conclusion, the full report, and a collapsible diff. Engines can collaborate, continue a run, or hand off in the same workspace. The command line and mobile apps read the same record.
- The built-in engine is named Peer Core. A narrow composer turns permission, branch, and a locked engine into icons, while the engine, model, effort, and send button stay complete on one line.
- The macOS menu bar uses a tilted solid cat for idle, in progress, and needs you. In progress shows a light sparkle, and idle does not keep a timer running. Clicking opens a themed window on demand and releases it when hidden. The right-click menu stays short.
- Update the website guide, bilingual README and website changelog.

## 0.1.0-rc.54 - 2026-12-07

### 新增、改进与修复

- 统一管理 11 种执行引擎定义与账号实例，支持克隆、并发编辑校验、空闲释放及共享权限规则。合并同实例的 Codex 并发探针并保留失败阶段。项目对话首次发送锁定引擎，可审阅最多 8 KB 上下文后交接到新对话。全局 Peer 使用内置引擎。
- 支持异构子 Worker。受管引擎经本机回环网关使用获准渠道，无需在子进程中传递明文服务商密钥。受控 MCP 接入实际运行，实际费用按请求记入 USD 或 CNY。
- 工作现场在任务书中呈现等待原因和外部链接，支持后续运行接棒、结案检查及保留阻塞记录的强制结案。桌面设置分离模型、引擎和长期授权，拆分视图保留草稿。
- 托管工作区拦截裸 Shell，执行默认禁止出站，并可使用经验证的域名出口。五阶段策略检查失败即阻止操作。macOS 仅有受限的 Seatbelt 单进程基线，Claude Code 原生 Shell 默认禁用。
- 电脑操控加入单窗口白名单、敏感应用保护、浏览器优先路由和全局急停（`⌘⇧.` / `Ctrl+Shift+.`）。默认关闭，执行助手待实机验收。
- 原生 iOS 与 Android Beta 通过共享 Rust 内核同步对话、审批及运行状态。桌面远程访问默认关闭，启用后支持扫码配对、端到端加密直连或可选中继，以及设备吊销。配对目标为 3 秒。真机硬件、完整线程级离线发送和正式 APNs/FCM 投递待后续验证或交付。
- 恢复 OpenCode Go 三个额度窗口，改进配置锁恢复与重试，修复 Windows 主题保存冲突。同步双语 README、官网指南和站点更新日志。
- Item #221、#578。受阻回复中的「核查工作区保护」支持分批确认并释放可安全解除的旧目录 Claim，保留结果未知的调用。

### Highlights (English)

- Manage 11 engine definitions and separate account instances, with cloning, revision checks, idle release and shared permission rules. Coalesce Codex probes and preserve failure stages. A project chat locks its engine on first send and can hand off up to 8 KB of reviewed context to a new chat. Global Peer uses the built-in engine.
- Delegate to Workers using other engines. Managed engines use approved channels through a local loopback gateway without plaintext provider keys in subprocesses. Peer authorizes MCP access and records actual charges per request in USD or CNY.
- The Work Panel shows why a Matter is waiting, links to external references and supports engine handoff, closure checks and force close with a blocker snapshot. Desktop separates model, engine and standing approval settings and preserves drafts when switching layouts.
- Block unsandboxed shell commands in managed workspaces, deny outbound access by default and allow verified domain egress where available. Five lifecycle checks block operations on failure. macOS has a limited single-process Seatbelt baseline, and native Claude Code shell commands stay disabled by default.
- Computer Use adds a single-window allowlist, sensitive-app protection, browser-first routing and a global emergency stop (`⌘⇧.` / `Ctrl+Shift+.`). It is off by default while the helper awaits physical-machine acceptance.
- Native iOS and Android betas use a shared Rust core for conversations, approvals and run state. Desktop Remote Access is off by default. Once enabled it supports QR pairing, end-to-end encrypted direct or optional relayed connections, and device revocation. Pairing targets three seconds. Hardware acceptance, full per-thread offline sending and production APNs/FCM delivery are pending.
- Restore three OpenCode Go quota windows, improve configuration-lock recovery and retry, and fix Windows theme saves. Update the bilingual README, website guide and website changelog.
- Item #221, #578. Use **Review workspace protection** on a blocked reply to confirm and release eligible old directory claims in batches. Calls with unknown outcomes remain on record.

## 0.1.0-rc.53 - 2026-12-06

### 新增、改进与修复

- #528、#530、#531。macOS、Windows 和 Linux 自动查找并启动已安装的本机引擎，即使从桌面图标打开 Peer 也能找到。Codex CLI 可用于 Bot 直聊，模型选项随本机 Codex 联动，恢复对话前会核对线程。需批准的写入或命令通过 Peer 审批。Unix 停止操作通过进程组和会话标记回收同轮子进程，收容门槛为 500 毫秒。
- #529、#532。修复重度历史数据下的输入卡顿及 Core 空闲占用。`batch_search` 在授权时用常数时间信号校验同一搜索范围。5 MiB 会话、2,112 文件的对照中，耗时由 102 秒降至不足 1 秒，历史扫描由 3,111 次降至 1 次，提速约 111 倍。发版候选须满足主进程无 100 毫秒或更长卡顿，Core 60 秒热空闲内存低于 200 MiB、单核 CPU 低于 1%。重度样本中的空闲内存较旧版下降超过 80%。
- #527、#535。「设置 → 使用统计」采用单行筛选、无框四列总览、趋势与热力图、五个归因标签页、数据源弹层和页尾技术诊断。多币种用量明细使用紧凑行。
- #534。侧栏「额度与用量」采用双列环形额度卡、柔和堆叠活动柱图与三行汇总。每日活动悬停时，Peer 内置引擎等来源名称保持单行。
- #535。Codex 本机日志按修改时间从近到远扫描，跳过超长的非用量事件。设置侧栏搜索框与 34 px 行高对齐，消息复制反馈准确显示。
- #536、#537。Paper 与 Obsidian 使用中性焦点并移除重点界面的多余边框。升级后的 `pnpm ui:check` 覆盖 106 份 CSS，焦点检查零豁免。macOS 毛玻璃侧栏的上下留白各为 10 px。
- #533。ADR 154 D6 将五道真包门禁纳入发版流程。`pnpm release:precheck:realworld` 核验真实 macOS 包、Finder 最小 PATH、重度存量与热空闲、双主题像素及十项机审。官网指南和站点更新日志已同步。

### Highlights (English)

- #528, #530, #531. Desktop finds and launches installed local engines on macOS, Windows and Linux, including when launched from a desktop icon. Use Codex CLI in direct Bot conversations with model choices from local Codex and a thread check before resuming. Writes and commands that require approval surface in Peer. On Unix, Stop uses the process group and a session marker to collect child processes within a 500 ms containment budget.
- #529, #532. Fix typing stalls and high idle Core usage with large histories. Batch search validates that the search scope still matches at approval time using a constant-time check. With a 5 MiB conversation and 2,112 files, it ran about 111 times faster, from 102 seconds to under one second, with one history scan instead of 3,111. Release gates require zero main-process stalls of 100 ms or more and under 200 MiB RSS and 1% of one CPU core across 60 seconds of warm idle. The heavy fixture used over 80% less idle memory than before.
- #527, #535. Settings → Usage brings filters into one row and adds a borderless four-column overview, trends and a heatmap, five attribution tabs, a data-source popover and technical diagnostics at the foot of the page. Multicurrency breakdowns use compact rows.
- #534. The sidebar’s Usage & Quotas dialog uses two columns of ring cards, a softly colored stacked activity chart and a three-line summary. Daily activity tooltips keep engine names on one line.
- #535. Scan local Codex logs from most to least recently modified and skip oversized non-usage events. Align the Settings search field to 34 px and correct message copy feedback.
- #536, #537. Paper and Obsidian use neutral focus indicators and remove redundant borders on key surfaces. The updated `pnpm ui:check` covers 106 CSS files with zero focus exemptions. The macOS translucent sidebar uses matching 10 px top and bottom insets.
- #533. ADR 154 D6 adds five shipping-bundle gates through `pnpm release:precheck:realworld`. They cover the macOS package, Finder’s minimal PATH, heavy legacy data and warm idle, two-theme captures, and ten machine checks. The website guide and changelog are updated.

## 0.1.0-rc.52 - 2026-12-06

### 新增、改进与修复

- #513、#514、#516。每个 Bot 可绑定 Peer 内置引擎、本机 Codex App-Server、本机 Claude Code 或通用 ACP 代理，支持单轮覆盖与重启恢复。Claude Code 保留 Peer 工具审批。统一查看 Peer 账本、经授权的本机日志、官方订阅额度与消耗预估、渠道月度预算与服务商官方余额。
- #519、#520。桌面侧栏新增「额度与用量」弹窗，提供周期与来源筛选、重置倒计时、费用和 Tokens 活动图及本机日志授权。内置 1,242 款模型的离线定价目录，按实付、手工单价、适用官方价格和目录参考择优取值。USD 和 CNY 独立汇总，订阅按 API 标价的折算参考单独列出。
- #512、#515、#522。支持本机跨 Bot 异步邮件、按主题及接收条件精准广播、独占资源排队和租约到期回收。桌面与原生 TUI 支持查看租约与协作状态并控制全机或单 Bot 静音。
- #517、#521。长任务按进展运行，检测停滞并压缩重复上下文。30 分钟上限适用于无人值守后台任务。Bot 可自行管理一次性或周期任务，全局 Peer 延续跨轮上下文和子任务结果。归档旧证据索引，加快搜索与多仓定位，降低长对话的空闲开销。
- #518、#522、#524、#525。精简收起态顶栏，集中管理六个窗口快捷键与发送键。修复窄侧栏中英文更新区间距、归档状态恢复、任务证据归属与 Windows MSVC 兼容性。
- 同步官网、双语指南、产品说明和站点更新日志。经典任务界面在本版仍可使用。

### Highlights (English)

- #513, #514, #516. Bind the built-in Peer engine, local Codex App-Server, local Claude Code or a compatible ACP agent per Bot, with one-turn overrides and restart recovery. Review Claude Code tool actions in Peer. See Peer ledger usage, opt-in local logs, official subscription quotas and depletion projections, channel budgets and official balances together.
- #519, #520. Desktop’s Usage & Quotas dialog adds period and source filters, reset countdowns, cost and token activity, and local-log consent. The offline catalog covers 1,242 models and uses actual charges, manual rates, applicable official rates and catalog estimates in that order. It totals USD and CNY separately and labels subscription API list-price estimates separately.
- #512, #515, #522. Local Bots can exchange asynchronous mail, target broadcasts by topic and recipient eligibility, and queue for exclusive resources with expiring leases. Desktop and the native TUI show coordination and leases, with global and per-Bot mute controls.
- #517, #521. Long tasks continue while making progress, with stall detection and repeated-context compaction. Unattended background tasks have a 30-minute deadline. Bots manage one-off and recurring Routines, and global Peer carries over context and subtask results. Archiving the old evidence index reduces idle overhead, and search and Git queries handle large or multi-repository folders more efficiently.
- #518, #522, #524, #525. Streamline the collapsed sidebar and bring six window shortcuts and the send-key preference into Settings. Fix narrow-sidebar updater spacing in both languages, recovery of archived state, task evidence attribution and Windows MSVC compatibility.
- Update the website, bilingual guide, product overview and website changelog. The classic task interface remains available in this release.

## 0.1.0-rc.51 - 2026-12-05

### 新增、改进与修复

- #454、#455、#456、#461。桌面与原生终端默认置顶全局 Peer，可查看跨项目进展、逐次审批创建项目机器人、自定义外观与显隐，以及保留历史开启新对话。
- #464、#470、#472、#497。独立可核验的委派任务默认建立任务手册，覆盖约定、执行、核验与交付。桌面汇集多次执行进度、来源链接和证据画廊，原生 CLI/TUI 读取同一手册。
- #473、#476、#478。内置浏览器支持实时预览、人工接管、元素引用和截图核验。可选命名配置并管理按站点授权，或经单次批准连接 Chrome 144+ 的指定标签页。
- #465、#466、#468、#472、#488、#495。支持两至六个机器人的群聊、Pages 的 Markdown 文档与沙箱 HTML 画布，以及后台调度的例行任务。桌面按需展示工作现场，审批卡支持拒绝、仅本次允许及符合条件时写入长期规则，规则可在设置中管理。
- #490、#494、#503、#505、#508。记忆新增显式「记住」、待审阅候选、全局与单机器人即时开关和独立偏好学习控制。已迁移的 Markdown 记忆可读、可编辑，并支持混合全文检索。启动沿用现有存储格式。
- #459、#462、#463、#471、#483、#489、#493、#498、#500。更新猫咪工坊、回复进展与计时、置顶区和机器人设置。改善中文输入法与草稿保存，终端统一使用原生版本。
- #460、#469、#475、#482、#501、#502、#504、#506、#507、#508。修复模型迁移、页面和会话恢复、浏览器交还、退出收尾、操作焦点与 Windows 执行记录，改善记忆并发和三平台检查。
- 更新官网、双语指南、产品说明和站点更新日志。升级前建议备份 `~/.peer-agent/`，桌面端与原生 CLI/TUI 使用同一版本。

### Highlights (English)

- #454, #455, #456, #461. The global Peer Bot is pinned by default in Desktop and the native terminal. Check cross-project activity, approve Project Bot creation one request at a time, customize visibility and appearance, and start new conversations with history intact.
- #464, #470, #472, #497. Verifiable delegated work starts a Matter with agreement, execution, verification and delivery. Desktop brings multiple Runs, source links and an evidence gallery together. The native CLI/TUI reads the same record.
- #473, #476, #478. The built-in browser offers live preview, manual takeover, page-element references and screenshot verification. Select a named profile and manage site-scoped permissions, or approve a time-limited connection to a selected Chrome 144+ tab.
- #465, #466, #468, #472, #488, #495. Chat with two to six Bots, open Pages with Markdown or sandboxed HTML canvases, and schedule Routines through the local service. Desktop opens the Work Panel as needed and offers deny, allow once or an eligible standing rule on approval cards. Manage rules in Settings.
- #490, #494, #503, #505, #508. Say “remember,” review pending suggestions, and manage immediately effective global and per-Bot memory controls and a separate preference-learning setting. Markdown-migrated memory is readable, editable and supports hybrid full-text search. Startup uses the existing storage format.
- #459, #462, #463, #471, #483, #489, #493, #498, #500. Refresh the cat workshop, reply progress and timing, pinned Bot area and Bot Settings. Improve Chinese input and draft saving, and ship a single native terminal implementation.
- #460, #469, #475, #482, #501, #502, #504, #506, #507, #508. Fix model migration, Page and conversation recovery, browser handback, shutdown, focus and Windows execution evidence. Improve memory concurrency and three-platform checks.
- Update the website, bilingual guide, product overview and website changelog. Back up `~/.peer-agent/` before upgrading and use matching Desktop and native CLI/TUI versions.

## 0.1.0-rc.50 - 2026-12-02

### 新增、改进与修复

- #439、#447、#448。主对话和任务书线程中的 Bot 按当前授权读写文件、运行命令、检索公网及使用已连接的 Skill/MCP 工具。支持直接执行、后台委派、长操作提示及安全交接，共享本机资源保护。Desktop 将详细审批和默认折叠的 28 px 工具步骤留在对话中。Native TUI 用 `F5` / `Shift+F5` 查看持久步骤，待批本机操作让出前台执行时间。
- #437、#442。Desktop 与 Native TUI 将任务书和委派任务统一为紧凑单行清单，移除旧会话认领。Desktop 使用 32 px 行高，修正面板按钮关闭态及气泡、计数和悬停样式。短回复随内容收缩，长文、代码块及表格可占满可用宽度。
- #438。探头猫主题色同步头像背景与聊天气泡，支持搭配或清空 头饰和颈饰，随机组合达 3,584 种。
- #440、#444。平台托管的写任务默认绑定独立 Git worktree，支持多仓选仓、固定基线和准备失败后重试。约束写入范围并隔离临时与构建目录，支持验证冲突回滚、合回、清理和重启核对。
- #435、#441、#443、#446。Desktop 缓存最近 Bot 视图与阅读位置并在后台更新，读取失败或访问权限变化时可恢复。Core 增量读取历史并隔离不同类型的阻塞操作，Desktop 复用 Git 观察和模型目录。
- #432、#433、#449。升级重启时替换旧版常驻 Core。并发追加执行证据时允许工具结果正常落盘，并修复资源账本首次初始化的竞态。
- #434、#431、#436。委派保留最大思考强度并为 Anthropic 手动思考补齐默认预算。引用 Bot 回复重新执行时正确解析会话。缺失路径以结构化工具结果返回，并正确统计调用和结果。
- #409、#410。优化紧凑视图的历史入口图标和协同记录展开控件。
- #445。RC 列车合批，以同一候选完成 macOS、Linux 和 Windows 发版门禁。同步中英 README、双语官网指南和站点更新日志。

### Highlights (English)

- #439, #447, #448. The Bot in the main conversation or a Matter thread can use file, shell, web, Skill and MCP tools within current permissions. Direct work and background delegation share local resource safeguards, with progress updates and safe handoff. Desktop keeps detailed approvals and collapsed 28 px step summaries in the conversation. Native TUI preserves tool steps for `F5` / `Shift+F5` and yields foreground execution while a local approval is pending.
- #437, #442. Desktop and Native TUI group Matters and delegated tasks in one compact, single-line list and retire legacy session claiming. Desktop uses 32 px rows, fixes the closed panel toggle state and aligns bubbles, count badges and hover backgrounds. Short replies fit their content, and longer replies, code and tables can fill the available width.
- #438. The peek-in cat’s theme color links the avatar background and chat bubbles. Add or clear headwear and neckwear, or randomize across 3,584 combinations.
- #440, #444. Managed write tasks default to separate Git worktrees, with explicit repository selection, fixed baselines and retryable setup failures. Peer enforces write boundaries, separates temporary and build directories, and can verify rollback on integration conflicts, clean up safely and reconcile after a restart.
- #435, #441, #443, #446. Desktop restores recent Bot views and reading positions while refreshing in the background, and recovers from failed reads or changes in access. Core reads history incrementally and schedules separate classes of blocking work. Desktop shares Git watchers and the model catalog.
- #432, #433, #449. Desktop replaces the previous background Core on upgrade. Tool results settle during concurrent evidence appends, and the resource ledger is initialized safely under concurrent use.
- #434, #431, #436. Delegation preserves maximum thinking effort and adds the missing Anthropic manual-thinking budget. Quoted rerun requests resolve to the correct session. Missing paths return structured tool results, and call and result counts are corrected.
- #409, #410. Clarify compact history icons and align the Coordination Log disclosure with Frost.
- #445. Validate the combined RC train candidate on macOS, Linux and Windows. Update both READMEs, the bilingual website guide and the website changelog.

## 0.1.0-rc.49 - 2026-12-02

### 改进与修复

- #425。Desktop 工作现场恢复为 14 px 圆角、10 px 边距的 Frost 浮卡。宽屏对话平滑让位，窄屏浮卡留在 Bot 主区，开合过渡可中途反转。
- #427。更新使用从 12 点起笔的圆角进度环。侧栏常显下载量（MB），悬停、弹窗和设置页展示包体、进度、实时速率、整包回退和校验阶段。
- #428。超过 8 MiB、65,536 节点或 4,096 行后受阻的 Bot 可在升级后自动恢复。索引、正文和流式标记分别计量，长历史仍可纳入回复上下文。
- #426。Desktop 后台诊断流断开后，项目 Bot 仍可再次唤醒。执行结束会释放对应的唤醒和轮次状态。
- #429。输入先耐久保存，再加载模型。Desktop 与 TUI 重启后恢复待处理消息，并展示接管或阻塞原因。阻塞按工作区和线程隔离，任务书线程受阻时主对话仍可推进。
- 同步官网双语指南与站点更新日志。

### Highlights (English)

- #425. The Desktop Work Panel returns as a floating Frost card with 14 px corners and a 10 px margin. Wide conversations make room smoothly, narrow layouts keep the card inside the Bot’s main area, and opening or closing can reverse mid-animation.
- #427. Updates use a rounded progress ring that starts at 12 o’clock. The sidebar keeps the downloaded amount visible in MB. Hover details, the update dialog and Settings show package size, progress, live speed, fallback to a full download and verification.
- #428. Bots blocked by histories over 8 MiB, 65,536 nodes or 4,096 rows can recover automatically after upgrading. The index, message bodies and stream markers have separate limits, and long histories can still inform replies.
- #426. Project Bots can wake again after Desktop loses its background diagnostics stream. Wake and turn state is released when execution ends.
- #429. Input is durably saved before the model loads. Desktop and TUI restore pending messages after restarting and show takeover status or a blocked reason. Blocking is scoped to the workspace and thread, so a blocked Matter thread leaves the main conversation free to proceed.
- Update the bilingual website guide and changelog.

## 0.1.0-rc.48 - 2026-12-01

### 新增、改进与修复

- #411 · ADR 141 第二阶段。工作现场新增任务书，详情展示任务约定、活动与执行、交付与证据。「需要你」卡片支持快捷决策和文字答复，单顶栏面包屑串起任务书与只读执行详情。Native CLI 提供 `peer bots matter list/show/comment`。
- #423 · Peer TUI 2.0（Peer Frost v2 Terminal Edition）。F4/F6 打开统一五态工作现场，提供三段式任务书、快捷决策、独立线程评论与 Run 协同记录。Ctrl+B 切 Bot，超宽屏三栏、窄屏浮层、Obsidian/Paper 与 ANSI-256 降级，改善 CJK 顶栏和通过/失败标记。
- #422。Desktop 窄屏工作现场收进 Bot 主区并使用轻淡罩，侧栏和顶栏可直接操作。主区宽度达到 720px 时保持 344px 停靠。
- #418、#416、#412。新增八款从左下角探头的绘本猫头像，保留既有头像配置。Frost v2 文档预览缩紧阅读与文件控件，工作计划弹层和 Bot 侧栏状态提示更清楚。
- #413、#414。可明确批准工作区外单个文件的只读预览，从证据返回时恢复原回复详情和焦点。
- #421。旧回复滚出虚拟列表后，关闭回复详情会将焦点交还对话滚动区，并保留当前阅读位置。
- #415、#419。为无效 Shell 命令提供诊断，允许委派 Worker 在同一轮次修正。记忆写入降级时保留已提交的委派回执，防止重复派工。
- #417。移除 Desktop Quick Chat 与全局 `Cmd+Shift+N`，旧 `quickChat` 设置仍可加载。
- #408、#407。增量更新 Bot 搜索索引，复用收件箱游标。方案 A 按变更范围分流日常检查，发版候选运行三端集中门禁、并行 Electron 烟测与 200-Bot 目录覆盖。
- #424。重写官网、README 和用户指南，围绕项目 Bot、任务书与执行记录、协同决策和原生终端组织内容，区分 0.1 开发线与 0.0.18 经典稳定版。同步站点更新日志。

### Highlights (English)

- #411 · ADR 141 Phase 2. The Work Panel adds Matters with the brief, activity and runs, and delivery with evidence. Needs You cards accept quick decisions and written replies. One breadcrumb header links Matter detail and read-only runs. Native CLI adds `peer bots matter list/show/comment`.
- #423 · Peer TUI 2.0 (Peer Frost v2 Terminal Edition). F4 and F6 open the shared five-state Work Panel, with three-part Matter details, quick decisions, thread comments and Run coordination records. Ctrl+B switches Bots. The redesign adds three columns on very wide terminals, a narrow overlay, Obsidian and Paper with ANSI-256 fallback, and clearer CJK headers and pass/fail markers.
- #422. On narrow Desktop layouts the Work Panel floats inside the Bot’s main area with a subtle overlay. The sidebar and header stay usable. The panel docks at 344px when the main area reaches 720px.
- #418, #416, #412. Eight storybook cats peek in from the lower left and reuse existing avatar settings. Frost v2 document previews use compact reading and file controls. The Working Plan popover and Bot sidebar indicators are clearer.
- #413, #414. Explicitly approve read-only preview of a single file outside the workspace. Returning from evidence restores the original reply detail and focus.
- #421. Closing an older reply’s details after it scrolls out of the virtualized list returns focus to the conversation scroller and preserves the reading position.
- #415, #419. Invalid Shell input gives Workers a reason they can act on in the same turn. Memory fallback preserves committed delegation receipts and prevents duplicate dispatches.
- #417. Desktop Quick Chat and the global `Cmd+Shift+N` shortcut are retired. Legacy `quickChat` settings still load.
- #408, #407. Update the Bot search index incrementally and reuse inbox cursors. Plan A scopes routine checks and runs a three-platform release gate with parallel Electron smoke tests and 200-Bot catalog coverage.
- #424. Reorganize the website, README and user guide around Project Bots, Matters and Runs, coordination decisions, and the native terminal. Distinguish the 0.1 development line from the classic 0.0.18 stable release and update the website changelog.

## 0.1.0-rc.47 - 2026-11-30

### 新增与改进

- #404、#406、#405 · ADR 143。子 Agent 非阻塞汇报与结构化问询，主 Bot 可静默裁决、运行中纠偏或安排辅助任务。单卡升级与防循环熔断，Desktop、Native CLI 和 TUI 共用协同记录与决定回执。
- #398 · ADR 142。原生请求账本统一计价，Gemini API Key 渠道提供太平洋时间月度预算、结构化 429 归因、隔离 AI Studio 校准和跨端预算查询。
- #390。工作现场使用可折叠的紧凑任务分组，已交付默认显示最近五条。折叠区汇集产出、变更、参考材料与可刷新自动化，头像右下显示工作状态，Bot 管理抽屉和资源工作区独立开合。
- #396。在 Bot 对话底栏显示和切换分支，支持指定基线新建分支。子任务显示基线提交、开发分支与 Worktree 位置。
- #392、#394、#397。委派任务使用单顶栏、向上展开的底部计划和冻结模型与思考强度。主对话回复与卡片齐宽，并将 OpenUI 发布限制在明确要求的交互交付物。
- #393、#391、#399、#401。修复嵌套和多仓工作区中的文档链接。Desktop 启动可无锁读配置，JS 与 Rust 可恢复死进程锁，Windows NTFS 使用有界重试和单赢家回收。
- #402、#403。修复 Bot 回复错序、孤立时间条、队列中断后卡死与追问串话。Rust 历史恢复持久化成果保留标记并静默取消旧执行，仅在有 ADR 143 协同事实时启用对应格式护栏。
- #388、#389、#395 · ADR 140 v2 P1-1 至 P1-3。交付 Markdown 真源与治理库、RC.46 无损离线迁移、`writer_floor=16`、隔离兼容导出，以及六面策略和 Desktop、Native CLI 的开关。生产自动迁移由后续阶段启用。

### Highlights (English)

- #404, #406, #405 · ADR 143. Workers can report without pausing or ask structured questions. The Main Bot can act silently, steer ongoing work or assign a helper. Decisions that require the user open one card, with loop protection. Desktop, Native CLI and TUI share coordination records and receipts.
- #398 · ADR 142. Unify native request pricing and provide Gemini API key budgets in Pacific Time, structured 429 diagnosis, isolated AI Studio calibration and a shared budget query.
- #390. Use compact collapsible task groups, a five-item delivery preview, collapsible outputs and references, and workspace automations that refresh on reopen. Give Bot avatars a consistent shape and separate the management drawer from the resource workspace.
- #396. Show or switch the branch in the Bot composer and create branches from an explicit base. Show the base commit, development branch and Worktree location for delegated tasks.
- #392, #394, #397. Use one task header, an upward-opening plan above the composer and frozen model and reasoning effort. Align full-width Bot replies and cards, and scope OpenUI publication to explicitly requested interactive deliverables.
- #393, #391, #399, #401. Repair links in nested and multi-repository workspaces. Keep model configuration readable on startup and reclaim dead owner locks in JavaScript and Rust, with bounded retries and a single winner on Windows NTFS.
- #402, #403. Fix reply ordering, orphaned timestamps, stalled input after interruption and misdirected follow-ups. Historical recovery persists the retention flag for child work and silently cancels the old execution. An empty coordination log leaves the compatible recovery format in use.
- #388, #389, #395 · ADR 140 v2 P1-1 through P1-3. Add Markdown-backed storage and governance, lossless RC.46 offline migration, `writer_floor=16`, isolated compatibility export and a shared memory policy with Desktop and Native CLI controls. Production auto-migration is gated for a later phase.

## 0.1.0-rc.40 - 2026-11-08

### 修复与改进

- #303：修复 rc.39 打包应用启动崩溃。主进程子路径改为 dist，不再指向被排除的 `src`；PR CI 检查主进程导入都在打包文件列表里。
- 若数据已经是协调格式 11，不要降回 rc.38。rc.40 仍可读格式 11 和格式 9。更新前完整备份。正式版仍为 0.0.18。

### Fixes and improvements (English)

- #303: fix the rc.39 packaged launch crash. Main-process subpaths now point at dist instead of excluded `src`, and PR CI checks that every main-process import is in the package file list.
- If data is already coordination format 11, do not downgrade to rc.38. rc.40 can still read format 11 and format 9. Keep a complete backup before updating. Stable remains 0.0.18.

## 0.1.0-rc.39 - 2026-11-08

### 修复与改进

- #294：主进程慢定时器、渲染长任务、流式 send、计划写盘和 30 秒巡检留下不含正文的诊断。诊断安装失败不能拖垮启动。
- #295：30 秒巡检复用未变化计划的归一化结果，按 planId 读取，不再按计划数平方重读目录。
- #296：流式只改正文且前缀不变时复用上一份行，不再重扫整段历史。
- #297（与 Knowledge #127 / ADR 124 成对）：已死执行实例按本机身份元组收尾。授权卡确认后从当前列表退出；内部索引不向日常界面展示「待核实」。不写 `stopReceipt`，不释放 claim。
- #298（与 Knowledge #128 / ADR 30 成对）：聊天、Responses 与 chat adapter 共用受限的安全诊断，不发出原始响应体或提示回显。
- #299：Windows 存储 worker 使用带工作目录的绝对 require 基址；文件和目录 fsync 在 Windows 用可写句柄。
- #300：Windows exe、任务栏和安装器图标改为圆角遮罩。macOS icns 与 Linux 图标未改。
- #301：读取对话的占位放到对话列正中，并加强扫光；减少动效时停掉扫光。
- 同步双语发布说明与站点更新日志。义务跟进写入把协调格式下限抬到 11；本版仍可读格式 9。更新前完整备份。正式版仍为 0.0.18。本版不宣称 P3、内网 Gateway、远程配对或真实打包 Electron 手感已经交付。

### Fixes and improvements (English)

- #294: diagnostics for slow main-process timers, renderer long tasks, streaming send, plan writes, and the 30-second inspection omit bodies. Installing them cannot take down startup.
- #295: the 30-second inspection reuses normalization for an unchanged plan and reads by planId, instead of rereading the directory once per plan per plan.
- #296: a stream that only changes the body reuses the previous row when the prefix is unchanged, instead of rescanning the whole history.
- #297 (paired with Knowledge #127 / ADR 124): a dead execution instance settles from the local identity tuple. After the authorization card is confirmed, it leaves the current lists. The internal index is not shown as 待核实 in everyday UI. No `stopReceipt` is written and the claim is not released.
- #298 (paired with Knowledge #128 / ADR 30): chat, Responses, and the chat adapter share a bounded safe diagnostic reader and do not emit raw bodies or prompt echoes.
- #299: the Windows storage worker resolves its require base from an absolute path under the working directory. File and directory fsync use a writable handle on Windows.
- #300: the Windows exe, taskbar, and installer icon use a rounded mask. The macOS icns and the Linux icon are unchanged.
- #301: the conversation-loading placeholder sits in the center of the conversation column, with a stronger sweep that stops under reduced motion.
- Update bilingual release notes and the website changelog. An obligation follow-up write raises the coordination format floor to 11. This build can still read format 9. Keep a complete backup before updating. Stable remains 0.0.18. This release does not establish P3, an intranet Gateway, remote pairing, or a real packaged Electron feel.

## 0.1.0-rc.38 - 2026-11-06

### 修复与改进

- #288：大计划的 runner 进度写入 sidecar，不再每个 tick 整篇排版正文；会话预览回填改为一次索引写入，并停止按会话全文扫描。
- #290：生命周期未变的 tick 以及 `step_started` / `step_completed` 也走 sidecar，无变化的 `setRunnerState` 不再清掉 sidecar 并重写正文。
- #291：runner 仍在运行时，正文未变的 `persist()` 走 sidecar；检查点在返回前同步刷写 sidecar，并保存、还原 `runTraceCursor`。
- #292：已停住的大计划（completed 投影为 executing、paused、waiting_user / interrupted）在任务和契约未变时跳过整篇 persist。对 `d69282e0` 的本地 Electron 复测记为已修复。
- #285：下载完成时关闭仍开着的更新进度对话框；迟到的 100% 进度不再把阶段改回下载中。
- #287：一条尚未落盘的任务记录不再让整个机器人列表读取失败。展示路径跳过该记录，执行路径仍严格读取。
- #289（与 Knowledge #126 成对）：保留已落盘回合，并公平恢复失败工作。迟到的流终止不再删掉下一回合占位；安全接管保留历史、完成步骤和证据；本地存储故障留在宿主阻塞。
- #286：请求发往模型前把超大工具结果落到本地文件。外置之后，Layer 2 压缩仍由更早的超窗片段触发。bot-shell 不再在 `app.evaluate` 里读取屏幕。
- 同步双语发布说明与站点更新日志。延续联合协调格式 9，更新前完整备份。正式版仍为 0.0.18。本版不宣称 P3、内网 Gateway、远程配对或真实打包 Electron 手感已经交付。打包或已安装应用的手感尚未测试。

### Fixes and improvements (English)

- #288: large plans write runner progress to a sidecar instead of pretty-printing the body on every tick. Session-preview backfill is one index write, and per-conversation full scans stop.
- #290: unchanged lifecycle ticks and `step_started` / `step_completed` also use the sidecar, so a no-op `setRunnerState` no longer clears it and rewrites the body.
- #291: unchanged `persist()` on a still-running large plan uses the sidecar. Checkpoint lifecycle sync-flushes it and stores and restores `runTraceCursor`.
- #292: settled large plans (completed projected to executing, paused, waiting_user / interrupted) skip a full-body persist when tasks and contracts are unchanged. The local Electron retest of `d69282e0` is recorded as fixed.
- #285: close the update progress dialog when a download finishes, and ignore a late 100% event that would return the phase to downloading.
- #287: one unpersisted task record no longer fails the whole bot list. The display path skips it; the execution path stays strict.
- #289 (paired with Knowledge #126): preserve persisted turns and resume failed work fairly. A late stream terminal no longer deletes the next placeholder. Safe takeover keeps history, completed steps, and evidence. A local storage fault stays host-blocked.
- #286: spill oversized tool results to local files before the model request. After the spill, Layer 2 compaction is still triggered by older over-budget slices. Bot-shell no longer reads the screen inside `app.evaluate`.
- Update bilingual release notes and the website changelog. Retain coordination format 9 and a complete pre-update backup. Stable remains 0.0.18. This release does not establish P3, an intranet Gateway, remote pairing, or a real packaged Electron feel. The packaged or installed app feel remains untested.

## 0.1.0-rc.37 - 2026-11-06

### 新功能

- `peer update` 安装当前通道的最新版本，`peer update --check` 只报告。新增 `peer sessions`、`peer models`、`peer doctor`、`peer completions` 与 `peer export`；删除会话同时移除其目标计划，非交互删除必须带 `--yes`。

### 修复与改进

- Desktop P0–P2：经典会话发送与打开不再经 IPC 搬运全文历史；列表使用只读物化预览，经典与 Bot 共用 Session Service；流式块约每 40ms 提交，已闭合块保持不变，贴底跟随高度变化。
- 用户锚点按真实用户输入解析。可纠正的锚点错误在成功重试后不再挂起，真正的派发失败仍保留原责任。
- 实现前先阅读 ADR；书面边界变化时先更新 ADR。TUI 机器人列表显示光标、名称、计数和一行预览，去掉常驻 F2 提示；草稿恢复失败时输入框仍可编辑并占满整行。这是现有 Bot TUI 壳上的呈现，不是 P3。
- 同步双语用户文档、发布说明与站点更新日志。延续联合协调格式 9，更新前完整备份。正式版仍为 0.0.18。本版不宣称真实 Electron 手感、真实模型质量，或 P3、内网 Gateway、远程配对已经交付。

### What's new (English)

- `peer update` installs the newest release on the installed channel, and `peer update --check` only reports it. Add `peer sessions`, `peer models`, `peer doctor`, `peer completions`, and `peer export`. Deleting a session also removes its goal plans, and a non-interactive delete requires `--yes`.

### Fixes and improvements (English)

- Desktop P0–P2: classic send and open no longer ship full history over IPC; lists use a read-only materialized preview shared by classic and Bot through Session Service; streaming blocks commit about every 40ms, closed blocks stay unchanged, and stick-to-bottom follows height.
- Resolve user anchors against real user input. A corrected anchor error does not stay pending after a successful retry, while a real dispatch failure keeps its responsibility.
- Read the ADR before implementation and update it first when a written boundary moves. The TUI bot list shows a caret, name, counts, and a one-line preview, and drops standing F2 hints. The composer stays editable and full-width if draft recovery fails. This is presentation on the existing bot TUI shell, not P3.
- Update bilingual documentation, release notes, and the website changelog. Retain coordination format 9 and a complete pre-update backup. Stable remains 0.0.18. This release does not establish a real Electron feel, real-model quality, or delivery of P3, an intranet Gateway, or remote pairing.

## 0.1.0-rc.36 - 2026-11-05

### 新功能

- 加入默认关闭的 OpenUI 交互结果预览，保留固定版本和选定条件。Desktop 提供交互视图，CLI 提供摘要。符合条件的 Linux x64/ext4 受管部署可在维护窗口清理。

### 修复与改进

- 统一父协调处置和执行所有权事实，接通真实资源等待的查询、准入、事件与冷恢复闭环；静默等待保留无进展保护。
- 停止回复、工作控制、旧事件托管和技术修复分清责任；现有接管交叉状态通过原停稳回执恢复，不重放未知工具。
- 任务列表和详情首层直接打开完整会话，其他资料由独立详情按钮展开；主 Bot 排查规则核对版本和搜索范围。
- 持久化回复停止，重开补回继续入口，原任务从保存的结果续跑。TUI 汇集绑定选择与提示，恢复键入焦点，显示新发消息的时间。
- 同步双语用户文档、发布说明与站点更新日志。保持协调格式9和未知效果保护。

### What's new (English)

- Add opt-in OpenUI interactive results with fixed versions and saved conditions. Desktop renders the interactive view and the CLI reads the summary. Eligible managed Linux x64/ext4 deployments can run cleanup during maintenance.

### Fixes and improvements (English)

- Unify parent disposition and execution facts; connect real resource waits through query, admission, events and cold recovery while preserving silent-wait progress guards.
- Separate reply stops, work controls, durable event custody and technical repair. Recover retained takeover interleavings through the original stop proof without replaying unknown tools.
- Keep complete conversations directly reachable in task lists and details; disclose secondary information separately and improve main-Bot version/search investigation rules.
- Persist reply stops and restore the Continue action after reopening. Continue from saved results on the original work. TUI groups binding choices, restores typing focus and shows timestamps on newly sent messages.
- Update bilingual documentation, release notes and the website changelog. Retain coordination format 9 and unknown-effect protection.

## 0.1.0-rc.35 - 2026-11-02

### 修复与恢复

- 核对成功派发的登记 Evidence、完整调用结果与协调操作，修复父执行已退役后遗留资源记录导致的排队自阻塞。
- 原任务经真实停止屏障结清自身保护后恢复正常调度；保留身份、历史、预算与其他未知调用，不重放工具。
- 活跃父协调调用不再冒充子执行的未知效果；Desktop 与 CLI/TUI 共用恢复路径。
- 批量取消按任务保存独立停止回执；任务回复提供原任务入口与回复时状态，防止部分取消被误报为全部成功。

### Fixes and recovery (English)

- Reconcile registered delegation Evidence, complete results and completed coordination operations to recover queued self-holds left after the parent attempt retired.
- Restore normal scheduling of the original task through the existing stop barrier; retain identity, history, budget and unrelated unknown effects without replaying tools.
- Keep live parent coordination calls out of child unknown-execution protection across Desktop and CLI/TUI.
- Give batch cancellation separate per-task receipts and expose original task references with their At reply state instead of claiming partial cancellation stopped all tasks.

## 0.1.0-rc.34 - 2026-11-02

### 新功能、修复与优化

- 任务详情默认只保留当前进度、状态与完整任务入口，其余资料和操作按需展开。
- ChatGPT 订阅目录新增 GPT-6.1 Terra，补齐独立能力、推理与计价元数据，保留现有默认选择。
- 修复旧取消/接管停止确认、诊断期限后的实际收尾与资源回执幂等恢复，保留活跃执行和未知结果保护。
- 主 Bot 输入框复用 Frost 表面与阴影，增强悬浮层次而不改变输入和草稿行为。

### Improvements (English)

- Default task details to status, short progress and the full-task entry; disclose all remaining information and controls on demand.
- Add GPT-6.1 Terra to the ChatGPT subscription catalog with independent capabilities, reasoning and pricing metadata; preserve defaults.
- Repair audited legacy stops, late drain completion and idempotent resource settlement while protecting live execution and unknown outcomes.
- Reuse Frost composer surface and shadow tokens for clearer floating depth without changing input or draft behavior.

## 0.1.0-rc.33 - 2026-11-01

### 新功能、修复与优化

- 加入任务、子 Agent、注意力与产出资料工作面板；保留主对话、草稿、独立第四栏和回复引用，整理文件阅读层次。
- 智能输入建议使用一个开关与专用模型，未选模型不请求，并在选择旁说明对话与草稿外发；各入口共用模型选择器。
- 整合原目标持续协调、当前覆盖核验与实际交付后的唯一关闭；停止屏障和设备资源移交共用正式接口，未知结果继续受保护。
- 保留用户确认顺畅的长会话输入修复，修复旧任务缺标识查询、资源账本初始化顺序，以及窗口缩窄时面板留位导致的阅读位置和划词引用丢失。
- 发布的 Desktop 和 CLI macOS 构建迁移至受支持的 macOS 15 runner，保留 arm64、签名与公证门禁；RC32 因旧 runner 停用未生成 Release。
- 引入联合协调格式 9；升级前完整备份并保持各入口版本匹配。更新双语 README、使用文档、落地页与网站更新日志。

### Improvements (English)

- Add a work panel for tasks, child Agents, attention and materials; preserve the conversation, draft, fourth pane and quoting, and clarify document reading controls.
- Use one suggestion switch and a dedicated model with adjacent conversation/draft disclosure; require a selected model before requests and share model controls across entry points.
- Continue the original goal with current verification and actual delivery before unique root closure; unify stop barriers and resource handoff while protecting unknown outcomes.
- Retain the user-confirmed long-conversation typing fix; repair missing legacy IDs, resource-ledger initialization ordering, and reading/selection disruption from panel reservation during narrowing.
- Move macOS Desktop and CLI releases to supported macOS 15 runners while preserving arm64, signing and notarization gates. RC32 produced no Release after the old runner was unavailable.
- Introduce combined coordination format 9, requiring complete backups and matching executors. Update bilingual READMEs, user docs, landing copy and website changelog.

## 0.1.0-rc.31 - 2026-10-31

### 修复与优化

- 回复详情和引用在悬停或焦点时出现，并与气泡正文对齐；生成中只保留状态。读取对话和恢复草稿使用同一套弱化状态字。
- 回复进行中锁定模型选择。保存草稿不再投影整份机器人历史。
- 打不开的引用标明项目根；PDF 与 Office 用系统应用打开。收起机器人列表时标题避开红绿灯。

### Improvements (English)

- Show reply details and quote on hover or focus, aligned with the bubble text, and keep only live status while a reply is generating. Use the same quiet status for loading a conversation and restoring a draft.
- Lock model selection during a reply. Stop projecting full bot history on each draft save.
- Name the project root when a citation cannot be opened, open PDF and Office files in the system app, and shift the title clear of the traffic lights when the bot list is hidden.

## 0.1.0-rc.30 - 2026-10-30

### 修复与优化

- 网页、文件、变更与子 Agent 会话进入独立第四栏，机器人资料和设置独立开关。
- Bot 回复提供直接引用入口并保留原草稿；隔离逐键草稿更新，移除同步高度测量。
- 修复暂停期空任务 ID 的 SQLite 异常及恢复分段后未释放的试运行标记；下载进度圈保持正圆。
- 更新双语 README、使用说明与网站更新日志。

### Improvements (English)

- Separate the fourth pane for web pages, files, diffs and child conversations from Bot settings.
- Add direct reply quoting with draft preservation and isolate draft updates from conversation rendering.
- Fix missing-ID SQLite failures during cooldown and stuck recovery admission after yielded progress; keep the download ring circular.
- Update bilingual READMEs, usage documentation and the website changelog.

## 0.1.0-rc.29 - 2026-10-29

### 修复与优化

- 主 Bot 持续承接子任务的问题、技术中断、核验与返修；未签收结果可在原任务内返修，未回答的问题不因上下文变长而丢失。
- 可取消已交回未签收的旧任务；撤回委托后不再占用当前任务，历史未知结果如实保留。
- 中断任务保留恢复责任与真实失败原因；修复超长事件编号卡住历史恢复，恢复入口按需显示并支持确认后全部结束旧执行。
- 子 Agent 活动行原位更新、引用预览分两层、任务流程只读查看、授权卡终态回执与按需加载；官网、使用文档与双语 README 围绕项目 Bot 重写。

### Improvements (English)

- Keep child questions, interruptions, verification and repair with the main Bot; repair unaccepted results within the original task and keep unanswered questions as context grows.
- Cancel returned but unaccepted tasks; withdrawn delegations leave Current Tasks while unknown historical outcomes remain recorded.
- Preserve recovery ownership and real failure causes; fix oversized event IDs blocking history recovery, show recovery only when needed and end all earlier executions after confirmation.
- Update child Agent rows in place, add two-line quote previews, read-only task-flow viewing, terminal authorization receipts and on-demand loading; rewrite the website, user docs and bilingual READMEs around project Bots.

## 0.1.0-rc.28 - 2026-10-28

### 修复与优化

- 修复子任务核验停滞，沿原任务补齐有界验收修复，保留历史与成果。
- 新增用户可操作的实例交接、只读检查、保全恢复和安全续跑；原输入、已完成操作及未知结果均不重放。
- 隔离历史任务、回复、交接和子任务，支持保留工作树与报告后结束旧执行；补齐中断重入、停止超时和防止旁路重启。
- 改善证据卡片排版、版本展示和更新入口，同步中英文文档及生成式网站更新日志。

### Improvements (English)

- Recover stalled child verification through bounded repair of the original task.
- Add user-operated handoff, source-bound history preservation and safe continuation without replaying historical inputs or completed/unknown operations.
- Isolate uncertain work, deliveries and handoffs; preserve worktrees and reports when ending earlier execution, with resumable maintenance and enforced stop boundaries.
- Improve evidence cards and update controls, with bilingual release and website documentation.

## 0.1.0-rc.27 - 2026-10-27

### 新功能与优化

- 完成右侧资源工作区：网页、文档/代码、目录、Diff、真实 Git 历史及按模式阅读恢复；来源范围、文件变化和历史缺失明确表达。
- 新增有界原生独立窗口与返回、统一 Bot/任务/回复详情、格式降级、交付关联、固定来源选区反馈、本机草稿与三方比较。
- 文档提交沿现有本地授权与 Evidence 链处理固定稿，授权后核对版本；冲突保留输入，未知结果只核对不重写。
- 优化提供商首个模型选择、稳定浮层与思考强度粒子，修正草稿/模型辅助文案、暗色选中及面板间拖拽反馈。
- 改善服务商、权限菜单、档位参数、回复等待和历史任务图标；修复嵌套工作区读取身份。
- 同步中英文发布说明、README、使用文档和生成式网站更新日志。

### Improvements (English)

- Complete scoped side-by-side reading, historical revisions, native windows, details and resource adapters.
- Add source-bound feedback, recoverable local drafts and governed conditional submission without replaying unknown writes.
- Improve model selection/motion, dark selection, draft presentation, task feedback and nested-root identity.
- Update bilingual release documentation and the generated website changelog.

## 0.1.0-rc.26 - 2026-10-23

### 修复与优化

- 等待、流式输出与正式答复使用连续回复载体，保留头像、段落、引用和详情入口；按输入关联答复，正确表达调度、断线、停止、重试与恢复。
- 侧栏头像与当前回复联动，进行中的状态提供扫光，尊重减少动态效果设置。
- 内部核验结论与进度进入任务详情，主 Bot 交付面向用户的说明；超期未验收结果沿用既有停滞事件补完核验，目标头部按生命周期表达阻塞与人工跟进。
- 收紧单行状态与后台任务间距，保持虚拟列表阅读位置和底部跟随。
- 启动页使用独立全窗布局，去掉聊天容器内边距形成的白边；新增深浅主题、窄窗口、减少动效、启动失败及进入主界面的实际启动回归。
- macOS 整窗共用毛玻璃底面，移除侧栏分隔线，深浅主题采用中性浮动主面板与详情面板；外观设置支持毛玻璃/实色及减少透明度回退。
- 保留任务、对话、证据与原始日志，沿用 RC25 的公开交互上下文与子链按需读取；新增协调旧日志内容证明，修复完整备份迁移后的恢复拒绝，保留原有激活标记及事件链。旧的无证明备份须与只读原件认证。修正本地桌面打包命令，保证生成真实应用包。同步中英说明和文档站更新日志。


## 0.1.0-rc.25 - 2026-10-22

- Build on RC24 with public interaction reads by default and child execution details loaded on demand.
- Retain kind-less legacy public user/assistant interactions in TUI model context; private process records remain excluded.
- Isolate message, task-card and detail failures; retain readable messages and support explicit retry.
- Replace repeated coordination snapshots with incremental segmented events and exact usage receipts; recover large journals in background workers and rebuild derived indexes with durable-source checks.
- Preserve task identities, conversations, evidence and legacy journals; unknown tool outcomes are not automatically repeated.
- Fix completed-reply detail anchors, asynchronous question answers and narrow-window detail overflow.
- Integrate all outstanding release PRs: unified lifecycle projection with visible budget/question gates and factual cancellation, continuous interface corners, and removal of the extra Bot-list footer divider. Preserve interruption facts across the compatibility seam.
- Break the verification-report/session-projection dependency cycle on Desktop and TUI without changing verification or acceptance requirements.
- Document coordinated upgrades, incompatible downgrade limits and the distinction between publishing and restarting an installed app; synchronize bilingual notes and website changelog.

## 0.1.0-rc.24 - 2026-10-22

- Inherit the Bot-owned access policy across task and verification runtimes; full access supports consecutive image reads without per-image prompts.
- Show independent tasks as peers, distinguish child Agent identities, and consolidate duplicate result events.
- Refine conversation typography and compact ended authorization receipts; preserve pending actions and expandable full commands.
- Remove process empty-state whitespace and refresh open attention lists when questions expire during concurrent reads.
- Track verification by new facts, settle ten minutes without factual progress, and limit report-format repair to one tool-free request.
- Synchronize bilingual release notes, user documentation, README candidate links and generated website changelog.

## 0.1.0-rc.22 - 2026-10-20

- Preserve user-configured model and channel selections; independent review may use the same model in a separate context.
- Expose bounded persisted review diagnostics with source-version association instead of attributing failed verification to model provenance.
- Remove the delegation tool's unconditional different-source preference hint while retaining configured routing policies.
- Synchronize bilingual model guidance, README, release notes and generated documentation changelog.

## 0.1.0-rc.19

- Keep authoritative long-reply receipts separate from bounded UI previews.
- Accept factual verifier summaries after real tool results and recover safe model changes.
- Reduce large-history execution overhead, coalesce refreshes and preserve historical error details.

## 0.1.0-rc.21 - 2026-10-20

- Incrementally invalidate delegated-plan discovery using the existing journal; preserve current plan, permission and execution guards and full-scan fallback.
- Keep tool artifact materialization inside the configured data root; retain existing persisted references.
- Continue from the retained RC20 public-build performance failure with full-scale real-task and offline personal-history validation.
- Synchronize bilingual release notes and generated documentation changelog.

## Unreleased

### Notes

- Nothing yet.

## [0.1.0-rc.18] - 2026-10-18

### Fixed

- Preserve genuine DeepSeek reasoning beside native tool calls and refresh current System Context on checkpoint restore.
- Coalesce equivalent background continuations under one durable owner, prioritizing new user input and preserving execution and permission boundaries.
- Settle already delivered results into durable quiet waiting until real source or verification observations change.
- Carry host observation revisions through delivery and settlement without invalidating acceptance with its own receipt.
- Avoid full journal scans before normal incremental reads while retaining strict recovery checks.

### Changed

- Synchronize bilingual release notes, README version links and generated documentation changelog.

### Release scope

- Real DeepSeek task execution, verification, delivery, cancellation and restart recovery are covered; mixed-model verifier protocol errors and successful explicit recovery are recorded separately.
- Back up the complete data root and upgrade Desktop, CLI/TUI and Gateway together. Older versions may reject new coordination events; rollback requires the pre-upgrade backup. Stable remains 0.0.18.

## [0.1.0-rc.17] - 2026-10-18

### Fixed

- Reuse validated coordination readers and replay appended journal bytes instead of full history on each progress read.
- Keep historical avatars static and restrict motion to eligible current activity.
- Prepare large terminal conversation rewrites off the main thread; retain durable completion, cancellation, failure and slot-release ordering.
- Carry frozen worker reasoning effort into child conversations and project existing tasks from their own frozen configuration.

### Changed

- Synchronize bilingual release notes, README version links and generated documentation changelog.

### Release scope

- Real-model delegation, tools, verification, cancellation and subsequent conversation are covered; screenshot review is implementer self-review. Stable remains 0.0.18.
- Back up the complete data root and upgrade Desktop, CLI/TUI and Gateway together. Rollback requires the pre-upgrade backup.

## [0.1.0-rc.16] - 2026-10-18

### Fixed

- Continue productive work after investigation and verification failures without default cumulative execution limits; preserve explicit budgets and cancellation.
- Distinguish current main replies, running child tasks and superseded historical interruptions; persist public progress across cooperative yields.
- Explain explicit budget usage and expose continuation only when the host permits it.

### Release scope

- Historical summary synchronized from the published RC16 notes. Stable remains 0.0.18; rollback requires the pre-upgrade data backup.

## [0.1.0-rc.15] - 2026-10-16

### Fixed

- Honor full local access consistently for Bot, delegated work and verification image reads; retain exact-image approval lifecycles in ask mode.
- Preserve authorized image pixels across cooperative continuation, recheck current authorization and prevent revoked or unrelated context reuse.
- Persist returned tool results before cancellation, and safely reconcile interrupted historical verification without replaying unknown side effects or resetting budgets.
- Restore focus after task cancellation when the original control actually unmounts, without stealing an intentionally moved focus.

### Changed

- Refine the macOS template menu-bar icon as a Retina cat outline, preserving the pending count.
- Synchronize bilingual release notes, README guidance, permission documentation and generated site changelog for RC15.

### Release scope

- Prerelease for continued evaluation. Stable remains 0.0.18; cloud model quality, full platform installation coverage and GA remain separate gates.
- Back up the complete data root and upgrade Desktop, CLI/TUI and Gateway together. Rollback requires the pre-upgrade backup.

## [0.1.0-rc.14] - 2026-10-11

### Fixed

- Automatically surface permission cards from actual image reads in the main Bot conversation, with truthful waiting-for-approval activity.
- Continue the original read after approval; separately settle rejection, card cancellation, reply stop and a five-minute permission deadline.
- Prevent duplicate or late approvals from reviving ended calls, and keep historical cards consistent after approval-log compaction.
- Share the local approval store across the Bot host and permission gate; preserve structured cancellation, timeout and execution evidence.

### Changed

- Restore the shimmer on active reply status text while keeping permission waits static.
- Refresh bilingual release notes, README guidance, permission documentation and generated site changelog for RC14.

### Release scope

- Prerelease for continued evaluation. Stable remains 0.0.18; real cloud vision, full platform installation coverage and GA remain separate gates.
- Back up the complete data root and upgrade Desktop, CLI/TUI and Gateway together. Rollback requires the pre-upgrade backup.

## [0.1.0-rc.13] - 2026-10-11

### Fixed

- Route out-of-project images through formal local approval and inherit exact image grants across the current Bot, child Agents, verification and restart recovery.
- Bind reusable approvals to the exact capability, arguments, workspace and execution identity; keep one-time and unrelated queued approvals separate.
- Fence concurrent permission contexts and recheck revocation, file identity, task state, cancellation and leases.
- Bound delegated verification with a five-minute overall deadline and promptly return permission denial when no approval interface exists.
- Keep cancelled file reads from displaying missing results as null.

### Changed

- Make reply details compact, put the latest execution steps first and align provider settings with Frost groups and semantic radius tokens.
- Refresh bilingual release notes, current README guidance and generated changelog for RC13.

### Release scope

- Prerelease for continued evaluation. Stable remains 0.0.18; live cloud vision, complete platform installation coverage and GA remain separate gates.
- Back up the complete data root and upgrade Desktop, CLI/TUI and Gateway together. Rollback requires the pre-upgrade backup.

## [0.1.0-rc.12] - 2026-10-11

### Changed

- Let the main Bot coordinate independent goals concurrently, send supplements, cancel incorrect work and arrange replacements within existing authorization.
- Preserve correlated parent/child questions and verified result delivery, with short coordination turns and reserved scheduling capacity.
- Persist task revisions and cancellation/handoff transitions; fence stale receipts and check uncertain outcomes before replaying work.
- Keep independent work running through main-reply interruptions and expose truthful stopping, outcome checks, cancellation and handoffs in task details.
- Refresh bilingual release notes, README, user guidance, landing-page copy and generated changelog.

### Release scope

- Prerelease for continued evaluation. Stable remains 0.0.18; GA and long-term acceptance remain separate gates.
- Rollback requires the complete pre-upgrade backup; older hosts must not write into the newer data directory.

## [0.1.0-rc.11] - 2026-10-10

### Fixed

- Cancel waiting tasks directly from chat and task details, preserving history, current host state and failure retry.
- Resume unfinished replies from durable checkpoints without replaying previous work; explain checkpoint, scheduling, exhaustion and authentication states.
- Align Details with the current message bubble and show factual activity descriptions.
- Deliver authorized local PNG/JPEG/GIF/WebP pixels to vision models and re-read images after recovery, keeping pixels out of persisted evidence and checkpoints.

### Changed

- Execute child Agents in independent conversations with durable bidirectional messaging, answer ownership and named activity.
- Retain coordination messages received during recovery; distinguish parent-agent questions from human decisions.
- Integrate product regression for cancellation, reply activity, Agent communication and image delivery; refresh bilingual notes and user guidance.

### Release scope

- Prerelease for continued evaluation. Stable remains 0.0.18. Governed history access, live-model image acceptance, complex-write Evidence and GA remain separate gates.
- Upgrade Desktop, CLI/TUI and Gateway together; rollback requires the complete pre-upgrade backup.

## [0.1.0-rc.10] - 2026-10-09

### Fixed

- Recover an empty Responses reply once without lowering reasoning effort, replaying executed tools or bypassing usage and execution limits.
- Keep current verification phase distinct from older completed reports; remove empty space after process disclosures collapse.
- Preserve optimistic answer identity through acknowledgement, duplicate-click protection and failure recovery; smooth option dismissal and message sending.
- Keep update dialogs mounted through their exit, shrink toward the measured footer progress bar and retain fast-completion and error recovery actions.

### Changed

- Place Details at the right edge on hover or keyboard focus; organize process, related tasks and supporting records in the sidebar.
- Match bot reply surfaces to avatar identity colors in both themes while preserving readable text and quotations.
- Extend product regression for combined colors, reply details, answer sending and updater motion; refresh bilingual notes and user guidance.

### Release scope

- Prerelease for continued evaluation. Stable remains 0.0.18. Governed history-query capability, complex-write Evidence and GA acceptance remain separate work.
- Upgrade Desktop, CLI/TUI and Gateway together; rollback requires the complete pre-upgrade backup.

## [0.1.0-rc.8] - 2026-10-07

### Fixed

- Persist work coordination across scheduling yields and restarts; deliver returned results once and avoid repeated dispatch or no-progress polling.
- Verify ordinary quality criteria without accidental manual gates, preserve explicit human authority and close results under the configured policy.
- Unify verification facts, clear stale verifying states and resume retries from retained work.
- Preserve provider-required reasoning history and dynamically resolve Grok request version information.
- Stabilize model and effort controls, long-error wrapping, task follow-up and evidence inspection.

### Changed

- Present complete message bubbles with technical details in the right sidebar; align messages, work and composer spacing.
- Use named-bot placeholders, compact quotes and a selected-text quote toolbar anchored to the selection.
- Rename the compact header entry to Bot settings and open configuration directly.
- Refresh bilingual notes and user guidance, retain RC7 upgrade coverage and add RC8.

### Release scope

- Prerelease for continued evaluation. Stable remains 0.0.18; complex-write Evidence and GA acceptance remain separate gates.
- Rollback requires the complete pre-upgrade backup; older writers may discard RC8 criterion authority and coordination fields.

## [0.1.0-rc.7] - 2026-10-05

### Changed

- Keep streamed replies and show actual tool actions, targets, elapsed time and active scanning highlights, with nested parameters, results and technical details.
- Show delegated work by title and latest local status, prioritizing work needing user attention; group reply evidence under one result-basis entry.
- Separate process/evidence inspection from Bot Overview and Memory. Overview describes the bot; Memory starts with saved content.
- Synchronize bilingual release notes, user documentation and the generated site changelog; retain RC6 coverage and add RC7 to the upgrade matrix.

### Fixed

- Reasoning-effort selection and popup geometry remain stable during asynchronous saves and restore correctly on failure.
- Streamed content preserves the reading position after scrolling up; expanded tool and delegated-work details survive canonical reply handoff and the next turn.
- Interactive streaming test fixtures are isolated from background cognition.

### Release scope

- Candidate for owner evaluation, with stable 0.0.18 and npm beta 0.1.0-beta.5 retained. Complex-write Evidence verification remains a separate GA blocker.

## [0.1.0-beta.4] - 2026-10-01

### Added

- Host scheduling for concurrent tasks, priorities and accepted dependencies; independent Git worktrees with explicit merge decisions.
- Pause, supersede and resume with retained task context and ordered crash recovery.
- Project objectives, read-only scheduled and event probes, factual change notifications, and report/propose/act autonomy with device budgets.
- Memory expiry, conflict handling, and file source freshness checks.

### Changed

- Custom animated bot avatars, colors and SVG controls; refreshed profile, task, memory and objective surfaces.
- Canonical task reports deduplicate unchanged host facts; card updates and evidence disclosure refresh reliably.
- Ordinary wakes and handled merge decisions cannot create additional tasks using historical user authority.
- Workspace builds run sequentially to prevent concurrent shared output cleanup.

### Limitations

- Token hard limits remain unsupported; objective tasks require acceptance unless the user explicitly enables automatic acceptance.
- TUI and remote project bot surfaces remain scheduled for Beta5. Cross-platform interactive installation and five days of owner daily use are not claimed.
- Downgrade to beta.3 or 0.0.18 keeps added project data; objectives pause while using an older app.

## [0.1.0-beta.3] - 2026-09-28

### Notes

- Third prerelease on the 0.1.0 line. The stable release remains 0.0.18.
- The default screen is the bot list. Settings → General switches back to the classic screen. Older conversations are under each bot's profile → Tasks → History.

### Features

- Needs-you cards cover approvals, decisions, and plan approval. The same item is resolved once from the conversation or the task scene.
- You can fold an interruption into the current task or stop it. A quoted message limits that action to the tasks it cites.
- Verification detail and evidence can be opened on demand. Proactivity levels, quiet hours, and the daily digest are available.
- Project memory enters the conversation and has its own page. A background pass extracts memories, and the same failure three times asks you instead of retrying.
- A stalled task or a repeated failure wakes the bot. Quick chat, screenshots, search, the tray, and shortcuts point at bots.

### Known issues

- One project still runs one task at a time. Project objectives, parallel tasks, remote viewing, and the terminal bot are not in this prerelease.
- The bot itself cannot write files. Quick chat in bot mode sends text only. A screenshot arrives as a thumbnail.

## [0.1.0-beta.2] - 2026-09-27

### Notes

- Second prerelease on the 0.1.0 line. The stable release remains 0.0.18.
- The project agent must be turned on in Settings → Developer. While that switch is off, the app stays on the current conversation screen.

### Features

- With the switch on, the main screen is a bot list: conversation, profile, bind an existing folder, or create a managed bot.
- A new or bound bot familiarizes itself with the project using read-only tools. The bot cannot write files.
- A bot can open a task on the model frozen at open time. Finished work follows the acceptance policy.
- Project memory can be remembered and withdrawn. Surfacing decides system notifications, and the tray badge counts items that need you.

### Known issues

- Project objectives, parallel tasks, the daily digest, remote viewing, and the terminal bot are not open.
- The profile memory list is view-only. Acceptance policy and a per-project model choice are shown, not edited, in the profile.
- Proactivity stays at the standard level.

## [0.1.0-beta.1] - 2026-09-26

### Notes

- First prerelease on the 0.1.0 line. The stable release remains 0.0.18, and the current conversation interface stays in place.
- Changelog generation accepts `vX.Y.Z-(alpha|beta|rc).N` notes, lists them on a beta channel, and the changelog page marks that channel as pre-release.

### Features

- A running goal can continue after the window closes.
- Approval requests persist across restart and are marked when they expire.
- Settings include model routing by kind of work. A single available model is used for every kind of work.
- Image review prefers a model that can see images.

### Changes

- Developer settings store a project-agent preference. The switch does not change the app.

### Known issues

- The bot list, project agent, memory, parallel tasks, project objectives, and remote viewing are not open.
- Installing 0.0.18 again still opens existing conversations. Conversation text is not rewritten. Settings are backed up before the schema version and project ids are written.

## [0.0.18] - 2026-09-26

### Notes

- macOS builds are now Developer ID signed (Team ID `82672N97RP`) and notarized with a stapled ticket; Release CI fails if the certificate or notarization credentials are missing, and verifies the `.app` and the update zip against the Team ID, stapler, and Gatekeeper.
- 0.0.18 is the first build whose updater replaces the app in place. Clients on 0.0.17 or earlier still download the dmg and must install 0.0.18 manually once.

### Improvements

- macOS in-app updates use the same electron-updater / Squirrel path as Windows: download the zip, verify the signing identity, quit, replace, and relaunch. The self-managed dmg download, `ready-to-open` phase, and open-installer IPC are removed; download or install failures surface the Release page as a manual fallback.
- Selection quotes are inserted into the composer body instead of rendering as file attachments; Backspace at the start of the text removes a quote.
- Goals auto-generate an acceptance report with tasks, criterion results, visual verdict, and screenshots, saved to `~/.peer-agent/goal-reports/<planId>.md`.
- UI delivery Goals arm the visual verification gate at intake, so completion requires desktop preview evidence.
- Thread models.dev `reasoning_options` through the model sync pipeline: fetched model catalogs now carry per-model reasoning effort values, saved model records persist them, and runtime effort levels prefer the synced declaration over the static OpenCode Go declaration table (which remains as fallback). Models without declared levels still get a single default level, so MiMo keeps one level while `deepseek-flash` (DeepSeek V4.1 Flash, missing from the models.dev snapshot) gains low/high/max levels via its static fallback entry alongside `hy3` (none/low/high).
- Goal delivery bindings follow the live workspace HEAD; the "Git base branch" setting and composer source pinning are removed (ADR 79).
- Hide the document tab strip when no file is open.

### Fixes

- Keep `reasoningEffortValues` model-scoped so synced levels no longer leak into the channel record.
- Surface the last failed verification-gate reason in the Goal runner continue prompt, ending the endless auto-continue loop when criteria were never recorded.

## [0.0.17] - 2026-09-23

### Fixes

- Send only the reasoning levels declared for each OpenCode Go model. Models without declared levels, including MiMo-V2.6-Flash, no longer receive the global xhigh setting and avoid the HTTP 400 chat failure.
- Align the desktop pinned bar and restore the frosted task-monitor overlay.

## [0.0.16] - 2026-09-23

### Improvements

- Add GPT-6 Sol and Luna to the subscription model catalog.
- Animate the task information card on entry and exit and narrow the default Workbench width to 420px.
- Ignore local desktop preview screenshots so acceptance artifacts are not accidentally committed.

### Fixes

- Align the busy composer's English placeholder with the Chinese free-input prompt without changing send behavior.
- Cache desktop preview evidence membership and refresh it when the evidence index changes externally.

## [0.0.15] - 2026-09-22

### Improvements

- Reorganize the task information card around outputs, exact sources, active background tasks, and on-demand environment settings.
- Refine background run details with consistent SVG icons, compact typography, separate command and log sections, and safe stop confirmation.
- Unify channel expansion, separate balance and usage, and share the image lightbox across preview entries.
- Improve narrow-window and Workbench layouts, pinned-question spacing, and plan-name display.

### Fixes

- Clear stale task details on conversation switches and distinguish current from starting branches.
- Preserve syntax highlighting for long TS / TSX source previews.
- Hide the streaming cursor during context compaction.
- Consume user replies on interrupted waiting plans and resume interrupted execution without retaining the stale blocked intent.
- Align release regression fixtures with current screenshot history, system context, UI, and isolated Qoder authentication behavior.
- Fix directory-name type checking during file-tree refresh and the open-Workbench chat header background.

### Distribution

- Desktop: macOS, Windows, and Linux. CLI archives: macOS ARM64 and Linux x64; keep `peer` and `peer-credential-helper` together.

## [0.0.14] - 2026-09-21

### Notes

- Workbench Browser and Goal preview review, more honest channel status, and chat / files-tree reliability.
- Read-only remote task routing (remote sessions, task monitor, remote media) is included. Remote control, device binding, and remote writes remain for a later release.

### Features

- Workbench Browser sessions stay alive across Goal / Files tab switches instead of reloading from scratch.
- Image lightbox with zoom, Reveal in Finder, and copy path.
- Goal visual preview review can close cleanly; a pending preview is not treated as waiting on the user.
- Read-only remote task routing: remote sessions, task monitor, and remote media viewing.

### Improvements

- Channel cards aggregate connection status across every model in the group; unavailable is marked on the collapsed model row.
- The files tree shows hidden files and only skips known junk directories.
- The model picker uses the bootstrap channel list instead of waiting on a later fetch.
- macOS fullscreen leaves room for traffic-light buttons; sidebar, chat paper, and Workbench stay aligned.

### Fixes

- A single failed model no longer paints the whole channel unavailable.
- Chat tool calls persist to disk so history survives a restart.
- Streaming thinking no longer freezes the UI; Anthropic `max_tokens` is clamped to the channel output ceiling.
- Gemini native tool pairing is preserved, and Goal visual captures reach the agent loop.
- Goal intake that already captured screenshots or task evidence is no longer dropped as plain Q&A.

## [0.0.13] - 2026-09-14

### Notes

- This release excludes remote control, device binding, and remote-access UI under development; these remain on the development branch for a later release.

### Features

- Selectable GPT context tiers and an ACP stdio agent with session model and context options.

### Improved

- Throttle thinking-stream updates and improve scroll scheduling, conversation notifications, Markdown spacing, and virtual-turn measurements.
- Use the remote DeepSeek model catalog, repair subscription model labels, retire obsolete GPT-5.5 options, and include session identifiers on OpenCode Go requests.
- Expand narrow Goal chips and improve investigation entry and branch menus.

### Fixed

- Create explicit merge commits when landing Goal worktrees and stop showing stale quality-review errors.
- Preserve assistant history across multi-turn tool calls.
- Move the pointer before local browser clicks; keep source menus clear of native browser views.
- Correct confirmation-dialog colors, settings back targets, and window-specific top spacing.

### CLI

- CLI and Desktop share version 0.0.13. Actual archive availability is determined by GitHub Release assets; keep `peer` and `peer-credential-helper` together.

## [0.0.12] - 2026-09-07

### Notes

- Selection side-chat now persists only on the first send: opening the panel prepares a draft, closing an unsent panel leaves no empty session, and the list shows the parent pointer.
- Linux Desktop x64 is a first-class GitHub Release asset (`Peer-Agent-<ver>-x64.AppImage` / `.deb`) with updater channel files (`latest-linux.yml` / `beta-linux.yml`). Builds are unsigned in stage-1 (same posture as mac ad-hoc). linux-arm64 Desktop and Linux code signing remain follow-ups. The CLI archive matrix is unchanged.
- The chat header can manage global background runs; the usage panel sums provider balances and shows quota-reset countdown.
- Goal distinguishes interruption from failure: plans recover after restart, failed plans can re-arm, and intake upgrades consume stale interruptions.

### Features

- Persist selection children on send, with a visible parent pointer in the conversation list.
- Linux x64 desktop packages and updater channel files on GitHub Releases.
- Global background-run management from the chat header.
- Unified usage / quota display, including remaining allowance and reset countdown.
- GPT-6 Astra in the subscription catalog.
- Skill install workspace picker; the sidebar lists skills from every workspace.

### Improved

- Goal panel scrolling, explorer lifecycle, and activity UI.
- Context occupancy display refreshes after compaction.
- SkillHub install identity is pinned to the publisher owner.
- Selection-child banner sits flush under the drawer header.

### Fixed

- Switching conversations no longer reloads Workbench Browser pages from scratch.
- Sidebar can show interrupted conversation status.
- Failed / interrupted Goal plans consume interruption before re-arming; intake → accepted_goal clears leftover waiting_user.
- Preload skips privileged settings sync while Electron is still on `about:blank`.
- Compaction fixture window matches the current System Context budget.

### CLI

- First-class CLI archives remain `peer-darwin-arm64.tar.gz` and `peer-linux-x64.tar.gz`.
- Install with `npm i -g @peer-agent/cli@latest`; `postinstall` downloads this release's archive.

## [0.0.11] - 2026-09-02

### Notes

- Stable release that makes the in-app browser easier to drive: click, type, and hover can target unique roles, visible text, or test ids, and they wait until the target is actually actionable.
- Switching chats and coming back no longer reloads recent pages from scratch.
- The address-bar arrow can send the current page to the system browser.
- The source picker splits local and remote branches; the env capsule shows the current Worktree.
- Qoder queue follows upstream cadence and surfaces queue status in the UI.

### Features

- Locate click/type/hover by unique `role`/`name`, visible `hasText`, or `testid`, with 0-based `nth` for same-named matches.
- Wait until the target is enabled, unoccluded, and still connected before clicking, typing, or hovering.
- Keep up to 8 recent non-blank session pages alive across conversation switches.
- Open the current http(s) page in the system browser from the address bar.
- Split the source picker into local and remote tabs; show the current Worktree on the env capsule.

### Improved

- Qoder queue honors upstream cadence and shows queue status in the UI.
- Sidebar pinned chats are more stable; stream-state races are fixed.
- Goal interrupts are no longer silently deleted; continue is not blocked by the gate.

### Fixed

- DeepSeek and form-mode model catalogs go through the declared plane instead of the Anthropic path.
- Merge-back that stopped because the worktree was already cleaned can reconcile instead of staying stuck.
- A mistaken `node_modules` symlink is removed so checkouts no longer destroy the dependency directory.

### CLI

- First-class CLI archives remain `peer-darwin-arm64.tar.gz` and `peer-linux-x64.tar.gz`.
- Install with `npm i -g @peer-agent/cli@latest`; `postinstall` downloads this release's archive.

## [0.0.10] - 2026-08-31

### Notes

- Stable release that unsticks the conversation composer: it grows with the draft, up to 20 lines, and wraps long unspaced strings instead of overflowing sideways.
- Workbench Handle jumps into the related conversation instead of expanding a merge card in place.
- Dragging the workbench wider first collapses the sidebar, then goes fullscreen.
- The sidebar adds a Pin tab; newly created branches are pushed to the remote; Goals that fail quality review can Continue fixing.

### Features

- Conversation composer auto-grows from one line to 20 lines before scrolling.
- Sidebar Pin tab lists pinned chats separately from workspaces.
- Workbench Handle opens the related thread for merge/blocked cards.
- Progressive workbench fullscreen: ~60% width collapses the left sidebar; ~80% enters fullscreen.
- Branches created in the source picker are pushed to the remote immediately.
- Continue fixing a Goal keeps the same planId when quality review has not passed.

### Improved

- Empty-home composer is taller, with workspace/branch context sitting above the input.
- Goal next actions are clearer: start, adjust, cancel, and Continue fixing.

### Fixed

- Conversation composer no longer stays locked to one overflowing row.
- Retry banners no longer linger after a terminal state; zero-countdown copy is corrected.
- Confirm-dialog inputs follow the theme fill instead of flashing white on dark UI.
- Starting a task syncs the active workspace to the task binding.

### CLI

- First-class CLI archives remain `peer-darwin-arm64.tar.gz` and `peer-linux-x64.tar.gz`.
- Install with `npm i -g @peer-agent/cli@latest`; `postinstall` downloads this release's archive.

## [0.0.9] - 2026-08-27

### Notes

- Stable release that turns isolated-task merge-back into workbench triage: clean work merges itself, stale branches can be rebuilt, and only real conflicts wait for you.
- Desktop Skills query Tencent SkillHub remotely and add a Qoder marketplace beside it. Installs still land in the local store and the grant chain.
- Source merge cards stay on the workbench. Handle auto-routes them. Blocks from the same source collapse into one.
- Creating a branch from the source picker opens a confirm dialog instead of writing immediately.
- Docs changelog is generated from `release-notes/v0.0.9.md`.

### Added

- Merge-conflict triage on the workbench (auto-clean / auto-merge / stale / conflict / blocked-env) instead of per-line red cards (ADR 69).
- Tencent SkillHub remote catalog in the Skills panel (category, keyword, pagination).
- Qoder skill marketplace next to SkillHub, with matching detail-dialog styling.
- Declineable demo merge-conflict cards on the workbench.
- Create-branch confirm dialog in the source-branch picker.

### Changed

- Workbench Handle auto-routes merge cards into the right bucket.
- Same-source merge blocks collapse on the workbench card.
- Removing a workspace keeps its conversations.
- Sidebar “add workspace” is a compact icon; session-title descenders are no longer cropped.
- Dock cat icon is inset to match neighboring apps.

### Fixed

- Source merge-back uses the product confirm dialog, not a native browser prompt.
- Demo merge conflicts can be declined instead of sticking on the workbench.
- SkillHub and Qoder detail dialogs share spacing and radius.

### CLI

- First-class CLI archives remain `peer-darwin-arm64.tar.gz` and `peer-linux-x64.tar.gz`.
- Install with `npm i -g @peer-agent/cli@latest`; `postinstall` downloads this release's archive.

## 0.0.8 - 2026-08-25

### Notes

- Stable release that turns the workbench into a cross-task radar: home shows Needs you / Peer advancing / Unread. A finished Goal is terminal — no extra result-ready acceptance bucket.
- Empty inbox fills the main column. Isolated tasks merge the worktree back on completion; unisolated work skips the handoff gate.
- Start a new task from a workspace row. The source-branch picker can search, group, and create branches.
- CLI agent loops are unbounded like Desktop. Docs changelog is generated from `release-notes/v0.0.8.md`.

### Added

- Empty workbench radar surface that stretches the main column when nothing needs you.
- Isolated complete-and-merge: isolated worktrees merge to the target branch on Goal completion.
- New-task action on a workspace row (context menu / hover plus).
- Source-branch search, grouping, and local-branch create in the composer picker.
- Isolation glyph on isolated task lines.

### Changed

- Home workbench drops leftover result-ready / acceptance buckets; pulse keeps need/run only.
- Plan titles follow intent, not the first utterance.
- Sidebar Workbench badge shows the needs-you count only.
- Mode and access sit before branch chrome.
- Composer returns to the source capsule after handoff; Worktree toggle is the next-run preference.
- Isolation cannot be toggled while a task is running.
- Attachments render as media tiles and document cards.

### Fixed

- Resume the current turn after a stream or network failure.
- Interactive CLI and Goal workers no longer inherit a 64-turn cap.
- Other workspace groups stay open when switching sessions.
- macOS traffic lights are centered in the 40px titlebar; the app icon fills the squircle.
- Sidebar selection fill follows the conversation, not the whole workspace group.
- Nested workspace shadows no longer clip; context-usage popover shadow restored.
- Overview-list jank and tray/CLI main-thread stalls.
- Shared new-task drafts clear after send; incomplete evidence can be force-archived.

### CLI

- First-class CLI archives remain `peer-darwin-arm64.tar.gz` and `peer-linux-x64.tar.gz`.
- Install with `npm i -g @peer-agent/cli@latest`; `postinstall` downloads this release's archive.

## 0.0.7 - 2026-08-25

### Notes

- Stable release that splits workspace HEAD from the conversation task line, lets new tasks pick a source branch, and shows prior Goals on the result view.
- Sidebar conversations are flat list rows; workspace names take the first line and the path moves under them.
- CLI adds Fast mode; narrow TUI Goal summaries become a Now Playing row.
- Docs changelog is generated from `release-notes/v0.0.7.md`.

### Added

- Draft composer source-branch picker that saves the workspace source without checking out git.
- Composer / header chrome that shows workspace HEAD separately from the task line or isolation mark.
- Prior Goals on the task result view (status, completed work, files already touched).
- CLI Fast mode for ChatGPT / Grok OAuth (`service_tier=priority` when admission and the flag are on).
- TUI compact Goal row restyled as Now Playing.

### Changed

- Sidebar conversation rows are a flat fill with the pin in the trailing actions, not a lifted capsule.
- Workspace name uses the full first line; path stacks on the second line.
- Sidebar titles use `--ui-font-control` so they follow appearance font-scale at chrome size.
- Opening a conversation lands on the latest messages.
- Startup loads a short workspace task preview instead of fetching every conversation for counts.
- Large diffs virtualize file-index hover; TUI streaming drops the 32ms delta buffer.
- TUI activity uses a stable `working...` highlight sweep.

### Fixed

- Missing `evidenceRefs` on historical Goals no longer crash the renderer.
- Same-workspace Goal bindings no longer leave isolation or the composer chip on a stale HEAD.
- Stale Goal handoff is not treated as an empty model reply.
- CLI prompt-cache hits survive split Responses usage details.
- Unused workspace avatar badges are removed.

### Release

- Desktop: install the platform asset from the `v0.0.7` GitHub Release.
- CLI / TUI: `npm i -g @peer-agent/cli@latest` or `npm i -g @peer-agent/cli@0.0.7`.

## 0.0.6 - 2026-08-23

### Notes

- Stable release that treats acceptance as a sign-off pack, keeps new tasks on the current workspace, and isolates to a worktree only when the user opts in.
- Workbench home is a list + detail split with independent column scrolling.
- CLI ships Linux x64 archives; `peer exec` drives Goal plans created in that run to a terminal state.
- Docs changelog is generated from `release-notes/v0.0.6.md`.

### Added

- Acceptance sign-off pack: criteria, repo changes, leftover gates, and an Evidence close gate before one-click accept.
- Task branches from the workspace base, with optional worktree isolation and a visible bound-branch line.
- Workbench split layout (list + detail), conversation-grouped home cards, and independent column scroll.
- Composer occupancy ring opens a provider-scaled request-composition breakdown.
- Headless browser tool execution when the panel is closed.
- First-class Linux x64 CLI archive `peer-linux-x64.tar.gz`; npm postinstall downloads it on linux-x64.
- `peer exec` attaches the Goal Runner to plans it created and waits for a terminal or human-stop state.

### Changed

- New tasks stay on the chosen workspace; worktrees stay off until the conversation opts in.
- Sidebar conversation rows are denser; the leading pin follows the row padding token.
- Thinking uses the weaving orb; the trailing chevron appears on hover only.
- Drop Cloud CEO and Enterprise copy from Desktop and TUI.

### Fixed

- Result drawer open no longer focuses/scrolls a message.
- Removed workspaces no longer resurface; sibling workbench cards stay stable under concurrent tasks.
- Grok OAuth keeps scope when reading shared credentials.
- Updater install button stays alive across rechecks and sleep.
- Error-boundary reload text is readable in dark theme.
- Windows / Linux no longer reserve macOS traffic-light space.

### Release

- Desktop: install the platform asset from the `v0.0.6` GitHub Release.
- CLI / TUI: `npm i -g @peer-agent/cli@latest` or `npm i -g @peer-agent/cli@0.0.6`.

## 0.0.5 - 2026-08-19

### Notes

- Stable release that graduates the `0.0.5-beta.1`–`0.0.5-beta.4` Goal workbench, review drawer, and headless CLI.
- Group pending reviews by Goal Thread on the global workbench; the result drawer reuses the current conversation and can accept a whole thread.
- Open workbench artifacts in a remembered editor with syntax highlighting; keep review cards until delivery finishes.
- Add headless `peer exec` with provider-aware model disambiguation and no default turn cutoff.

### Added

- Goal Thread grouping on the global workbench, flattened into a sibling list, with jump-to-message from a round.
- Result drawer that reuses the live chat surface, with maximize and accept-all on a thread.
- Foldable primary artifacts on task overview, with hover previews for code diffs and image thumbnails.
- Split-open control on preview headers: remembered editor, another installed app, or reveal the folder.
- Source-mode highlighting via the existing highlight.js highlighter for common languages.
- Headless `peer exec` for one Agent turn from the current directory without opening the TUI.
- Provider-aware model disambiguation so same-named models do not collide in `peer exec`.
- Persistent cwd and env for foreground `local.shell.exec` inside one conversation.
- Optional `start_line` / `end_line` on `read_file` for numbered slices.
- Single-line live thinking bar; first-run lands in chat.
- Workbench-header entry to open the current workspace's capability panel.
- Composer `@` mentions for workspace files.

### Changed

- Keep thinking collapsed until expanded; replace character arrows with linear SVG icons.
- Task artifacts show real filenames and +N/−M, with line numbers aligned to unified-diff hunks.
- Leave `peer exec` unbounded unless `--max-turns` is set.
- Keep working-set tool results inline so they stay in the current context.
- Goal plan history renders as aligned sibling cards instead of an indented tree.

### Fixed

- Restore left-side rounded corners on the session / result drawer when maximized.
- Send accepted completed cards into history; opening history no longer freezes the drawer.
- After a jump to a message, sending no longer replays the old scroll target.
- Keep virtual turns aligned so a long thread no longer opens as a blank spacer.
- Restore editor menu icons from local icns instead of leaving them blank.
- Render Markdown image syntax in chat; pack workbench cards by the shortest column.

### Release

- Desktop: install the platform asset from the `v0.0.5` GitHub Release.
- CLI / TUI: `npm i -g @peer-agent/cli@latest` or `npm i -g @peer-agent/cli@0.0.5`.

## 0.0.5-beta.4 - 2026-08-18

### Notes

- Follow-up beta on the `0.0.5` line after `0.0.5-beta.3`.
- Add headless `peer exec` with provider-aware model disambiguation and no default turn cutoff.
- Persist foreground shell cwd/env across calls, and let `read_file` return a numbered line range.
- Keep the thinking ticker collapsed until expanded; restore editor menu icons and linear SVG arrows.

### Added

- `peer exec` runs one Agent turn from the current directory without opening the TUI.
- Provider-aware model disambiguation so same-named models do not collide in `peer exec`.
- Persistent cwd and env for foreground `local.shell.exec` inside one conversation.
- Optional `start_line` / `end_line` on `read_file` for numbered slices.

### Changed

- Leave `peer exec` unbounded unless `--max-turns` is set.
- Keep working-set tool results inline so they stay in the current context.

### Fixed

- Hide the live thinking ticker until the thinking block is expanded.
- Restore editor menu icons from local icns instead of leaving them blank.
- Replace character arrows with linear SVG icons.
- Pass an unbounded turn limit when TUI `exec` omits `--max-turns`.

## 0.0.5-beta.3 - 2026-08-17

### Notes

- Follow-up beta on the `0.0.5` line after `0.0.5-beta.2`.
- Restore left-side rounded corners on the session / result drawer.
- Accepted completed cards move into history without freezing the drawer; sending after a message jump no longer flashes the old target.

### Fixed

- Restore the left-side rounded corners on the session / result drawer so maximize no longer clips them into a square.
- Send accepted completed cards into history; opening history no longer freezes the drawer.
- After a successful jump to a message, keep that one-shot navigation from replaying on send so the view does not scroll back and flash the old target.

## 0.0.5-beta.2 - 2026-08-17

### Notes

- Follow-up beta on the `0.0.5` line after `0.0.5-beta.1`.
- Open workbench files in the remembered editor, highlight source previews, and keep accept cards until delivery actually lands.
- Clicking a Goal Thread round jumps to the matching message; long chats no longer open as a blank spacer.

### Added

- Split-open control on preview headers: open the current file in the remembered editor, pick another installed app, or open/reveal the containing folder.
- Source-mode highlighting via the existing highlight.js highlighter for common languages such as jsx/tsx; unknown languages and files over the 20k-character cap stay as plain text.

### Changed

- Task artifacts show real filenames and +N/−M, with line numbers aligned to unified-diff hunks instead of generic “code change / new file” labels.
- Goal plan history renders as aligned sibling cards instead of an indented tree.

### Fixed

- Keep virtual turns aligned with the live viewport so a long thread no longer opens as a blank spacer.
- Keep accept cards visible until delivery actually finishes, then celebrate and dismiss; rebase when the target branch moved, and keep conflicts visible with a retry path.
- Clicking a Goal Thread round scrolls to the matching message instead of only opening the conversation at the default position.
- Stop appending the same streaming delta twice.

## 0.0.5-beta.1 - 2026-08-16

### Notes

- First published beta on the `0.0.5` line after stable `0.0.4`.
- Bring Goal Threads onto the global workbench, reuse live chat in the result drawer, and fold primary artifacts into task overview.
- First-run lands in chat; thinking stays on a single live line.

### Added

- Goal Thread grouping on the global workbench, flattened into a sibling list instead of a nested tree.
- Result drawer that reuses the live chat surface, with maximize and accept-all on a thread.
- Foldable primary artifacts on task overview, with hover previews for code diffs and image thumbnails.
- Single-line live thinking bar that follows the latest tail.
- Workbench-header entry to open the current workspace's capability panel.
- Composer `@` mentions for workspace files, without false attachment errors.
- First-run landing directly in chat.

### Changed

- Result view reuses chat turn rendering and can preview images and HTML.
- Workbench cards pack by the shortest column; character icons become linear SVGs.
- Empty home hides the composer when no provider is configured.
- Accepting a result card refills the list more smoothly.

### Fixed

- Render Markdown image syntax in chat.
- Keep self-parent Goal Threads grouped on one card.
- Make `@` picker rows usable, pin folders, and keep highlight around session ids.
- Enlarge images in the result view and stop clipping result-card corners.
- Let background tasks schedule the in-conversation browser.
- Stamp changelog `generatedAt` with a real time so docs-site drift gates stay honest.

## 0.0.4 - 2026-08-14

### Notes

- Stable Task Flow release that gathers Goal landing, workbench collaboration, and channel expansion since 0.0.3.
- Collapse follow-up Goals into one Goal Thread and keep a single workbench card.
- Run bound Goals in an isolated Git worktree, land accepted changes back into the original workspace, and close the delivery-routing plus quality-review loop.
- Add OpenRouter as a first-class official API channel, and expose Grok Fast / xhigh.
- Keep workbench discussions, read state, search, and refresh steadier, and open project folders from the sidebar.

### Added

- Goal Thread grouping for related acceptance cards, including follow-ups that omit `parentPlanId`.
- One result card per thread, bound to the latest pending round, with a compact parent/child tree.
- Isolated Goal landing with a visible delivery handoff after acceptance.
- Delivery-type routing and a quality-review loop that starts after the result is viewed.
- Official OpenRouter API as a third-party OpenAI Chat channel with a prefilled base URL and API key.
- Grok Fast mode and a higher xhigh reasoning effort.
- Project-folder sidebar entry instead of closing the workspace.
- Running-task sidebar markers, unread project discussions, workspace-grouped conversation search, and a result-drawer scroll button.

### Changed

- Query task overview from the current session or workspace index, merge scroll probes, and pause background refresh under drawers.
- Keep the home discussion section even when nothing is unread, and show the full result-ready queue.
- Merge workbench broadcasts, skip hidden reloads, back off tray rebuilds, and cache unchanged plan indexes.
- Persist task-overview read state, unify running / interrupted card hierarchy, and reduce refresh flicker.
- Keep continuing an existing task separate from submitting new input, and preserve reasoning effort when restoring a session.
- Rewrite README and docs landing copy around fully open source (MIT) and task-flow handoff / continuity / follow-up.

### Fixed

- Fix drawer, scroll, and input jank when multiple tasks run in parallel.
- Preserve interrupted Goal state, and stop unread task progress events from slowing the current page.
- Treat vanished worktrees as already cleaned, collect worktree changes before cleanup, reconcile the foreground runner, and keep unaccepted plans across follow-ups.
- Unify SkillHub toolbar control radius.
- Restore the open-sky cat brand icons instead of the full-bleed day and night illustrations.

### Release

- Desktop: install the platform asset from the `v0.0.4` GitHub Release.
- CLI / TUI: `npm i -g @peer-agent/cli@latest` or `npm i -g @peer-agent/cli@0.0.4`.

## 0.0.4-beta.4 - 2026-08-14

### Notes

- Collapse follow-up Goals into one Goal Thread and keep a single workbench card.
- Add OpenRouter as a first-class official API channel.
- Keep workbench discussions and the full pending-result queue visible, and throttle refresh storms.
- Align README and docs narrative around fully open source plus task flow.

### Added

- Goal Thread grouping for related acceptance cards, including follow-ups that omit `parentPlanId`.
- One result card per thread, bound to the latest pending round, with a compact parent/child tree.
- Official OpenRouter API as a third-party OpenAI Chat channel with a prefilled base URL and API key.

### Changed

- Keep the home discussion section even when nothing is unread, and show the full result-ready queue.
- Merge workbench broadcasts, skip hidden reloads, back off tray rebuilds, and cache unchanged plan indexes.
- Rewrite README and docs landing copy around fully open source (MIT) and task-flow handoff / continuity / follow-up.

### Fixed

- Unify SkillHub toolbar control radius.
- Restore the open-sky cat brand icons instead of the full-bleed day and night illustrations.

### Release

- Desktop: install the platform asset from the `v0.0.4-beta.4` GitHub Release.
- CLI / TUI: `npm i -g @peer-agent/cli@beta` or `npm i -g @peer-agent/cli@0.0.4-beta.4`.

## 0.0.4-beta.3 - 2026-08-14

### Notes

- Run bound Goals in an isolated Git worktree, land accepted changes back into the original workspace, and close the delivery-routing plus quality-review loop.
- Expose Grok Fast / xhigh and replace workspace-close with project folders.
- Refresh app and docs brand assets, and keep the docs changelog in sync with this release.

### Added

- Isolated Goal landing with a visible delivery handoff after acceptance.
- Delivery-type routing and a quality-review loop that starts after the result is viewed.
- Grok Fast mode and a higher xhigh reasoning effort.
- Project-folder sidebar entry instead of closing the workspace.
- A result-drawer scroll button for long results.

### Changed

- Shorten the sidebar wordmark to Peer and refresh Desktop / docs brand assets.
- Drop the result-drawer subtitle, move home-card runtime meta onto the action row, lock the chat header height, and cap acceptance shatter particles.
- Keep Goal progress compact and isolate the drawer workbench from the main one.

### Fixed

- Abort in-flight file search and skip stale home hydrates.
- Start the first runner turn after intake handoff, keep the old plan when a new Goal starts in the same conversation, and preserve unaccepted plans across follow-ups.
- Treat vanished worktrees as already cleaned, collect worktree changes before cleanup, and reconcile foreground runner state.
- Close the result drawer before card shatter, open project folders from the workspace context menu, and keep Grok xhigh above a stale effort cache.
- Render markdown links, draw the decision arrow as SVG, and show the total discussion count.

### Release

- Desktop: install the platform asset from the `v0.0.4-beta.3` GitHub Release.
- CLI / TUI: `npm i -g @peer-agent/cli@beta` or `npm i -g @peer-agent/cli@0.0.4-beta.3`.

## 0.0.2 - 2026-08-10

### Notes

- Graduate the full `0.0.2-beta.1` → `0.0.2-beta.5` line to the stable `latest` channel.
- Move Peer from tool-capable chat toward a Task Flow Agent: structured intake and follow-up questions, complexity-aware planning, persisted goals, and Evidence-backed completion.
- Preserve the governed local chain: Manifest → Runtime Projection → Tool Call → PermissionGrant → Evidence.

### Added

- Add Agent / Plan / Goal workflows with persisted plan graphs, subtasks, pause/resume, `waiting_user`, and read-only Explorer investigations.
- Add executable success criteria (command, test, file-exists, file-contains) with `criterionResults` and `evidenceRefs` as the completion gate.
- Add the global Workbench for advancing tasks, results awaiting acceptance, history, background shell threads, and continue-task flows.
- Add conversation-driven Automation proposals, isolated Git worktree runs, commit/diff artifact refs, run receipts, history, and tray status.
- Add an embedded Browser with visible navigation, click, type, DOM, and screenshot tools under PermissionGrant + Evidence.
- Publish the host-neutral Open Runtime packages: `@peer-agent/protocol`, `@peer-agent/runtime-core`, and `@peer-agent/runtime-sdk`.
- Add SkillHub, MCP/tool controls, skill details/capsules, tool definitions, provider channel wiring, and uninstall paths.
- Add npm-installed CLI/TUI binaries, `/version`, shared conversations/settings, and clearer runtime feedback.
- Protect a random vault master key with the platform keychain while encrypting Provider API keys and OAuth tokens locally with AES-256-GCM.
- Share Provider metadata, default model selection, and credential access across Desktop, TUI, and CLI on the same machine.
- Support custom OpenAI / Anthropic-compatible endpoints plus main-model / fallback-vision routing for text-only models.

### Changed

- Share runtime, System Context, conversation data, and `~/.peer-agent` configuration across Desktop, TUI, and CLI.
- Stabilize prompt prefixes and add cache metrics, including ChatGPT Responses cache-hit token accounting.
- Refine the workspace tree, composer, model strip, task cards, usage charts, and result-acceptance motion.

### Fixed

- Fix streaming scroll, context-usage restoration, provider stream metadata, Qoder local-auth errors, Kimi reasoning, Automation idempotency, and stale result-acceptance state.
- Harden long-task continuity with compaction, continuity sources, prompt checksums, and Evidence-preserving resume behavior.

### Release

- Desktop: install the platform asset from the `v0.0.2` GitHub Release.
- CLI / TUI: `npm i -g @peer-agent/cli@latest` or `npm i -g @peer-agent/cli@0.0.2`.
- Memory, self-evolution, full multi-agent collaboration, Agent swarm, and Canvas remain planned and are not shipped in 0.0.2.

## 0.0.2-beta.5 - 2026-08-10

### Notes

- Turn the Desktop workbench into a real task hub: global workbench separate from workspace views, task overview/history drawers, result-acceptance animations, continue-task flows, a flattened workspace sidebar tree, skill capsules, and chat/usage polish.
- Skills gain tool definitions, uninstall paths, header capability-list detail entry, and more readable SkillHub install errors.
- Local capability execution, explicit authorization, and Evidence remain unchanged.

### Added

- Separate the global workbench from workspace views to centralize in-progress tasks, results awaiting acceptance, and history, with task overview and history drawers.
- Show plan steps on advancing cards, continue the same task for unaccepted results, and animate accept cards with right-to-left shatter transitions.
- Show completion time on result-ready cards and drop stale unaccepted results from the acceptance queue.
- Surface Peer background shell threads in the workbench.
- Flatten the sidebar into a workspace tree; pick a draft workspace for new chats and lock the workspace for existing chats.
- Track lastReadAt / markRead watermarks so recent discussions become unread-only “discussing”.
- Surface conversation task context in chat; show the full goal step list on dock hover.
- Open skill detail from the header capability list, show skill capsules, and make SkillHub install errors readable.
- Add skill tool definitions, provider channel wiring, and skill uninstall.
- Add cache metrics engine and prompt-prefix stabilization; report prompt cache hit tokens for ChatGPT Responses usage.
- Add TUI `/version` slash command to show the CLI version.

### Changed

- Unify chat composer padding, enlarge the stop glyph, refine action-row/attach-chip spacing, use a text-only editing banner, and apply a control-level model-strip font.
- Restore last context-usage display when switching sessions.
- Collapse accept cards so the list slides up; restore dual-column workbench result cards.
- Smooth usage-trend chart corners; shorten task-overview copy.
- Keep open tooltips during stream auto-scroll; wire the running dot to the status token.

### Fixed

- Reopen the same task when continuing unaccepted results instead of starting another.
- Surface waiting-for-user tasks correctly in the workbench.
- Fix `durationLabel is not defined` crash in GlobalWorkbenchPage.
- Open the workbench correctly after workspace switches; stop sidebar rows from clipping.
- Stop streaming scroll bounce from an out-of-sync virtual spacer.
- Show six recent discussions on the task overview; align discussion-status fallback assertions.
- Map Qoder local-auth errno codes to readable errors and fall back to the host node for auth reads.
- Fix provider stream metadata, skill id extraction, and task-overview rules.
- Center the skill-detail close icon geometrically; align skill card radius.

## 0.0.2-beta.4 - 2026-08-07

### Notes

- Bring the full Tencent SkillHub skill marketplace to Desktop, with remote metadata sync, verified install-time ZIP download, global/workspace install scope, and uninstall.
- Preview local chat attachment images inline, and polish Kimi multi-level reasoning effort plus several Desktop detail interactions.
- Local capability execution, explicit authorization, and Evidence remain unchanged.

### Added

- Sync SkillHub marketplace metadata into a local paginated index with search, category filters, sorting, background resume, and last-complete-snapshot fallback.
- Install SkillHub skills after Ed25519 platform signature, ZIP MD5, hash v1 content fingerprint, and archive safety checks into the existing Skill Store.
- Choose install scope in the marketplace detail panel: global (`userData/skills`) or current workspace (`workspace/skills`).
- Uninstall user-installed skills from the installed list; project-level workspace skills stay protected.
- Render local chat attachment images inline through a dedicated file data-url IPC path.

### Changed

- Prefer SkillHub `iconUrl` for marketplace avatars, with letter fallback.
- Use the shared Dropdown for marketplace category filtering and flatten nested detail chrome around install actions.
- Map Kimi Coding Plan / Moonshot to official off/low/high/max effort and align the discrete effort slider geometry.
- Clarify Automation detail header hierarchy and check for updates when the app is reactivated.

### Fixed

- Close the skill detail overlay with the shared exit animation after uninstall instead of hard-unmounting it.
- Keep marketplace card footers bottom-aligned across equal-height grid cards.

## 0.0.2-beta.3 - 2026-08-06

### Notes

- Make Automation run results easier to find, trace, compare, and control while preserving Fresh Run, isolated-worktree, immutable Receipt, permission, and Evidence boundaries.
- Continue polishing Automation proposals and the Desktop composer experience.

### Added

- Persist final Automation summaries in immutable Run Receipts, with a final-assistant-message fallback and an explicit successful-run fallback.
- Show recent Automation results in Overview and the system tray, with direct navigation to the exact Run.
- Compare the current result with the previous completed result and optionally notify only when a successful result changes.
- Project Automation conversations back to their origin workspace and expose a clickable Automation origin badge in Fresh Run chats.

### Changed

- Refresh Automation Runs and the selected Receipt when runtime state changes.
- Collapse terminal Automation proposals by default, clear proposal cards after confirm or cancel, and use clearer green active-status pills.
- Tighten home composer controls and keep Automation proposal cards from flex-collapse.

### Fixed

- Convert missing-runner and asynchronous startup failures into visible failed Runs with failure Receipts.
- Preserve idempotent Automation proposal confirmation after the proposal card is cleared, returning the original Receipt without creating a duplicate.
- Update `lastRunAt` on terminal Automation states and skip intake-contract handling for system-task notifications.

## 0.0.2-beta.2 - 2026-08-06

### Notes

- Desktop polish release after 0.0.2-beta.1, focused on composer attachment layout, action-bar spacing, and cascading model-menu placement.
- Local capability execution, explicit authorization, and Evidence remain unchanged.

### Fixed

- Keep pasted image thumbnails on a dedicated composer row so they no longer cover draft text.
- Tighten home/session composer padding around the bottom action bar.
- Align cascading model submenus to the current provider row instead of stacking from the first item.

## 0.0.2-beta.1 - 2026-08-05

### Notes

- First public beta in the 0.0.2 line, building on the 0.0.1 stable release.
- Local execution, explicit permission grants, and Evidence remain the governing boundary for all new Automation and Workbench capabilities.

### Added

- Create scheduled Automations from structured proposals in conversations, with explicit confirmation, idempotent identity checks, and authoritative creation receipts.
- Prompt-first Automation Center creation with model-assisted detection, editable generated plans, confirmation overlays, access presets, and tray runtime status.
- Workbench file create / folder create, refresh, and filter actions.
- Configurable model context-window tiers carried into chat runtime budgeting.
- Automatic update checks and localized release prompts.

### Changed

- Unified settings, capability, Automation, and import toggles on accessible Switch / Checkbox controls with governed theme tokens.
- Improved Provider connection flows, model catalog handling, refresh-result preservation, service icons, and model settings.
- Let CSS own chat composer auto-sizing with a higher thread input limit, avoiding synchronous per-character layout measurement.
- Bounded TUI streaming refresh, Markdown, and syntax-highlight work for more stable long-session rendering.
- Kept TUI theme state aligned with the palette actually applied after system-theme changes.

### Fixed

- Clear or replace context accounting correctly after external conversation reloads.
- Release the Workbench layout column outside Chat while preserving the user's open state.
- Align Workbench file opening, directory refresh, and watcher calls with their canonical interfaces.
- Prevent stale, repeated, or cross-conversation Automation proposals from creating duplicate tasks.
- Preserve Provider catalog refresh results and surface Automation runtime status in the tray.

## 0.0.1 - 2026-08-04

### Notes

- First stable / latest release. **Graduates the full `0.0.1-beta.7` → `0.0.1-beta.49` line**, not just the beta.49 delta.
- beta.49 is only the freeze point; this section summarizes the product surface proven across the beta series.

### Added

- Desktop shell + CLI (`peer`) with shared runtime/config model.
- Agent / Plan self-driven workflows (plans, subtasks, evidence, next steps).
- Conversation UX foundations: streaming, reasoning display, trackable compression, long-session stability, attachments/queue.
- Provider connection center: official API, OAuth, custom compatible, and third-party / coding-plan templates.
- Brand icons + locked centered modal for add-provider setup; confirm-before-delete for provider groups.
- Third-party / coding-plan channel set (DeepSeek, GLM CN/Global, Kimi/Moonshot, MiniMax CN/Global, Volcengine Ark, Xiaomi MiMo/Token Plan, Aliyun Bailian, OpenCode Go, and more).
- MCP local management / OAuth / tool toggles.
- Browser workbench readiness + screenshot visual context.
- Usage/quota surfaces and Desktop/CLI accounting alignment.

### Fixed / Hardened

- Runtime hardening across compression, usage, stream-loop guards, main-process and update paths (accumulated through the beta line).
- Local credential security paths (e.g. OS keychain).

## 0.0.1-beta.49 - 2026-08-04

### Added

- Third-party / coding-plan service templates: GLM Coding Plan (CN/Global), Kimi Coding Plan, Moonshot, MiniMax (CN/Global), Volcengine Ark, Xiaomi MiMo / Token Plan, Aliyun Bailian Coding Plan, and OpenCode Go (OpenAI / Anthropic).
- DeepSeek official API channel (`api.deepseek.com`).
- Provider / model brand icons for Zhipu, Kimi/Moonshot, MiniMax, Volcengine, Xiaomi, Bailian, and OpenCode.
- Locked provider setup modal: keep the service catalog behind a centered modal; lock channel + auth to the selected template; collapse official advanced fields with expand/collapse animation.
- Confirm-before-delete for provider channel groups.

### Fixed

- Browser workbench waits for workspace registration; inject `ensureBrowserReady` into the agent tool path; feed screenshots into visual context.
- Preserve frosted glass styling in production builds.
- Service catalog dark-theme surfaces.
- Stop Qoder pricing backfill thrash.
- Add spacing above the first chat message.

## 0.0.1-beta.48 - 2026-08-03

### Added

- Unified provider catalog with service templates and catalog motion on the connect-a-model surface.
- Conversation-bound Browser panel reveal for the current chat.
- Qoder private-channel copy labels the channel as local CLI and documents connect prerequisites.

### Changed

- Model / channel settings lists no longer block on OAuth silent refresh: list APIs return local data immediately, coalesce a single background refresh, and push `llm:oauth:refreshed` only when credentials actually change.
- Desktop auto-update channel graduates from beta to stable by default for installed clients.
- Usage stats group providers by channel instead of model-entry UUID; By Model shows the configured `modelLabel`.

### Fixed

- Qoder context-tier projection anchors the input reserve to the smallest tier that fits `max_input_tokens`, so a selected 1M tier projects ~980k usable input instead of collapsing to 180k.
- Restored conversation context windows reproject capacity from the live model tier while keeping occupied tokens from the snapshot (no more stale 180k UI after tier changes).
- Goal Runner stream remaps keep `turnStartedAt`, so the turn timer no longer resets mid-run.
- Goal permission gate allows fresh command requests through instead of blocking legitimate capabilities.
- ChatGPT subscription pricing no longer thrash-backfills models.dev prices.
- UI polish: unify modal frosted glass and chip/panel radii for tooltips and sidebar branch badges.

## 0.0.1-beta.47 - 2026-08-02

### Added

- Markdown code-block syntax highlighting and diff add/remove coloring.
- Per-request Provider / Model attribution for billing and token usage.
- Desktop architecture gates for lifecycle, IPC ownership, dependency direction, overlay, and motion primitives.

### Changed

- Unified Desktop glass styling (window chrome, vibrancy layout, dark contrast, shared overlay radius).
- Improved file-tree information hierarchy and browsing presentation.
- Electron Main single Composition Root with named startup phases, fatal/optional semantics, reverse rollback, and idempotent cleanup.
- Governed startup order: Local Runtime ready → Desktop IPC registration → first Renderer window.
- Centralized IPC / preload catalog; no direct IPC registration in `main.mjs`.
- Shared Desktop/TUI host-neutral surface via `@peer-agent/runtime-node`.
- Hide unfinished Appshots settings entry from the product surface.

### Fixed

- Long-conversation main-thread stalls by moving expensive work off critical interaction paths.
- Stream text jitter via animation-frame paced incremental updates.
- Compaction concurrency for a single conversation; surface real failures and refresh context usage after compaction.
- Goal handoff terminal-state retention and runner timing sync after recovery.
- macOS Dock reactivation recreates the main window after it was closed.
- Qoder FREE_INPUT keeps `image_url` parts; thinking effort aligns with `reasoning_effort`.
- Missing cache-write tokens no longer reported as a fabricated zero.
- Conversation Store tests no longer read/write real user data.
- Appearance-preview duplicate titles, lost code line breaks, and extra blank spacing in diff lines.

## 0.0.1-beta.46 - 2026-07-31

### Added

- Quick Chat system menus: workspace / mode / access / effort via native `Menu.popup`; models grouped by provider submenus.
- Single-line Quick Chat capsule by default (grows with content); Codex-style image attachment chips.

### Changed

- Quick Chat theme sync with light/dark/system; rely on window vibrancy without CSS fill covering native material.
- Shorter Agent/Plan mode menu copy; denser capsule spacing.

### Fixed

- IME composition Enter no longer sends in main Composer and Quick Chat.
- Quick Chat menu selection updates the bar (selection IPC + Menu click/close race).
- Menu.popup uses window-local coordinates so menus stay near the trigger.
- Composer attachment strip isolated from draft re-renders.
- Desktop provider/OAuth/quota/model-catalog traffic stays on Electron `net.fetch` (system proxy + macOS trust store).
- Cold-start first paint: defer window show until ready-to-show; boot background + error boundary.
- TUI: Desktop model-entry uuid binding; system-context prompt alignment; workspace name in terminal tab title; hide sticky YOU while target user bubble is visible.

## 0.0.1-beta.45 - 2026-07-29

### Added

- Goal active runtime timing display during plan execution.
- Goal durable checkpoint/idempotency and compaction follow-ups.
- Virtual chat turn list isolation and background stream buffer for inactive conversations.
- Browser overflow menu P0, password manager Phase 1, Chrome site-cookie import; Files tree refresh/light watch.
- Qoder credits/discounts/quota in settings and context ring.
- GPT reasoning summary split from reasoning text; GPT-5.6 reasoning tiers.
- TUI prompt cache hit rate.

### Changed

- Stop stream frames from invalidating PlanCard memo via split InteractionContext + stable selectInteractionOption.
- Coalesce soft runner-progress IPC (100ms), dedupe dual-channel runner snapshots, and cache local Qoder catalog reads (5s TTL).
- Memoize GoalPlanPanel view model and relation props.
- Composer CSS field-sizing autosize; defer historical attachment image loading/decoding.
- Frost glass polish for overlays, selected sidebar rows, Goal/Quick Chat/Skills surfaces.
- Semantic, budget-safe context compaction; persist provider_usage at observe time.
- Remove the unused `cu-proxy-core` Rust health stub and `local.health` scaffold (capability, provider, IPC, packaging, and tests). Keep `peer-credential-helper`.

### Fixed

- Tray More: native submenu for conversations 6–20; stop hard-clamping tray recent list to 5 or only opening the app.
- Sidebar context menu portal + viewport clamp.
- Stick-to-bottom during streaming after jump-to-latest.
- ChatGPT overload/server_error retries; Qoder queue/duplicate stream retries; recovering-fetch rebuilds RequestInit on connection retries.
- Attachment unsupported copy reflects that agents can still read local files.
- GPT subscription context window restored to 258k; stop requesting reasoning summary by default.
- Browser visible readiness wait; assorted sidebar/status-dot/workspace hover/docs dark theme fixes.


## 0.0.1-beta.44 - 2026-07-28

### Added

- Default **Agent** mode with L0–L3 adaptive planning, diagnosis gate for symptom fixes, and Plan kept as approval-gated workflow.
- macOS menu-bar tray for recent sessions and quick activation.
- Skills global/workspace split and capability detail dialog.
- First-run model setup path for empty chat.
- Product documentation site (landing + changelog + denser docs content).

### Changed

- Desktop/CLI mode product surface is Agent/Plan only; legacy `goal` displays as Agent and keeps the self-driven kernel.
- Cap `write_file` payload size and raise stream idle timeout.
- Widen docs changelog content measure.

### Fixed

- CLI multi-image paste: same-basename files no longer collapse; local path strings no longer leak into message text.
- CLI mode picker no longer exposes Goal as a separate selectable mode.
- Preserve continuity during compaction; prevent glued GPT reasoning status phrases.
- Sidebar no longer flashes empty conversation list on refresh; softer sidebar edge.
- Keep protocol tests out of npm package dist.


## 0.0.1-beta.26 - 2026-07-07

### Added

- Goal mode now runs an intake discrimination phase before creating a goal: a pure Q&A silently reverts to normal chat, an ambiguous ask triggers a clarifying question, and only a clear goal is accepted and self-driven — no more "turn every message into a goal".
- New qoder CLI model provider: connect via local CLI auth without storing remote credentials in the app.
- LLM model list is now a grouped accordion — models fold under their group, share credentials per group while keeping per-model params; model drawers and icons unified.

### Fixed

- Chat scroll position is now remembered per conversation when switching conversations.
- Adding a model under a group no longer re-shows provider-level fields (channel/auth/BaseURL/APIKey) already inherited from the group.
- Aligned the context window for ChatGPT subscription mode.
- Fixed duplicated body text on stream reattach.
- Fixed duplicated tool-call segments on stream reattach.
- Conversation list no longer flashes an empty "no conversations" state during refresh; stale slow responses can no longer overwrite a newer view.

## 0.0.1-beta.25 - 2026-07-06

### Added

- Goal auto-execution binds to the target repo workspace so cross-repo actions land in the right place, with run-trace tracking surfaced in the Goal panel.
- New `--ui-*` semantic token layer; chat UI styles migrated onto it for theme consistency and easier future theming.

### Changed

- Add/edit model provider now opens a centered Overlay modal instead of an inline form at the bottom of the list.
- Goal task breakdown wording is plainer: subtask titles drop jargon and packed numbering in favor of one plain sentence per step.

### Fixed

- Chat cancel now goes through the same-origin gateway instead of a bare cross-origin fetch, fixing cross-origin auth 401.
- Thinking-state animation: removed the extra dots on the active "thinking" state and fixed the shimmer sweep.

## 0.0.1-beta.11 - 2026-06-24

### Added

- Workbench diff view resolves and opens cross-repo file paths; file path links in chat are clickable.
- Model configuration supports duplication for non-subscription providers.
- Anthropic xhigh reasoning tier maps faithfully to native `output_config.effort=xhigh` instead of folding into high.

### Changed

- Default workbench width increased from 420 to 600.
- Workbench auto-expands when a follow-up plan is created within the same conversation.
- Rounded corners on the updater modal mascot icon.
- Removed dead `targetRatio` / `keepRecentCount` code from context compaction (no behavior change).

### Fixed

- Path links are resolved by actual file existence, no longer mistaking git branch names or `org/repo` strings for clickable local paths.
- Goal plan panel scrolling: cards are no longer compressed, the body scrolls correctly, and the progress bar shows in the main card.

## 0.0.1 - Unreleased

Status: active development.

Scope:

- Initialize the Electron desktop shell.
- Add BUC OAuth2.1 PKCE authentication.
- Add client bootstrap, Cloud Runtime state, local session state, capability registry, and project index.
- Add `zh-CN` / `en-US` i18n scaffolding.
- Add architecture documents for engineering philosophy, project structure, i18n, Codex.app reference, BUC authentication, and Chat parity.
- Add protocol contracts for local capability execution.
- Add Chat parity protocol contracts for conversation, execution, channel, memory, and share.
- Add `chat-kernel` SSE parser, chat reducer, thinking reducer, confirmation reducer, message action gates, and tests.
- Add Electron main-side Cloud Chat Gateway and preload IPC surface for real conversation, message stream, execution, assistant, and agent APIs.
- Add renderer Cloud Chat Surface for real cloud conversations, streaming messages, Thinking / Tool timeline, and human confirmation review actions.
- Add Cloud Chat Gateway coverage for Web parity APIs: message mutation, branching, Working Memory, Memory Wiki, Billing, Thinking detail state, and Share.
- Add client-side Channel runtime filters for web, DingTalk direct/group, RoundTable, Automation, and Share conversations.
- Add minimal `client_tool_call` handling: local ToolCall card, permission approval, `local.health` execution, Evidence creation, and Cloud Gateway result reporting.
- Add client message operation surface for copy, branch, single-message share, truncate, message deletion, and conversation deletion against real Cloud Chat Gateway APIs.
- Add context panel parity for Memory Wiki status/pages/initialization and Share list/continue/revoke using real Cloud Chat Gateway APIs.
- Add Composer Agent runtime controls for real Agent list selection, assistant suggestions, and inline completion.
- Add rich message rendering for images, references, assistant actions, sender/skill metadata, and structured render data.
- Add user-triggered Runtime Projection publishing so local Capability Manifests are sent outbound to Cloud Gateway only after local consent.
- Add outbound Local Capability Proxy polling controls for client_tool_call tasks, keeping cloud-to-local work on a client-initiated connection.
- Add desktop Execution Inspector parity for real Cloud Execution status and COT event snapshots.
- Add P2 Cloud Governance bridge for Access, Automation, RoundTable, and Agent Evolution Patch APIs with a task-local governance panel.
- Add Cloud Observability bridge for message/conversation trace, Tool Call statistics, Thinking list, Memory Compile, and Agent Billing real APIs.
- Add per-message Cloud Inspector for real message detail, trace, Tool Calls, Thinking, and context APIs.
- Add Execution Inspector evidence for real execution detail, final result, and source-trace APIs.
- Add Execution Inspector controls for real execution list, related Shadow executions, and cancel APIs.
- Add Dispatch Review panel for real pending dispatch lookup and approve/reject confirmation APIs.
- Add Chat Statistics panel for real overview, trends, tool ranking, user ranking, and realtime statistics APIs.
- Add Chat Statistics cloud export bridge for `/api/chat/statistics/export`, with local JSON/CSV snapshot fallback when the cloud returns no artifact.
- Add Chat Statistics local export snapshots through Electron save dialogs using real cloud statistics data.
- Add Agent Studio panel for real OpenClaw scene, event, channel, channel session, and explicit enter APIs.
- Add OpenClaw Governance read-only directory panel for real catalog, identity, capability, memory evolution, release, alert, remediation, and effective-config APIs.
- Add Agent Memory Review panel for patch clues, memory candidates, simulation evals, training runs, Peer Agent backflow, and related Shadow execution review.
- Add read-only Channel Evidence panel for DingTalk, RoundTable, enterprise callback clues, and raw source metadata from real conversation/message data.
- Expand OpenClaw Governance read-only parity for service refs, memory workspaces/snapshots, model/credential/eval policies, schedules, human takeovers, and upgrade jobs.
- Add OpenClaw write-action gate matrix for real Governance and Studio POST surfaces, keeping high-risk writes blocked until policy, confirmation, audit, and Evidence contracts are wired.
- Add Agent Memory migration/simulation write-action gate matrix for real pre/local-only endpoints without exposing execution buttons.
- Add a client-cloud parity completion audit mapping the 0.0.1 goal to concrete artifacts, verification gates, and remaining blockers.
- Add executable `parity:audit` gate for client-cloud parity artifacts and blocked write-policy coverage.
- Add production E2E validation runbook, report template, and `prod-e2e:validate` report validator for live BUC/Cloud Gateway acceptance.
- Add `prod-e2e:preflight` to verify branch, version, BUC PKCE config, Cloud Gateway URL, redirect port, and desktop client_secret policy before production acceptance.
- Add `prod-e2e:create-report` to initialize a production acceptance report with the current branch, commit, tester work ID, and required check list.
- Add `.env.example` with non-secret BUC PKCE production E2E defaults and Cloud Gateway placeholders.
- Add local `.env` loading for Electron main and `prod-e2e:preflight` without overriding explicit shell variables.
- Add the 0.0.1 high-risk write scope decision: show gate matrices, keep execution buttons out of scope until cloud policy, confirmation, audit, idempotency, Evidence, and rollback contracts are ready.
- Tighten `prod-e2e:preflight` so production Cloud Gateway must use HTTPS.
- Tighten `prod-e2e:validate` so production reports must match the current `dev/0.0.1` HEAD commit.
- Redact the configured Cloud Gateway origin from successful `prod-e2e:preflight` logs.
- Reject obvious pre-release Cloud Gateway hosts in `prod-e2e:preflight`.
- Set the production Cloud Gateway default in `.env.example` to `https://cbu-xiaoer-service.alibaba-inc.com`.
- Add a non-authenticated Cloud Gateway reachability probe to `prod-e2e:preflight`.
- Fix the production Agent list/get endpoint mapping to use `api/xiaoerAiApi/agents/*` on `cbu-xiaoer-service`.
- Harden real conversation rendering for production empty/partial `thinkingProcess`, Working Memory, and Share payloads so malformed optional arrays render as empty states instead of crashing the task surface.
- Record the 2026-05-14 partial production smoke evidence and the remaining local proxy / OpenClaw governance backend blockers in the parity completion audit.
- Stop Local Capability Proxy polling after a production HTTP 404 so missing cloud endpoints are shown as a backend blocker instead of repeatedly hammering the gateway.
- Lazy-load collapsed Dispatch, Statistics, Observability, Governance, OpenClaw Studio, and Agent Memory Review panels so selecting a real conversation does not trigger non-primary cloud control-plane calls until the user expands or refreshes those panels.
- Add `prod-e2e:probe-contract` to check production Cloud Gateway contract readiness for local proxy polling, Evidence return, Runtime Projection, Chat Statistics export, OpenClaw Governance, and OpenClaw Studio endpoints before claiming full client-cloud parity.
- Surface the same cloud contract probe inside the Local Capability Proxy UI so backend route blockers are visible in the desktop task surface, not only in command-line diagnostics.
- Allow `prod-e2e:create-report --with-contract-probe` to embed the current cloud contract probe snapshot into the production acceptance report, and validate the optional snapshot shape.
- Tighten `prod-e2e:validate` so an embedded cloud contract probe with any missing, not implemented, server-error, unreachable, or unexpected endpoint class blocks production acceptance.
- Add `parity:completion-audit` to map the active goal to concrete artifact evidence and block completion while no current-head production E2E report validates successfully.
- Add the client runtime cloud contract handoff for backend routes required to unblock local proxy polling, Runtime Projection publish, Evidence return, and OpenClaw read readiness.
- Mark outbound client-tool Evidence as returned before posting it to the Cloud Gateway, and add a desktop unit test for the Evidence payload semantics.
- Convert local capability adapter exceptions into failed client-tool Evidence so execution failures can still be reported to the Cloud Gateway.
- Add a deny path for local client tool calls so rejected local execution creates denied Evidence and reports it to the Cloud Gateway.
- Add task-thread coverage for denied client-tool Evidence and make Evidence artifact event ids stable per evidence id.
- Extend the completion audit to require task-thread Evidence artifact coverage before the 0.0.1 parity goal can pass.
- Add a retry path for local client-tool Evidence return so a local-only result can be reported to Cloud Gateway without re-running the local tool.
- Add JSON and file snapshot output for the production cloud contract probe while preserving non-zero exits on blockers.
- Record the 2026-05-14 production cloud contract probe blocker snapshot for backend handoff diffing.
- Surface the latest cloud contract blocker snapshot in the completion audit while still blocking completion on missing production E2E acceptance.
- Carry the accepted Runtime Projection id into Local Capability Proxy polling so client-tool tasks are tied to the active cloud projection instead of only the local session.
- Extend the completion audit and cloud handoff document to require accepted Runtime Projection ids in Local Capability Proxy polling.
- Correct production contract probe runbook commands so `--json` and `--out` are passed to the probe script correctly.
- Add Electron main-side coverage for the Rust CU Proxy health stub Evidence path.
- Tighten completion audit validation for cloud contract blocker snapshots so required route ids, methods, paths, and blocker counts must match the probe contract.
- Share cloud contract probe blocker classes and expected route specs between the probe, completion audit, and prod E2E report validator.
- Add Electron main-side coverage for cloud contract probe classification, expected route specs, and local proxy route overrides.
- Block stale `prod-e2e:probe-contract -- --json/--out` runbook command forms in the parity audit.
- Add branch and version checks to the client-cloud completion audit.
- Link the cloud contract handoff and completion audit flow from the README entrypoint.
- Add a `dev/0.0.1` review summary with delivered client surfaces, verification commands, and remaining cloud blockers.
- Add a backend-facing cloud contract tasklist for the remaining Runtime Projection, client tool polling, Evidence return, and OpenClaw route blockers.
- Record the `cbu-xiaoer-node-service` backend implementation branch that starts closing the remaining cloud contract blockers.
- Anchor the client-cloud completion audit to the current client HEAD, backend implementation branch, and latest production contract blocker snapshot.
- Update backend handoff evidence to the `5c8272e` backend implementation code commit, which persists matched client-tool Evidence into the existing tool-call ledger, validates malformed client runtime payloads, and covers controller-level HTTP status propagation.
- Record backend `origin/master` head `9a4cdda`, which maps production contract probes to backend route and test evidence; production still reports six blockers until Aone deployment picks up the master change.
- Refresh the production cloud contract probe snapshot from the `dev/0.0.1` validation baseline, confirming production still has six cloud contract blockers before backend deployment.
- Add the client review summary text and backend merge/deploy handoff metadata to the `dev/0.0.1` review summary.

Release gate:

- `npx --yes pnpm@10.22.0 version:check`
- `npx --yes pnpm@10.22.0 --filter @peer-agent/chat-kernel test`
- `npx --yes pnpm@10.22.0 --filter @peer-agent/desktop test`
- `npx --yes pnpm@10.22.0 --filter @peer-agent/task-thread test`
- `npx --yes pnpm@10.22.0 typecheck`
- `npx --yes pnpm@10.22.0 parity:audit`
- `npx --yes pnpm@10.22.0 build`
- `cargo build --workspace`
