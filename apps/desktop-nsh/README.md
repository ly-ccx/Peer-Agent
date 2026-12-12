# Peer NSH · macOS 实验

独立 Cargo workspace，目标为 Apple Silicon、macOS 14+。使用 NSH 0.9.0 的 Rust 组件和 AppKit AppView。只启用 SVG 和代码高亮。没有 Node UI、QuickJS 或浏览器进程。Node 仅用于实验驱动、样本准备和回环 SSE 服务。

## 准备和构建

需要 Xcode Command Line Tools、Rust 1.97+、Node 25、macOS 自带的 sandbox-exec、codesign 和带图形会话的本机。实测 CLT SDK 27.2、Rust 1.98.1、Node 25.9.0。首次构建需访问 crates.io。设置 ELECTRON_APP 为本地 Round 27 签名包的绝对路径，在本目录执行下列命令。

```sh
export PEER_NATIVE="$ELECTRON_APP/Contents/Resources/bin/peer-native"
export CARGO_TARGET_DIR="$PWD/target"
./package.sh
B="$CARGO_TARGET_DIR/Peer NSH.app/Contents"
UI="$B/MacOS/peer-nsh"
CORE="$B/Resources/bin/peer-native"
cmp "$CORE" "$PEER_NATIVE"
```

只编译可运行 `cargo build --release`。本地生成的子项目锁文件和 target 均忽略，主仓锁文件不参与。打包脚本复制原有 Core，给 UI 包做 ad hoc 签名并执行严格校验。仅供本机实验，未经 Developer ID 签名或公证，不能交付给最终用户。直接双击不会配置临时环境，请使用驱动启动。

## 默认离屏运行

```sh
node lab/demo.mjs "$UI" "$CORE" "$CARGO_TARGET_DIR/shots"
node lab/bench.mjs "$UI" "$ELECTRON_APP" "$CARGO_TARGET_DIR/runs.json" 3
```

两条命令都不显示窗口。demo 在主线程创建禁止激活的隐藏 NSWindow，直接缓存 AppView 内容。输出两套主题、审批和工作现场、流式中间帧、万行末端和回滚画面。内容图不含系统标题栏按钮和 WindowServer 合成的桌面玻璃。窗口状态、RPC、文本组合和滚动偏移打印到标准输出。原生窗口模式只能由操作者显式执行 `node lab/demo.mjs "$UI" "$CORE" --interactive`，以 accessory 和 orderBack 启动，关闭窗口结束实验。

驱动每次创建临时 HOME 和数据目录，不继承调用者的 provider、凭据和环境路径。子进程置于 macOS sandbox-exec 策略下，拒绝访问个人 Peer 目录和钥匙串，模型指向临时 127.0.0.1 端口。seed 通过真实 Core 创建全局 Peer、两个项目、两条事项和询问式本机策略。退出时关闭 Core 和 SSE，删除样本目录。请勿改为个人数据目录或连接生产模型。

bench 每对实验复用同一快照，按轮次交错先后顺序。只适用含 hidden 测试开关的 Round 27 包。Electron 在独立 user-data-dir 中使用临时本机 Node inspector 查询主窗，等待 Peer Desktop 挂载并通过 preload 读取清单，再等一帧。真包自动化服务需要 daemon。由于 Chromium 子沙箱与外层 macOS 策略无法嵌套，**仅在此隔离实验中**禁用 Chromium 内层 sandbox，并将外部代理指向不可用的回环端口。禁止用于日常浏览。NSH 等待真实会话和清单返回，确认原生组件标签已挂载并触发布局、显示。静置 5 秒取进程树 RSS，Electron 额外区分主进程和 Renderer。退出计时包含 IPC、程序善后和采样进程消失检查。

## 可验证边界

- 协议接口在 src/core.rs。业务投影和请求参数集中在 src/session.rs。src/ui.rs 用信号呈现，src/main.rs 管窗口生命周期。src/probe.rs 只向当前隐藏窗口的 NSTextView 发送合成事件。
- 输入普通文本会得到固定内容的分段 Markdown 回复。输入“检查文件”触发回环模型请求写入临时 check.md，由 Core 发起真实一次性审批。自动化点击等价路径选择拒绝。合回操作只支持暂缓，通过卡片引用和目标版本调用专用 RPC，过期操作只报错。
- 引擎菜单筛选真实清单。只有 Peer Core 启用，外部引擎仅供预览，选中时禁止发送。发送中锁定 Bot 切换。仅允许驱动预先提供的工作区 sample.png，拒绝任意文件读取。脚本模拟投递入口，未使用 Finder 或系统剪贴板。
- 工作现场按 Core 指针读 spec.md 和最新报告。当前样本只有规格，摘要使用事项的目标与验收标准。万行测试使用 NSH List 的独立定高样本，不制造一万条 Core 历史。
- assets 中猫头像由同基线 BotAvatar.tsx 的 CatPortrait 和 botCatParts.ts 的八种毛色静态展开，保留 idle 表情、路径和全局月亮配饰，主题色由原样式表映射。图标取自 PeerIcon.tsx。没有照片、动作和完整配饰编辑器。
