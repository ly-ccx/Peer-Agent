<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/logo-light.png">
    <img src="docs/logo-light.png" alt="Peer Agent" width="88">
  </picture>
</p>

<h1 align="center">Peer Agent</h1>

<p align="center">
  <strong>The Rust-native autonomous agent OS — powered by our Peer Core engine, with Claude Code, Codex &amp; ACP as equals. Bots plan, dispatch, and ship at native speed.</strong>
</p>

<p align="center">
  <strong>English</strong> ·
  <a href="README.zh-CN.md">简体中文</a> ·
  <a href="https://ly-ccx.github.io/Peer-Agent/">Website</a> ·
  <a href="https://ly-ccx.github.io/Peer-Agent/docs.html">Docs</a> ·
  <a href="https://github.com/ly-ccx/Peer-Agent/releases">Releases</a> ·
  <a href="https://ly-ccx.github.io/Peer-Agent/changelog.html">Changelog</a>
</p>

<p align="center">
  <a href="https://github.com/ly-ccx/Peer-Agent/releases"><img src="https://img.shields.io/github/v/release/ly-ccx/Peer-Agent?style=flat-square&label=release&color=111113" alt="GitHub Release"></a>
  <a href="https://www.npmjs.com/package/@peer-agent/cli"><img src="https://img.shields.io/npm/v/@peer-agent/cli?style=flat-square&label=%40peer-agent%2Fcli&color=2b2d34" alt="npm @peer-agent/cli"></a>
  <a href="https://github.com/ly-ccx/Peer-Agent"><img src="https://img.shields.io/badge/core-Rust%20Native-dea584?style=flat-square" alt="Rust Core"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MITNC--1.1-4c566a?style=flat-square" alt="MIT + No Capture License (MITNC-1.1)"></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme-hero-en-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme-hero-en-light.png">
    <img src="docs/assets/readme-hero-en-light.png" alt="Peer Agent desktop workspace showing global Peer bot, multi-engine project bots, group chats, decision gate, and active Matter delivery card" width="100%">
  </picture>
</p>

> Current stable release: **`0.1.0`** (npm `latest`); pure-Rust native desktop preview on beta channel **`0.2.0-rc.1`** (`@peer-agent/cli@rc`). Download installers and native CLI archives on [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases) or read the [Changelog](https://ly-ccx.github.io/Peer-Agent/changelog.html).

## How Peer Works

Most tools make you babysit isolated chat tabs. Peer runs a persistent, self-coordinating crew of bots on your machine — from top-level orchestration and multi-bot group chats down to autonomous sub-agents and isolated worktree delivery.

```mermaid
flowchart LR
    U["You"] --> P["Chief Bot · Peer"]
    P --> B["Project Bots (Repo Memory)"]
    B <--> G["Group Chats & Async Mailbox"]
    B --> M["Matter (#42 Spec · Evidence)"]
    M --> W["Sub-Agents in Isolated Worktrees (Peer Core · Claude · Codex · ACP)"]
    W --> R["Review & Merge"]
```

- **Global Chief Bot (`Peer`)**: Always pinned at the top to orchestrate across repositories, roll up live status, route goals, and spin up or manage Project Bots on your behalf.
- **Persistent Project Bots**: Bind any repository to a dedicated AI colleague that carries forward your codebase rules, architecture decisions, and editable long-term memory.
- **Multi-Bot Group Chats**: Bring 2–6 Project Bots—even on different execution engines—into one live thread with `@mentions` for cross-repo plans, release syncs, and design reviews.
- **Bot-to-Bot Async Mailbox & Leases**: Bots on the same machine exchange questions, handoffs, and topic broadcasts asynchronously, and queue for exclusive resource leases like heavy builds.
- **Autonomous Sub-Agent Dispatch**: Bots plan multi-step work, schedule recurring Routines and event Waits, and fan out heterogeneous sub-agents inside isolated Git worktrees without blocking chat.
- **Matters as the Backbone**: Specs, quiet execution traces, diffs, verification evidence, and Needs You decision gates converge in numbered Matters synced live across Desktop, CLI/TUI, and mobile.

## Built in Rust. Engine-Equal by Design.

- **Pure-Rust Native Desktop & Core**: Desktop, core daemon (`peer-native`), native CLI/TUI, and shared mobile runtime are built in pure Rust with zero Electron or Chromium—shipping an ~`53 MB` signed macOS `.dmg` with zero JIT entitlements, a core daemon idling around `36 MB` RSS, and near-zero idle CPU across macOS, Windows, and Linux.
- **Native `Peer Core` Engine**: Runs full-capability autonomous workflows out of the box with just a model provider key and zero external CLI dependencies.
- **Every Runtime as a First-Class Citizen**: Claude Code, Codex, OpenCode, Gemini CLI, and community ACP agents stand equal alongside `Peer Core`—hot-swap engines, models, or reasoning effort mid-conversation, or dispatch heterogeneous sub-agents from one Project Bot.
- **Local-First Control & Encrypted Mobile**: Code, credentials, memory, and tool permissions stay on your machine, shared live with native iOS/Android clients over end-to-end encrypted LAN links or a blind ciphertext relay.

## Quick Start

### Desktop App

| Platform | Package | Download |
| --- | --- | --- |
| **macOS** | Apple Silicon `.dmg` (macOS 14.0+, zero-JIT Hardened Runtime) | [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases) |
| **Windows** | x64 installer `.exe` & portable `.zip` (Windows 10/11) | [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases) |
| **Linux x64** | `Peer-Agent-<ver>-x64.AppImage` or `.deb` (GTK 4.14+, Ed25519-verified updates via `latest.json` / `beta.json`) | [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases) |

**If the connection drops during a send**

“Checking delivery…” means the desktop is looking up the original message. It won’t send it again automatically. “Recorded locally” only confirms a local record. If the result remains uncertain, keep the draft and attachments in this window and check the original conversation before starting a new message. A queue count marked “now” excludes messages already being prepared. If the app says it can’t send safely, use matching desktop and Core versions.

### Native CLI & TUI

```sh
npm install -g @peer-agent/cli   # or run directly via: npx @peer-agent/cli

peer                             # open the Project Bot for this repo (or global Peer)
peer matter list --json          # inspect active numbered Matters and delivery status
peer group list --json           # list multi-bot group chats on the local daemon
peer routine list --json         # view scheduled automations and event waits
```

## Guides & Documentation

| Topic | Guide |
| --- | --- |
| Multi-Bot Group Chats & Mailbox | [Bot Coordination](https://ly-ccx.github.io/Peer-Agent/docs.html#bot-coordination) |
| Peer Core, Claude Code, Codex & ACP | [Execution Engines](https://ly-ccx.github.io/Peer-Agent/docs.html#execution-engines) |
| Matters, Worktrees & Work Panel | [Work Panel & Matters](https://ly-ccx.github.io/Peer-Agent/docs.html#working) |
| Native Terminal, Keybindings & Automation | [CLI & TUI Guide](https://ly-ccx.github.io/Peer-Agent/docs.html#cli) |
| Sandboxing, Permissions & Evidence | [Desktop Security](https://ly-ccx.github.io/Peer-Agent/docs.html#desktop-security) |
| Tooling & Extensibility | [MCP](https://ly-ccx.github.io/Peer-Agent/docs.html#mcp) · [Skills](https://ly-ccx.github.io/Peer-Agent/docs.html#skill) · [Plugins](https://ly-ccx.github.io/Peer-Agent/docs.html#plugin) |
| Encrypted LAN & Mobile Pairing | [Remote Access](https://ly-ccx.github.io/Peer-Agent/docs.html#remote-access) |
| Channel Quotas, Budgets & Cost Attribution | [Usage & Quotas](https://ly-ccx.github.io/Peer-Agent/docs.html#usage-quotas) |

## Build from Source & License

Requires **Rust 1.88+** (CI pins `1.100.1`), **Node.js 22+**, and **pnpm 10.22.0** (Linux also requires `libgtk-4-dev`, `libpango1.0-dev`, `libwebkitgtk-6.0-dev`, `libdbus-1-dev`, and `pkg-config`; Windows packaging uses `makensis`).

```sh
git clone https://github.com/ly-ccx/Peer-Agent.git && cd Peer-Agent
pnpm install --frozen-lockfile && pnpm dev                   # pure-Rust native desktop
cargo build --locked -p peer-cli -p peer-credential-helper   # native CLI & helper
```

Package native desktop builds with `pnpm dist:mac`, `pnpm dist:win`, or `pnpm dist:linux`; see the [npm CLI installer guide](packages/npm-cli/README.md) for archive builds. Read [AGENTS.md](AGENTS.md) before contributing. Architecture records live in [Peer-Knowledge](https://github.com/ly-ccx/Peer-Knowledge).

Peer Agent’s own material is source-available under the [MIT + No Capture License (MITNC-1.1)](LICENSE). See [NOTICE](NOTICE) for the scope, other contributors’ rights and earlier releases.
