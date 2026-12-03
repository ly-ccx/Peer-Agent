<p align="center"><img src="docs/logo.png" alt="Peer" width="96"></p>

<h1 align="center">Peer Agent</h1>

<p align="center"><strong>每个项目都有自己的 AI 同事。</strong></p>
<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong> · <a href="https://ly-ccx.github.io/Peer-Agent/?lang=zh">官网</a> · <a href="https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh">用户指南</a> · <a href="https://github.com/ly-ccx/Peer-Agent/releases">下载</a></p>

连接模型后，可直接与内置全局 Bot **Peer** 对话，无需绑定目录。它可以汇总各项目动态，也可在你逐次批准后绑定目录或创建托管项目 Bot。你可以给 Peer 改名、换头像，并选择是否在 Bot 列表中显示或置顶。

给代码仓库或工作目录绑定一个 **项目 Bot**。它持续保留项目规则、目录结构、关键决定和历史。为每个 Bot 搭配一只 19° 探头猫，切换项目时一眼就能认出来。

告诉 Bot 你要达成什么，以及哪些地方需要你拍板。在主对话或任务书线程中，Bot 可按当前授权读写文件、执行命令、检索网页，并使用已连接的 Skill 和 MCP 工具。它可以直接处理，也可以委派给后台执行者。直接审批和工具步骤留在对话里。打开 **工作现场** 可以跟进任务书和委派任务。任务书核验并交付后，可从交付卡回到对应的工作。

> 本指南介绍 0.1 开发线上的项目 Bot。本分支的候选目标为 beta 通道 **`0.1.0-rc.50`**。稳定版 `0.0.18` 使用经典界面。可下载的构建和对应说明见 [已发布版本](https://github.com/ly-ccx/Peer-Agent/releases)。

<a id="-任务流流转继承追问"></a>

## 用任务书组织工作

一份 **Matter（任务书）** 对应一个交付目标，有自己的编号。在工作现场打开任务书，可以查看三段内容。

| 区域 | 可以看到什么 |
| --- | --- |
| 约定与产物 | 目标、完成标准，以及可用时显示的真实 Git 血统 `仓库 · 基线分支@提交 → 执行分支`。 |
| 执行与依据 | 执行过这份任务书的 Run、成果所依据的证据，以及等待的具体原因。 |
| 协作与决定 | 任务书独立的评论、追问和决策线程。 |

桌面和原生终端的工作现场把任务书和委派任务汇在同一个紧凑单行清单里。有待确认的事项时，顶部会出现 **需要你**。**进行中** 包括推进、排队和等待中的事项，**已关闭** 包括交付、成功、失败和取消的事项。打开条目可查看详情。在 Desktop 工作现场打开 **历史** 可检索当前 Bot 的归档。

子 Agent 遇到常规问题会先找主 Bot。在约定范围内能判断的事，主 Bot 会直接推进。涉及产品取舍、破坏性操作或需要你的偏好时，会出现 **Needs You 快捷决策**。在桌面点选，或在终端按卡上标出的数字。Peer 会保存决定并回传给执行中的工作。打开 Run 中默认折叠的 **协同记录** 可以复盘沟通经过。工具权限有独立的审批入口。

委派的 Git 写入默认在独立 worktree 中执行，保护主工作目录中的未提交改动。一个目录含有多个仓库时，可明确选择要改动的仓库。Peer 会记录基线，隔离准备失败时会显示原因并可重试。同一份任务书同时允许一个写入 Run，只读调研及绑定固定提交的复核可以与隔离写入并行。合回前可查看核验证据和 Git 血统。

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

| 按键 | 操作 |
| --- | --- |
| `F4` / `F6` | 显隐 / 聚焦同一个工作现场。 |
| `F5` / `Shift+F5` | 在对话或任务书线程中展开或收起当前选中或最新的工具步骤 / 展开更早的步骤。 |
| `Enter` | 打开选中的任务书或 Run。Run 面包屑标明返回路径。 |
| `1` / `2` | 浏览任务书、焦点离开输入框时，按卡上标出的数字选择。 |
| `Tab` | 在任务书详情内切入或切出独立评论框。 |
| `Ctrl+B` 或 `F2` | 切换 Bot。全局 Bot 带有 `[Global]` 标识。 |
| `Ctrl+P` | 设置全局 Bot 的显隐和置顶。在项目 Bot 创建后，可选择「打开」切换过去。 |
| `Ctrl+T` | 请求从当前宿主接管执行。 |

用 `/theme` 切换 Obsidian 和 Paper。布局适配窄、中、宽三档终端。使用 `peer --classic` 打开普通任务会话。脚本可以读取相同的任务书并发表评论。

```sh
peer bots matter list --json
peer bots matter show '#12'
peer bots matter comment '#12' --text "保持公共 API 不变。"
```

将 `#12` 换为列表中的任务书编号。命令默认使用当前目录绑定的 Bot，也可通过 `--workspace <id>` 指定。GitHub Releases 同时提供 Apple 芯片 macOS 和 Linux x64 的原生 CLI 压缩包。[CLI 指南](docs/docs.html#cli)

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
