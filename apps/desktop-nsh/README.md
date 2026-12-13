# Peer NSH · 隔离桌面实验

仅供实验分支。Rust 宿主使用 NSH 0.9.0 原生视图和既有 Peer Core RPC。主工作区、生产代码和协议不参与修改。Node 仅用于临时数据、回环 SSE 和测量。macOS 内测包正常启动会连接本机数据。自动验收必须通过隔离启动器。

## 构建与三端冒烟

在本目录使用 Rust 1.97+。Linux 需要 GTK 4.14+、Pango、WebKitGTK 6.0、Xvfb 和 D-Bus。Windows 使用 x64 MSVC。macOS 需要 Command Line Tools 和图形会话。

```sh
python3 lab/prepare.py
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked
```

`--smoke` 自启同一程序的 `--mock-core` 子进程。仅用于 CI，校验模拟 RPC、清单和渲染树。macOS 禁止激活且检查窗口隐藏。Linux 在 Xvfb 内测量实际布局后退出。Windows 和 Linux 的 --lab 仅在 CI 专用桌面通过标准输入驱动，采集真实窗口、输入控件和网页导航日志。实验应用不带生产安装器。

## macOS 真包离屏复验

需 Node 25、Python 3、Git、sandbox-exec、codesign 和 Round 28 包的临时副本。设置 CORE 指向临时 peer-native、ELECTRON_APP 指向临时签名应用、O 指向空输出目录。先将这三个变量导出为绝对路径。保留宿主原始 HOME 用于沙箱拒绝列表。若外围也运行在临时 HOME，先导出 NSH_DENY_HOME 指向原始 HOME。驱动会为每个样本另建临时 HOME、数据目录、工作区和回环端口。

```sh
set -eu
T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
export CARGO_TARGET_DIR="$T/build" PEER_NATIVE="$CORE"
mkdir -p "$O"
PYTHON=python3.14 ./package.sh "$T/beta"
export UI="$T/beta/Peer Companion.app/Contents/MacOS/peer-nsh"
export F="$T/fixture/debug/nsh-lab-seed"
CARGO_TARGET_DIR="$T/fixture" cargo build --manifest-path lab/fixture/Cargo.toml
node lab/demo.mjs "$UI" "$CORE" "$T/legacy"
for mode in conflict canvas dirty; do
  node lab/stage.mjs "$mode"
done
LAB_PATCH="$O/review.diff" node lab/bench.mjs "$UI" "$ELECTRON_APP" "$O/bench.json" 3
```

- demo 使用 stdio。stage 和正式对照使用当前进程启动并核验 PID 的 daemon，初始化令牌只在内存中传递。UI 与后台队列有界，后台每 100 ms 检查请求截止时间，每 30 秒独立心跳。断线后最多两次重新握手，不重放变更请求。单窗口、单活动会话。实验输入命令只投递到本程序的隐藏窗口。
- lab/fixture 是独立样本准备工具，使用仓库的项目库创建隔离工作树，提交真实变更，将测试任务置为完成，执行确定性复验，再预置接受状态。另经 MatterService 生成规格及报告。合回、冲突、卡片处理、拍板和报告回读都由签名包 Core 执行。多文件补丁来自同一工作树的 git diff，由驱动传入。此样本不证明 Matter 的 diff.json 或真实模型生成完整链路。
- 早期 stage.mjs 的 race 模拟同一版本的另一次提交。模拟 Core 的离线用量样本仅用于 --lab 交互验收。历史试验使用 10,000 条合成消息，先显示后 5,000 条，再插入前半段。锚点保存消息序号与行内偏移。
- Canvas 单独用 --no-web 将 Root capabilities 设为空对象，只运行预编译模板。默认仅授予内联 WebView，hosts 为空，每次生成独立随机 CSP nonce，使用非持久化存储。禁止借此承载不可信 HTML 或任意脚本。公开 ps 子进程统计不包含 launchd 管理的 WebKit XPC 服务，不能据此断言其内存已释放。系统 WebKit 和 GTK 不随包分发。
- bench 对同一快照交替运行。Electron 保留外层 macOS 沙箱，仅在临时回环 inspector 实验中关闭 Chromium 内层沙箱。禁止在个人环境复用这些参数。Electron 冷启和用量窗口使用真实产品，压力数据使用 renderer-control.js 的 DOM、文本补丁和隔离 iframe。它们与原生控件的工作量不同。空白组静置 5 秒，随后以进程 CPU 累计时间差测 10 秒。RSS 包含共享页。
- 子项目 Cargo.lock 固定三端解析。syntax/ 仅提供 nsh-base 使用的单个加载接口，内含自写 Rust 子集和纯文本。默认语法包和主题资产不进入候选。THIRD_PARTY_NOTICES.md 随实验包复制。签名 Core 的准确 SBOM、操作系统库及最终安装包仍须单独复核。


## Stage 0 复验

先执行上方构建步骤。Python 3.11+ 生成三端 SBOM，截图审计需要 Pillow。
`lab/prepare.py` 校验并展开 NSH 归档，补丁和语法边界见
[上游提案](docs/UPSTREAM_NSH_SYNTAX_RFC.md)。审核归属变化后更新
`lab/attributions.json`，再给 SBOM 命令加 `--write` 更新清单。CI 只校验。

```sh
python3 lab/sbom_audit.py "$O"
node lab/stage0.mjs shots "$O"
python3 lab/contrast.py "$O"
node lab/stage0.mjs web "$O"
python3 lab/private_api.py "$O"
node lab/stage0.mjs chaos "$O" "$CORE"
node lab/stage0.mjs latency "$O" "$CORE"
```

最后两项使用真 Core 临时副本。其他交互使用自启模拟子进程。冷启统计按单调时钟记录到达驱动的事件，
最后一帧指隐藏视图完成离屏绘制。混载先绘制五文件补丁和用量浮层。锚点等待包含真实滚动高度和偏移，
避免旧布局的逻辑序号提前结束测量。退出时只检查本轮记录的自启进程。

## S1.1 隐藏伴侣验收

仅在此实验分支使用。上述 UI、CORE、F、O 环境变量分别指向 Release 宿主、经签名校验的 Round 28 临时副本、样本工具和输出目录。先执行 Stage 0 的 shots，再在同一输出目录运行下列命令。stage1 驱动自建临时 HOME、Git 工作树和回环模型。它只会对当前进程树中经 daemon 描述符核对的 Core 做中断测试。

```sh
node lab/stage1.mjs
python3 lab/contrast.py "$O" --stage1
```

- 正常对话只读真实历史。10K 压测与离线展示面需要 `--lab`，要同时启用真实隔离 Core 还需 `--real-core`。S1 驱动仅在测试已落库但回执丢失时额外启用 `--lose-receipt`。
- 使用 Core 的 workspaceId 作为 Bot 键。草稿、滚动位置、主题、窗口尺寸、引擎偏好及未决操作只写入 `$PEER_DATA_HOME/nsh-companion-state.v1.json`。手动提交前写入操作标识，Core 以 inputId 标识输入。恢复只核对 Core 投影，绝不重发。未确认的卡片操作需核对最新卡片。
- 选择器读取真实实例探测结果，按请求传入 runtimeOverride。已锁定的会话仍由 Core 拒绝不兼容的切换。图片、UTF-8 文本均需本地可读，总计不超过 32 MiB，单份文本不超过 512 KiB。隐藏验收通过本地样本命令挂载文件，不弹出系统面板。
- 使用同仓 Desktop 的官方执行引擎 SVG，来源见 `../desktop/renderer/src/assets/runtime-icons/SOURCES.md`。未安装的引擎不会伪造模型选项。外部引擎授权、长期规则及系统级输入法候选窗仍需独立验证。

## S1.2 隐藏伴侣验收

复用 S1.1 的 UI、CORE、F、O。先运行 Stage 0 的 shots。使用未加 --lab 的 Release 宿主，所有测试进程均由隔离驱动启动。需要系统 Python 3 执行仓内离线 ACP 桩。重新编译样本工具后执行下列命令。

```sh
node lab/stage2.mjs
python3 lab/contrast.py "$O" --stage2
```

- 「额度」显示上海时区近 30 天的原币种账本、最近 21 天的活动及本机请求缓存命中率。点击柱子查看当日明细。只有点击「读取本机日志」才为本次进程开启 Codex 和 Claude Code 本机日志。订阅制参考与 API 费用分开。测试使用 schema v2 记录、本机临时 Codex 日志和离线 agy usage --json 桩。
- 「设置」从 Core 列出本机实例。更多菜单可以保存发现的实例、启停外部实例、调整空闲释放时间和设置已准入的默认实例。写入使用 expectedRevision 并重新查询，已有对话绑定仍由 Core 判定。
- 「工作现场」按 Bot 查询任务及事件。Round 28 的 diff.json 含文件统计，同一运行的报告若含完整 diff 或 patch 围栏，可在「改动」查看统一补丁。验收工具从隔离工作树真实提交生成报告补丁，宿主仅使用 Core 返回的产物。
- 拍板草稿随输入按 Bot、事项、门和版本写入既有伴侣状态文件。Round 28 只接受每题 optionId 或 text。允许自由回复的题可以多选，按选项原文、独立回复、附在最后一道可回复题的全局说明组成 text。超出 2048 字节时保稿并提示精简。第二个本机客户端会验证不支持的字段、并发冲突及正常提交后的 lastGate。

## S1.3 macOS 内测包

在 arm64 macOS 上从临时目录中的签名副本打包。PEER_NATIVE 指向临时 peer-native，同目录应有 peer-credential-helper。O 是独立证据目录。使用 Python 3.11+、Developer ID Application 签名和时间戳，不做公证。目标路径须不存在。脚本在同一卷内暂存，核验清单和只读 DMG 后独占改名，拒绝覆盖现有交付。

正常双击使用 macOS 前台窗口。数据根依次取 PEER_DATA_HOME、PEER_AGENT_HOME 和 HOME 下的 .peer-agent。启动先检查本地描述符与内核返回的对端身份，握手成功后才请求目录。共享连接不配置宿主、不关闭 daemon。自启进程以 shutdownIfLast 请求 Core 判断是否还有其他客户端，最多等待三秒，绝不强杀 daemon。其他客户端随后按自身生命周期退出。状态文件沿用 S1.1 的专用文件名。

复用上方 UI、CORE、ELECTRON_APP、F、O，并将 ELECTRON_DMG 设为临时 Round 28 镜像。先完成 Stage 0 截图。驱动保留隐藏窗口、最小 PATH、临时 HOME 和回环模型限制。双端测量通过临时 Electron 副本的回环 inspector 调用已有 preload 接口。只在隔离环境使用该驱动。

```sh
node lab/s3-coexist.mjs
node lab/s3-input.mjs
python3 lab/contrast.py "$O" --stage3
node lab/s3-residency.mjs
node lab/s3-bench.mjs
```

输入矩阵在真实 NSTextView 上投递 NSTextInputClient 方法和本窗口事件。无障碍检查使用 AppKit 角色、标签和第一响应者。两项均不接管系统输入法或 VoiceOver。驻留观测单列新出现的系统 WebKit 进程，不将其全部计入应用。三轮性能对照在相同数据快照上分别启动空会话和历史会话。RSS 汇总包含共享页，CPU 使用静置后十秒的累计进程时间差。
