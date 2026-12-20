<p align="center"><img src="docs/logo.png" alt="Peer" width="96"></p>

<h1 align="center">Peer Agent</h1>

<p align="center"><strong>纯 Rust 原生自治智能体操作系统——由自研 Peer Core 引擎驱动，与 Claude Code、Codex、ACP 全引擎平权；Bot 以极致原生速度自主规划、调度并交付。</strong></p>
<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong> · <a href="https://ly-ccx.github.io/Peer-Agent/?lang=zh">官网</a> · <a href="https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh">用户指南</a> · <a href="https://github.com/ly-ccx/Peer-Agent/releases">下载</a></p>

连接模型后，即可与默认置顶的全局 Bot **Peer** 对话。请它汇总各项目的进展，或在逐次批准后绑定目录、创建托管项目 Bot。你可以给 Peer 改名、换头像，或调整显隐和置顶。切换话题时可以新开对话，先前的对话仍可查阅。

给代码仓库或工作目录绑定自己的 **项目 Bot**，让它延续项目规则、关键决定和历史。Bot 可按当前授权使用文件、命令、网页以及已连接的 Skill 和 MCP 工具，直接处理或委派给后台执行者。

> 当前正式版：**`0.1.0`**（npm `latest`）· 纯 Rust 原生桌面尝鲜版见 beta 通道 **`0.2.0-rc.1`**（npm `@rc`）。各平台安装包、原生 CLI 压缩包与完整更新说明见 [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases) 与 [更新日志](https://ly-ccx.github.io/Peer-Agent/changelog.html)。

<a id="-任务流流转继承追问"></a>

## 跨项目协作

单个项目可交给项目 Bot，跨项目协作可邀请两至六个 Bot 参加**群聊**。在群聊顶栏查看成员、辨认发言者并管理成员。

同一台机器上的 Bot 可通过异步邮箱提问、交接、回复和汇报状态，按主题向符合条件的 Bot 广播，或排队获取重型构建等独占资源的租约。在桌面端和原生 TUI 可查看协作记录和租约，也可静音。[Bot 协作指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#bot-coordination)

在桌面对话旁打开**工作现场**，跟进带编号的任务书。活跃任务书、产出和历史都在这里。收起且仍有活跃任务书时，顶栏按钮显示中性数字。这里也提供产出、文档、一次性事件等待（Wait）与定时自动化的入口。Pages 汇集任务手册、Markdown 文档和沙箱 HTML 画布。本机后台服务调度例行任务，并追踪只读守望。可让 Bot 创建、查看、修改或触发一次性或周期任务。长期审批规则可在「设置 → 授权与权限」或机器人设置里管理。

### 从立单到有据交付

有独立可核验成果的委派任务默认建立编号**任务书（Matter）**。在一页核对完成标准、证据、待拍板项和关键进展。列表和任务书使用同一状态。再次交代同一目标会沿用仍在进行的任务书，从未运行的空草稿可以被清掉。从链接打开执行详情。全宽和分栏切换时保留草稿。桌面与原生 CLI/TUI 读取同一份记录。

在手册内发送消息可唤醒主 Bot。需要拍板时，选择编号选项或提交自由回答。静默备注只保存上下文。工具审批单独标明授权范围与修订。

输入框的**工作树与基线**列出正在运行的托管工作树，以及每个仓库的默认起点。更换基线只记录这个起点，不会在主工作目录里切换或新建分支。委派的 Git 写入默认在独立 worktree 中执行，保护主工作目录中的未提交改动。一个目录含有多个仓库时，可明确选择要改动的仓库。Peer 会记录基线，隔离准备失败时会显示原因并可重试。同一份任务书同时允许一个写入 Run，只读调研及绑定固定提交的复核可以与隔离写入并行。合回前可查看核验证据和 Git 基线和分支。

### 为项目 Bot 选择浏览器

桌面工作现场可实时预览内置浏览器里的网页。你可以随时接管操作，再把控制权交还给 Bot。Bot 可引用特定页面元素，并用截图作为证据。终端和后台工作可使用隔离的浏览器配置。

在「设置 → 授权与权限」或当前机器人设置中展开**浏览器会话与配置**。如需保留登录态，先创建命名配置，再为当前对话选择它。创建配置的 Bot 可在所属工作区内复用，同一时间仅供一个会话使用。删除配置会清除登录数据，并撤销关联授权。

如要连接运行中的 Chrome 144+，在目标实例打开 `chrome://inspect/#remote-debugging` 并启用远程调试。在 Peer 输入该实例的 `DevToolsActivePort` 路径，在 Chrome 审阅连接请求，然后选择标签页，设置 1 至 900 秒的有效期。将界面显示的选择 ID 交给当前对话中的 Bot，再在 Peer 的单次审批卡上核对站点、标签页、Bot 和时限。可在「授权与权限」或 CLI 撤销。到期或断开后，Chrome 和标签页保持打开。群成员、Routine 与子 Worker 无法继承该选择。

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

运行 `peer browser detach <selection-id>` 可主动断开。页面弹窗和文件传输均展示本次审批范围。上传文件时，请在项目 Bot 对话中选择文件并审阅传输范围。

## 看得见的项目记忆

打开机器人档案里的**记忆**，可管理全局和单机器人记忆、自动整理与偏好学习。直接说「记住」可以提出长期记忆，也可以在这里处理待审阅建议。保存后的设置会在下一次模型请求前生效，委派任务也受其约束。

数据目录经过离线迁移后，项目导引 `MEMORY.md` 和主题笔记 `topics/*.md` 位于 `~/.peer-agent/projects/<workspaceId>/memory/`。可以用文本编辑器读写，也可以按正文、标题或路径查找主题。已有数据目录启动时会沿用当前配置的存储格式。[记忆指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#memory)

<a id="-快速开始"></a>

## 开始使用

### 桌面端

1. 在 [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases) 选择对应平台的安装包。升级前备份完整的 Peer 数据目录。
2. 打开 **Peer** 并连接模型，即可开始对话。
3. 需要专属项目 Bot 时，可绑定目录或创建托管项目。可以从具体要求开始，例如「找出启动慢的原因。能保留公共 API 就直接修复，并给我看回归检查。」
4. 要在同一项目发起新任务书，直接在当前 Bot 的主对话里交代新目标，再到 **工作现场** 跟进。

桌面端用 `⌘N` 新开对话，`⌘⇧N` 新建 Bot，`⌘K` 搜索，`⌘⇧P` 切换右侧工作现场。Windows 和 Linux 使用 Ctrl 作为主修饰键。在「设置 → 快捷键」可修改六项窗口快捷键和发送键。

纯 Rust 原生桌面端提供 **macOS 14.0+（Apple 芯片）**、**Windows 10/11（x64）** 与 **Linux x64（GTK 4.14+）** 安装包。Linux 可选 `Peer-Agent-<ver>-x64.AppImage` 或 `.deb`。原生版本在正式通道校验签名 `latest.json`（尝鲜通道使用 `beta.json`），同时保留 `latest-linux.yml` / `beta-linux.yml` 保障 `0.1.0` 老用户无缝升级。

在「设置 → 通用」切换主题。机器人设置里的小猫工坊支持搭配毛色、头饰和颈饰，也可随机搭配。主题色会同步到头像背景和聊天气泡。对话旁可打开 Markdown、带行号的源码或 Diff。符合条件的工作区外文件需确认后才能单次只读预览。回复里已经写完的 HTML 和 SVG，以及 `::peer-canvas` 文件引用，会就地打开离线预览，也可以切回源码或在工作现场全宽打开。公式和已闭合的图表在本机渲染。还没写完的内容，以及超过 512 KB 的内容，只显示源码。

### 原生终端与 CLI

在 Apple 芯片 Mac 或 Linux x64 上安装原生 CLI：

```sh
npm install -g @peer-agent/cli
peer --version
peer
```

也可无需全局安装，直接通过 `npx @peer-agent/cli` 启动。

运行 `peer` 可打开当前目录绑定的 Bot。从未绑定的目录运行时，会进入全局 Peer。如果已隐藏全局 Bot，则打开 Bot 列表。从任意目录运行 `peer --global` 可直接打开 Peer。按 `F3` 连接模型。原生终端与桌面端共享本机项目状态。

| 按键 | 操作 |
| --- | --- |
| `Ctrl+B / F2` | 打开聊天、Pages、例行任务、规则库、Bot 团队和群聊导航。 |
| `Ctrl+P / F3` | 打开命令面板／模型连接。 |
| `F4 / F6` | 显隐工作区／聚焦工作区。打开手册可进入全宽视图。 |
| `F5 / Shift+F5` | 查看主 Bot 当前过程或更早的步骤。Run 焦点内 F5 打开协同记录。 |
| `Enter / Esc` | 从输入框发给主 Bot，或打开选中的 Run。Esc 返回。 |
| `1–5 / Ctrl+R` | 选择当前决策卡的编号选项／进入自由回答。 |
| `Ctrl+N` | 写入任务书静默备注。 |
| `1 / 2 / 3` | 在工具审批卡上分别允许本次、按显示范围持久允许（如可用）或拒绝。全局代建卡的 2 表示取消。 |

原生 CLI 连接同一个本机后台服务。`peer bots matter` 与 `peer matter` 共用参数和回执。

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

将 `#12` 换为列表中的任务书编号。Matter 命令默认使用当前目录绑定的 Bot，可通过 `--workspace <id|path>` 选择另一个已注册的工作区。群聊、Pages、Routines 和 Vault 列表由本机后台服务提供。GitHub Releases 同时提供 Apple 芯片 macOS 和 Linux x64 的原生 CLI 压缩包。[CLI 指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#cli)

<a id="-架构一览"></a>

## 本地执行、授权与证据

桌面端与原生 CLI/TUI 共享本机 Rust Core，可在 macOS、Linux 和 Windows MSVC 构建。模型负责思考，本机运行工具，界面呈现决定和成果。本地契约执行授权，Evidence 记录实际运行的操作及返回结果。

文件、项目记忆、凭据与权限记录由本机管理。选择云端模型时，服务端会收到 Peer 准许纳入请求的上下文。Shell 输入诊断会标明被拒绝的输入，供执行者修正。恢复流程保留中断记录，对结果不确定的操作可查看工具回执。

连接模型服务商即可开箱使用 **Peer Core**，零外部 CLI 依赖。在 **设置 → AI → 执行引擎** 可统一管理 Codex CLI、Claude Code、OpenCode、Gemini CLI 及社区 ACP 代理，各引擎享有同等一等公民体验。全局 **Peer** 与项目 Bot 均支持在同一对话内通过三合一选择器原地无缝切换引擎、模型与思考力度，后台静默续接上下文，无需拆分新线程。[执行引擎指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#execution-engines)

项目 Bot 可将工作委派给使用其他引擎的异构子 Worker。**工作现场**在任务书中汇集阻塞、外部链接、执行接棒和结案决定。托管工作区执行 OS 级沙箱与确定性生命周期检查。电脑操控默认关闭，待执行助手完成实机验收。[工作现场指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#working) · [桌面安全指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#desktop-security)

原生 **iOS 与 Android** 手机端通过桌面端的 **远程访问** 连接宿主，支持局域网端到端加密直连与可选零明文加密中继（`peer-relay`）。在桌面开启接入后用手机扫码，再核对两端六位安全码即可完成绑定。Android 随版本提供直装 APK；iOS TestFlight 筹备中，当前支持本机 Xcode 编译。真机硬件与正式推送仍待验收或交付。[远程访问指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#remote-access)

点桌面侧栏底部「设置」旁的折线图标，打开「额度与用量」。每个渠道一张卡，综合可用度按最紧的窗口计算，同一套卡也出现在「设置 → 使用统计」。这里还可查看配额窗口、重置时间、每日活动与渠道预算。在「设置 → 使用统计」可进一步查看趋势、热力图和归因明细。内置离线价格目录分别汇总 USD 和 CNY。授权读取本机 Codex 或 Claude Code 日志后，可查看单独标注的订阅用量折算参考。[用量与预算指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#usage-quotas)

## 开发与扩展

使用 Rust 1.97 或更高版本（CI 锁定 Rust 1.100.1）、Node.js 22+ 与 pnpm 10.22.0。Linux 原生桌面构建需要 `libgtk-4-dev`、`libpango1.0-dev`、`libwebkitgtk-6.0-dev`、`libdbus-1-dev` 和 `pkg-config`。

```sh
git clone https://github.com/ly-ccx/Peer-Agent.git
cd Peer-Agent
pnpm install --frozen-lockfile
pnpm dev
```

运行 `cargo build --locked -p peer-cli -p peer-credential-helper` 构建原生 CLI 与凭据助手。macOS 和 Linux 的源码构建产物为 `target/debug/peer-native`，发布压缩包安装为 `peer`。[npm 安装器指南](packages/npm-cli/README.md)

使用 `pnpm dist:mac`（macOS arm64 `.app` / `.dmg` / `.zip`）、`pnpm dist:win`（Windows x64 `.exe` / `.zip`）或 `pnpm dist:linux`（Linux x64 `.AppImage` / `.deb` / `.tar.gz`，需要 `fakeroot`、`dpkg` 与 `appimagetool`）构建纯 Rust 原生桌面安装包。

阅读 [MCP](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#mcp)、[Skills](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#skill) 与 [Plugins](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#plugin) 指南。

贡献前请阅读 [AGENTS.md](AGENTS.md)。架构决策维护于 [Peer-Knowledge](https://github.com/ly-ccx/Peer-Knowledge)。Peer 采用 [MIT 许可证](LICENSE)。
