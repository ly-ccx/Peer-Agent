<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/logo-light.png">
    <img src="docs/logo-light.png" alt="Peer Agent" width="88">
  </picture>
</p>

<h1 align="center">Peer Agent</h1>

<p align="center">
  <strong>纯 Rust 原生自治智能体操作系统——由自研 Peer Core 引擎驱动，与 Claude Code、Codex、ACP 全引擎平权；Bot 以极致原生速度自主规划、调度并交付。</strong>
</p>

<p align="center">
  <a href="README.md">English</a> ·
  <strong>简体中文</strong> ·
  <a href="https://ly-ccx.github.io/Peer-Agent/?lang=zh">官网</a> ·
  <a href="https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh">文档</a> ·
  <a href="https://github.com/ly-ccx/Peer-Agent/releases">Releases</a> ·
  <a href="https://ly-ccx.github.io/Peer-Agent/changelog.html">更新日志</a>
</p>

<p align="center">
  <a href="https://github.com/ly-ccx/Peer-Agent/releases"><img src="https://img.shields.io/github/v/release/ly-ccx/Peer-Agent?style=flat-square&label=release&color=111113" alt="GitHub Release"></a>
  <a href="https://www.npmjs.com/package/@peer-agent/cli"><img src="https://img.shields.io/npm/v/@peer-agent/cli?style=flat-square&label=%40peer-agent%2Fcli&color=2b2d34" alt="npm @peer-agent/cli"></a>
  <a href="https://github.com/ly-ccx/Peer-Agent"><img src="https://img.shields.io/badge/core-Rust%20Native-dea584?style=flat-square" alt="Rust Core"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MITNC--1.1-4c566a?style=flat-square" alt="MIT + No Capture License (MITNC-1.1)"></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme-hero-zh-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme-hero-zh-light.png">
    <img src="docs/assets/readme-hero-zh-light.png" alt="Peer Agent 桌面工作区：全局主 Bot Peer、多引擎项目 Bot、多 Bot 群聊、拍板决策卡与活跃任务书交付详情" width="100%">
  </picture>
</p>

> 当前正式版：**`0.1.0`**（npm `latest`）；纯 Rust 原生桌面尝鲜版位于 beta 通道 **`0.2.0-rc.1`**（`@peer-agent/cli@rc`）。各平台安装包与原生 CLI 压缩包见 [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases)，完整变更见 [更新日志](https://ly-ccx.github.io/Peer-Agent/changelog.html)。

## Peer 如何自主运转

大多数工具还在让你手忙脚乱地切窗口盯 Agent。Peer 直接在本机运行一支持久化、可自主协同的 Bot 团队——从全局管家统筹、多 Bot 群聊、Bot 间异步互通，到跨引擎派发子 Agent 与任务书有据交付，全流程自动闭合。

```mermaid
flowchart LR
    U["你"] --> P["主 Bot · Peer 全局管家"]
    P --> B["项目 Bot（仓库长期记忆）"]
    B <--> G["多 Bot 群聊与异步邮箱"]
    B --> M["任务书 Matter（#42 规范·证据·拍板）"]
    M --> W["隔离 Worktree 子 Agent（Peer Core·Claude·Codex·ACP）"]
    W --> R["审阅并合回"]
```

- **主 Bot 全局管家（`Peer`）**：常驻置顶统筹所有仓库，随时跨项目汇总进展、路由目标，并按需创建与管理各项目 Bot。
- **项目 Bot 常驻上下文**：为每个代码仓库绑定专属持久化 AI 同事，长期沉淀项目规范、架构决定与可编辑的本地记忆。
- **多 Bot 实时群聊**：把 2–6 个不同项目、甚至运行在不同引擎上的 Bot 拉进同一群聊，`@提及` 协作推进跨仓方案、发版联动与架构评审，实时看清每位发言者。
- **Bot 间异步联络与租约**：同机 Bot 可通过异步邮箱自动提问、交接任务与按主题广播，并对重型构建等独占资源有序排队获取租约。
- **自主规划与派发子 Agent**：Bot 自主拆解计划、设定周期例行任务与事件等待，并在隔离 Git Worktree 中并行派发异构子 Agent，绝不阻塞主对话。
- **任务书（Matter）统一协调**：需求规范、折叠过程轨、代码 Diff、核验证据与「需要你」拍板全部收口于编号任务书，桌面端、CLI/TUI 与移动端实时一致。

## 纯 Rust 极速内核，全引擎一等平权

- **纯 Rust 原生桌面与极速内核**：桌面端、核心守护进程（`peer-native`）、原生 CLI/TUI 与共享移动内核均由纯 Rust 构建，零 Electron / Chromium——macOS 签名 `.dmg` 约 `53 MB` 且保持零 JIT 豁免，核心守护进程常驻约 `36 MB` 内存，静置近零空转 CPU，全面支持 macOS、Windows 与 Linux。
- **自研原生 `Peer Core` 引擎**：开箱即用，只需填入模型服务商 Key 即可全能力自主运行，零外部 CLI 依赖。
- **全引擎一等平权**：Claude Code、Codex、OpenCode、Gemini CLI 及社区 ACP 代理与 `Peer Core` 享有完全同等的一等公民体验——同对话原地无缝热切引擎、模型与思考力度，或由项目 Bot 跨引擎混编派发异构子 Agent。
- **本地主权与端到端加密移动互联**：代码、凭据、记忆与审批边界始终掌握在本机；桌面、原生终端与 iOS/Android 移动端共享同一套本地真相，支持局域网加密直连与零明文盲中继。

## 快速开始

### 桌面端

| 平台 | 安装包 | 下载 |
| --- | --- | --- |
| **macOS** | Apple 芯片 `.dmg`（macOS 14.0+，零 JIT Hardened Runtime） | [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases) |
| **Windows** | x64 安装包 `.exe` 与便携 `.zip`（Windows 10/11） | [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases) |
| **Linux x64** | `Peer-Agent-<ver>-x64.AppImage` 或 `.deb`（GTK 4.14+，通过 `latest.json` / `beta.json` 进行 Ed25519 签名更新） | [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases) |

**发送时断线怎么办**

「正在核对」表示桌面正在查询原消息，不会自动再发。「本机已记录」只能确认本地有记录。结果仍不明时，先在当前窗口保留原稿和附件，查看原会话再决定是否另写新消息。「现在」的排队条数不含已在准备的消息。如果提示当前版本无法安全发送，请使用版本配套的桌面端和 Core。

### 原生 CLI 与 TUI

```sh
npm install -g @peer-agent/cli   # 或免安装直接运行：npx @peer-agent/cli

peer                             # 打开当前仓库绑定的项目 Bot（或全局 Peer）
peer matter list --json          # 查看活跃任务书列表与候选交付状态
peer group list --json           # 查看本机守护进程上的多 Bot 群聊
peer routine list --json         # 查看定时自动化例行任务与事件等待
```

## 使用指南与文档

| 主题 | 文档入口 |
| --- | --- |
| 多 Bot 群聊、异步邮箱与资源租约 | [Bot 协作指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#bot-coordination) |
| Peer Core、Claude Code、Codex 与 ACP | [执行引擎指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#execution-engines) |
| 任务书、隔离 Worktree 与工作现场 | [工作现场指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#working) |
| 原生终端、快捷键与脚本控制面 | [CLI 与 TUI 指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#cli) |
| 本地沙箱、权限边界与证据审计 | [桌面安全指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#desktop-security) |
| 工具生态与能力扩展 | [MCP](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#mcp) · [Skills](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#skill) · [Plugins](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#plugin) |
| 局域网端到端加密与移动端配对 | [远程访问指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#remote-access) |
| 渠道额度、月度预算与用量归因 | [用量与预算指南](https://ly-ccx.github.io/Peer-Agent/docs.html?lang=zh#usage-quotas) |

## 从源码构建与许可

需要 **Rust 1.88+**（CI 锁定 `1.100.1`）、**Node.js 22+** 与 **pnpm 10.22.0**（Linux 还需安装 `libgtk-4-dev`、`libpango1.0-dev`、`libwebkitgtk-6.0-dev`、`libdbus-1-dev` 与 `pkg-config`；Windows 打包依赖 `makensis`）。

```sh
git clone https://github.com/ly-ccx/Peer-Agent.git && cd Peer-Agent
pnpm install --frozen-lockfile && pnpm dev                   # 启动纯 Rust 原生桌面端
cargo build --locked -p peer-cli -p peer-credential-helper   # 构建原生 CLI 与凭据助手
```

使用 `pnpm dist:mac`、`pnpm dist:win` 或 `pnpm dist:linux` 打包各平台纯 Rust 原生桌面端；原生 CLI 压缩包构建见 [npm 安装器指南](packages/npm-cli/README.md)。贡献代码前请阅读 [AGENTS.md](AGENTS.md)，架构决策维护于 [Peer-Knowledge](https://github.com/ly-ccx/Peer-Knowledge)。

Peer Agent 自有内容采用 [MIT + No Capture License (MITNC-1.1)](LICENSE)，源码可用。适用范围、其他贡献者的权利和历史版本许可见 [NOTICE](NOTICE)。
