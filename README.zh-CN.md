<p align="center"><img src="docs/logo.png" alt="Peer" width="96"></p>

<h1 align="center">Peer Agent</h1>

<p align="center"><strong>每个项目都有自己的 AI 同事。</strong></p>
<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong> · <a href="https://ly-ccx.github.io/Peer-Agent/?lang=zh">官网</a> · <a href="https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh">用户指南</a> · <a href="https://github.com/ly-ccx/Peer-Agent/releases">下载</a></p>

连接模型后，可直接与内置全局 Bot **Peer** 对话，无需绑定目录。它可以汇总各项目动态，也可在你逐次批准后绑定目录或创建托管项目 Bot。你可以给 Peer 改名、换头像，并选择是否在 Bot 列表中显示或置顶。

给代码仓库或工作目录绑定一个 **项目 Bot**。它持续保留项目规则、目录结构、关键决定和历史。为每个 Bot 搭配一只 19° 探头猫，切换项目时一眼就能认出来。

告诉 Bot 你要达成什么，以及哪些地方需要你拍板。在主对话或任务书线程中，Bot 可按当前授权读写文件、执行命令、检索网页，并使用已连接的 Skill 和 MCP 工具。它可以直接处理，也可以委派给后台执行者。直接审批和工具步骤留在对话里。打开 **工作现场** 可以跟进任务书和委派任务。任务书核验并交付后，可从交付卡回到对应的工作。

> 本指南介绍 0.1 开发线上的项目 Bot。本分支的候选目标为 beta 通道 **`0.1.0-rc.50`**。稳定版 `0.0.18` 使用经典界面。可下载的构建和对应说明见 [已发布版本](https://github.com/ly-ccx/Peer-Agent/releases)。

<a id="-任务流流转继承追问"></a>

## 持久化同事工作台

内置全局 Peer Bot 默认常驻置顶，可跨项目查看进展。AskBeforeLocal 策略在执行本地操作前请求授权。单个项目可以交给项目 Bot，也可让 2 至 6 位 Bot 在群聊中协作。成员条标出协调者，消息展示实际发言者。猫头像标记在线态，图形客户端支持悬停探视。

从统一导航进入 **Chats（聊天）**、**Pages（页面）**、**Routines（例行任务）** 或 **Vault（规则库）**。Pages 汇集任务手册、Markdown 文档和沙箱 HTML Canvas。Daemon 负责例行调度，并展示只读 Watch。Vault 保存全局规则、模板和按范围生效的审批规则。

### 从立单到有据交付

新的交付目标默认立单。Matter 2.0 统一任务手册按编号保存约定、逐条完成标准与豁免、Run、核验证据和类型化交付物。从因果活动轨道跟进约定、执行、验收与交付。进入 Run 可按会话与跟进轮次核对产生证据的具体执行。

在手册内发送消息可唤醒主 Bot。需要拍板时，选择编号选项或提交自由回答。静默备注只保存上下文。工具审批单独标明授权范围与修订。

委派的 Git 写入默认在独立 worktree 中执行，保护主工作目录中的未提交改动。一个目录含有多个仓库时，可明确选择要改动的仓库。Peer 会记录基线，隔离准备失败时会显示原因并可重试。同一份任务书同时允许一个写入 Run，只读调研及绑定固定提交的复核可以与隔离写入并行。合回前可查看核验证据和 Git 血统。

### 为项目 Bot 选择浏览器

Browser Use 2.0 共用 Rust 引擎。在内嵌工作台（`embedded_workbench`）中可查看页面、人工接管，或进入 Design Mode 指定元素。终端和后台任务默认使用全新的 `managed_isolated` 临时配置。若所选目标失效，Peer 保留目标标识，由用户决定如何继续。

在浏览器工作台或 Vault 展开 **浏览器会话与配置**。如需保留登录态，先创建命名配置，再为当前对话显式选择。创建时的工作区和 Bot 永久持有该配置，同一时间只允许一个会话使用。会话关闭后，仅原 Bot 可重新选择。删除配置会清除登录数据并撤销关联的作用域授权。

如要连接运行中的 Chrome 144+，在目标实例打开 `chrome://inspect/#remote-debugging` 并启用远程调试。在 Peer 输入该实例的 `DevToolsActivePort` 路径，在 Chrome 审阅连接请求，然后选择标签页，设置 1 至 900 秒的有效期。将界面显示的选择 ID 交给当前对话中的 Bot，再在 Peer 的单次审批卡上核对站点、标签页、Bot 和时限。可在工作台、Vault 或 CLI 撤销。到期或断开后，Chrome 和标签页保持打开。群成员、Routine 与子 Worker 无法继承该选择。

在已绑定的项目目录中运行：

```sh
peer browser status --json
peer browser profiles --json
peer browser create-profile --name Research --json
peer browser select-profile <profile-id> --json
peer browser discover --endpoint-file <DevToolsActivePort-绝对路径> --json
peer browser attach <instance-id> --target-id <tab-id> --ttl-seconds 300 --json
peer browser sessions --json
peer browser revoke <selection-id> --json
```

在 Bot TUI 中，输入 `/browser` 查看守护进程持有的目标。用 `/browser run <选择 ID> <请求>` 将本回合交给持有该标签连接的守护进程。连接中断或选择失效时需要重新选择。如从本终端交出了工作区执行权，可在该回合结束后用 `/takeover` 切回本终端继续普通对话。终端少于 30 列或 10 行时仍可拒绝或取消，放大终端后才能批准。

运行 `peer browser detach <selection-id>` 可主动断开。页面弹窗和文件传输均展示本次审批范围。未绑定 Bot 的 Classic 会话上传文件会返回 `CLASSIC_UPLOAD_UNAVAILABLE`，请在项目 Bot 对话中选择文件并审阅传输范围。

## 看得见的项目记忆

打开机器人档案的 **记忆** 页，可管理全局记忆、项目记忆、自动整理与跨项目偏好学习。现有记忆检索使用可重建的本地 SQLite FTS5 索引，按需召回相关细节，并保持提示前缀稳定，便于支持缓存的服务商复用。委派工作可以带上只读快照。记忆策略的变更在模型请求发出前生效。

Markdown-First 格式在离线迁移后将可读的 `MEMORY.md` 与 `topics/<slug>.md` 放在 `~/.peer-agent/projects/<workspaceId>/memory/`。它会校验文件元数据与锚点，并筛查写入中可识别的明文凭据。当前预览版正常启动时仍沿用现有记忆存储。[记忆指南](docs/docs.html#memory)

<a id="-快速开始"></a>

## 开始使用

### 桌面端

1. 在 [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases) 选择对应平台的安装包。升级前备份完整的 Peer 数据目录。
2. 打开 **Peer** 并连接模型，即可开始对话。
3. 需要专属项目 Bot 时，可绑定目录或创建托管项目。可以从具体要求开始，例如「找出启动慢的原因。能保留公共 API 就直接修复，并给我看回归检查。」
4. 要在同一项目发起新任务书，直接在当前 Bot 的主对话里交代新目标，再到 **工作现场** 跟进。

在项目 Bot 视图，macOS 按 `Cmd+N`，Windows 和 Linux 按 `Ctrl+N`，可打开新建项目 Bot 面板。

Linux x64 可使用发布页的 `Peer-Agent-<ver>-x64.AppImage` 或 `.deb`。AppImage 按安装渠道检查更新，预览版使用 `beta-linux.yml`，提供 Linux 更新的稳定版使用 `latest-linux.yml`。

Peer Frost v2 提供黑曜石深色与纸感浅色。在 Bot 的外观设置里，可搭配探头猫的毛色、头饰和颈饰，也可随机搭配。主题色会同步到头像背景和聊天气泡。工作现场以圆角浮卡打开，宽屏时对话为卡片让位，窄屏时卡片留在 Bot 主区，侧栏与顶栏仍可操作。对话旁可打开 Markdown、带行号的源码或 Diff。符合预览条件的工作区外文件，需要确认后才能只读打开该文件。

### 原生终端与 CLI

```sh
npm install -g @peer-agent/cli@rc
peer --version
peer
```

运行 `peer` 可打开当前目录绑定的 Bot。从未绑定的目录运行时，会进入全局 Peer。如果已隐藏全局 Bot，则打开 Bot 列表。即使已隐藏，也可从任意目录运行 `peer --global` 打开 Peer。按 `F3` 连接模型。**Peer Frost v2 Terminal Edition** 与桌面端共享本机项目状态。

Tier 1 聚焦聊天，Tier 2 在宽终端并排打开工作现场，Tier 3 将阅读区交给选中的任务手册或 Run。

| 按键 | 操作 |
| --- | --- |
| `Ctrl+B / F2` | 打开四锚点、Bot 团队和群聊导航。 |
| `Ctrl+P / F3` | 打开命令面板／模型连接。 |
| `F4 / F6` | 显隐工作区／聚焦工作区。打开手册可进入全宽视图。 |
| `F5 / Shift+F5` | 查看主 Bot 当前过程或更早的步骤。Run 焦点内 F5 打开协同记录。 |
| `Enter / Esc` | 从输入框发给主 Bot，或打开选中的 Run。Esc 返回。 |
| `1–5 / Ctrl+R` | 选择当前决策卡的编号选项／进入自由回答。 |
| `Ctrl+N` | 写入任务书静默备注。 |
| `1 / 2 / 3` | 在工具审批卡上分别允许本次、按显示范围持久允许（如可用）或拒绝。全局代建卡的 2 表示取消。 |

原生 CLI 连接同一本地 Daemon。`peer bots matter` 与 `peer matter` 共用参数和回执。

```sh
peer matter list --json
peer matter show '#12' --limit 20 --json
peer matter send '#12' --text "Please review the latest evidence."
peer matter comment '#12' --text "Keep the public API unchanged."
peer group list --json
peer page list --kind canvas --json
peer routine list --json
peer vault summary --json
peer skills save-from-prompt --help
```

将 `#12` 换为列表中的任务书编号。Matter 命令默认使用当前目录绑定的 Bot，可通过 `--workspace <id|path>` 选择另一个已注册的工作区。群聊、Pages、Routines 和 Vault 列表由本机 Daemon 提供。GitHub Releases 同时提供 Apple 芯片 macOS 和 Linux x64 的原生 CLI 压缩包。[CLI 指南](docs/docs.html#cli)

<a id="-架构一览"></a>

## 本地执行、授权与证据

八个 crate 组成的 Rust Core 自身源码没有 unsafe 代码块，支撑桌面、原生 TUI 与 CLI，可在 macOS、Linux 和 Windows MSVC 构建。模型负责思考，本机运行工具，界面呈现决定和成果。本地契约执行授权，Evidence 记录实际运行的操作及返回结果。

文件、项目记忆、凭据与权限记录由本机管理。选择云端模型时，服务端会收到 Peer 准许纳入请求的上下文。Shell 输入诊断会标明被拒绝的输入，供执行者修正。恢复流程保留中断记录，对结果不确定的操作可查看工具回执。

Gemini API Key 渠道支持设置本地月度支出预算，可通过独立账单窗口同步 AI Studio 支出，或手动输入金额校准估算。[模型设置与预算](docs/docs.html#model)

## 开发与扩展

使用 Node.js 25、pnpm 10.22.0 和 Rust 1.88 或更高版本。Linux 构建需要 `libdbus-1-dev` 和 `pkg-config`。

```sh
git clone --branch PeerAgent/dev/0.1.0 https://github.com/ly-ccx/Peer-Agent.git
cd Peer-Agent
pnpm install --frozen-lockfile
pnpm dev
```

运行 `cargo build --locked -p peer-cli -p peer-credential-helper` 构建原生 CLI 与凭据助手。macOS 和 Linux 的源码构建产物为 `target/debug/peer-native`，发布压缩包安装为 `peer`。[npm 安装器指南](packages/npm-cli/README.md)

在 Linux x64 上，用 `pnpm pack:linux` 构建解包形式的桌面应用，或用 `pnpm dist:linux` 构建 AppImage 和 `.deb`。打包需要 `fakeroot` 和 `dpkg`。

阅读 [MCP](docs/docs.html#mcp)、[Skills](docs/docs.html#skill) 与 [Plugins](docs/docs.html#plugin) 指南。在自定义 Node 宿主中集成可参考 [Runtime SDK](packages/runtime-sdk/README.md)。

贡献前请阅读 [AGENTS.md](AGENTS.md)。架构决策维护于 [Peer-Knowledge](https://github.com/ly-ccx/Peer-Knowledge)。Peer 采用 [MIT 许可证](LICENSE)。
