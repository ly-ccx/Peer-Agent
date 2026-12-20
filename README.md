<p align="center"><img src="docs/logo.png" alt="Peer" width="96"></p>

<h1 align="center">Peer Agent</h1>

<p align="center"><strong>The Rust-native autonomous agent OS — powered by our Peer Core engine, with Claude Code, Codex &amp; ACP as equals. Bots plan, dispatch, and ship at native speed.</strong></p>
<p align="center"><strong>English</strong> · <a href="README.zh-CN.md">简体中文</a> · <a href="https://ly-ccx.github.io/Peer-Agent/">Website</a> · <a href="https://ly-ccx.github.io/Peer-Agent/docs.html">User guide</a> · <a href="https://github.com/ly-ccx/Peer-Agent/releases">Downloads</a></p>

Connect a model and start chatting with **Peer**, the built-in global Bot pinned by default. Ask for a status update across projects, or approve a request to bind a folder or create a managed Project Bot. Rename Peer, customize its avatar, or choose whether it appears and stays pinned. Start a fresh conversation whenever you want to change topics. Earlier conversations stay available.

Give a repository or working folder its own **Project Bot** to carry its rules, decisions and history forward. Ask the Bot to work within your permissions using files, the shell, the web or connected Skills and MCP tools. It can act directly or delegate to a background worker.

> Current stable release: **`0.1.0`** (npm `latest`) · Pure-Rust native desktop pre-release on beta channel **`0.2.0-rc.1`** (npm `@rc`). See installers, CLI archives and release notes on [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases) and the [Changelog](https://ly-ccx.github.io/Peer-Agent/changelog.html).

<a id="-task-flow-handoff-continuity-follow-up"></a>

## Work across projects

Open a Project Bot for work in one folder, or start a **group chat** with two to six Bots. See who's speaking and manage the members from the group header.

Bots on the same machine can ask questions, hand off work, reply and share status through an asynchronous mailbox. They can broadcast to eligible Bots by topic and queue for exclusive resources such as a heavy build. Review coordination and leases or mute inter-Bot traffic in Desktop and the native TUI. [Bot coordination guide](https://ly-ccx.github.io/Peer-Agent/docs.html#bot-coordination)

On Desktop, open the **Work Panel** beside the conversation to follow numbered Matters. Active Matters, outputs and history live in that panel. When it is collapsed and work is still active, the header control shows a neutral count. The panel also links to outputs, documents, one-shot event **Waits** and **Automations**. Pages collects Matter handbooks, Markdown documents and sandboxed HTML canvases. The local background service schedules Routines and tracks read-only Watches. Ask a Bot to create, inspect, edit or trigger a one-off or recurring Routine. Manage standing approvals in **Settings → Permissions & Approvals** or in Bot Settings.

### Follow a Matter from request to delivery

Delegated work with a verifiable outcome normally starts a numbered **Matter**. A compact brief puts completion criteria, evidence, decisions and milestones together. The list and the Matter show the same status. Asking again for the same goal reuses the active Matter, and a pending draft that never ran can be cleared. Open a link to see the Run or the result behind an item. Desktop preserves the Matter draft when you switch between full-width and split views. Desktop and the native CLI/TUI read the same record.

Send a message to the main Bot from the dossier. Choose a numbered decision or enter a free answer when a decision needs you. A silent note records context without waking the Bot. Tool approvals have their own scope and revision.

The composer’s **Worktrees & Baselines** menu lists live managed worktrees and one default start point per repository. Choosing a baseline records that start point and does not check out or create a branch in your main working directory. Peer runs delegated Git writes in a separate worktree by default, preserving uncommitted changes in your main working directory. For a folder with multiple repositories, select the repositories to change. Peer records their baselines and surfaces a retryable blocked state when isolation cannot be prepared. A Matter supports one active write Run. Read-only research and reviews pinned to a fixed commit can proceed alongside isolated writes. Review evidence and the recorded Git base and branch before integrating the changes.

### Choose a browser for a Project Bot

The built-in browser shows live pages in Desktop’s Work Panel. Take over to interact yourself and hand control back when ready. The Bot can refer to specific page elements and use screenshots as evidence. Terminal and background work can use an isolated browser profile.

In **Settings → Permissions & Approvals** or the current Bot's settings, open **Browser sessions and profiles**. To retain a sign-in, create a named profile and select it for the current conversation. The creating Bot can reuse it in its own workspace, one session at a time. Deleting it removes its sign-in data and associated grants.

To use a tab in a running Chrome 144+ instance, open `chrome://inspect/#remote-debugging` in that instance and enable remote debugging. In Peer, enter that instance’s `DevToolsActivePort` path, review Chrome’s connection prompt, choose the tab and set its lifetime (1–900 seconds). Give the displayed selection ID to the Bot in the same conversation. Review the origin, tab, Bot and lifetime on Peer’s separate one-time approval. Revoke the selection in Permissions & Approvals or from the CLI. Expiry and disconnection release the connection while Chrome and its tabs stay open. Group members, Routines and delegated workers need their own eligible target.

From the bound project directory:

```sh
peer browser status --json
peer browser profiles --json
peer browser create-profile --name Research --json
peer browser select-profile <profile-id> --json
peer browser discover --endpoint-file <absolute-path-to-DevToolsActivePort> --json
peer browser attach <instance-id> --target-id <tab-id> --ttl-seconds 300 --json
peer browser sessions --json
peer browser revoke <selection-id> --json
```

In the Bot TUI, use `/browser` to see the daemon’s live selections. Submit `/browser run <selection-id> <request>` to run one turn on the daemon holding that tab. A lost connection or expired selection requires a fresh selection. After handing off a locally hosted workspace, use `/takeover` to resume ordinary turns in this terminal. On a terminal narrower than 30 columns or shorter than 10 lines, enlarge it to approve. You can still deny or cancel.

Use `peer browser detach <selection-id>` to disconnect. Dialog decisions and file transfers show their scope for review. To upload a file, use a Project Bot conversation and review the file selection and transfer.

## See what your Bot remembers

Open **Memory** in the Bot profile to manage global and per-Bot memory, automatic organization and preference learning. Say “remember” to suggest a long-term note. Review pending suggestions there. A saved policy change applies before the Bot sends another model request, including during delegated work.

With a data directory that has been migrated offline, the project guide `MEMORY.md` and details in `topics/*.md` live under `~/.peer-agent/projects/<workspaceId>/memory/`. Read or edit them in a text editor and find topics by text, title or path. Existing data directories keep their configured storage format on startup. [Memory guide](https://ly-ccx.github.io/Peer-Agent/docs.html#memory)

<a id="-quick-start"></a>

## Get started

### Desktop

1. Choose a platform build from [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases). Back up your complete Peer data directory before upgrading.
2. Open **Peer** and connect a model to start chatting.
3. When you want a dedicated Project Bot, bind a folder or create a managed project. Start with a concrete request such as “Find why startup is slow. Fix the cause if you can preserve the public API, and show me the regression check.”
4. To start a new Matter in the same project, give the current Bot a new goal in the main conversation. Open the **Work Panel** to follow it.

On Desktop, use `⌘N` for a new conversation, `⌘⇧N` for a new Bot, `⌘K` for search and `⌘⇧P` to toggle the Work Panel. Windows and Linux use Ctrl as the primary modifier. Six window shortcuts and the send key are configurable in **Settings → Shortcuts**.

Pure-Rust native Desktop builds are available for **macOS 14.0+ (Apple silicon)**, **Windows 10/11 (x64)** and **Linux x64 (GTK 4.14+)**. On Linux, choose `Peer-Agent-<ver>-x64.AppImage` or the `.deb`. Native builds verify signed `latest.json` manifests on the stable channel (and `beta.json` when opted into pre-releases), while `latest-linux.yml` / `beta-linux.yml` bridge smooth upgrades from `0.1.0`.

Change the theme in **Settings → General**. In Bot Settings, the avatar workshop lets you choose a coat, headwear and neckwear or randomize the combination. The theme color carries through to the avatar backdrop and chat bubbles. Open Markdown, source with line numbers or a diff beside the conversation. Eligible files outside the workspace require confirmation for a single read-only preview. Closed HTML and SVG in a reply, and a `::peer-canvas` file reference, open an offline preview. You can switch back to source or open the same canvas at full width in the Work Panel. Math and closed diagrams render on your machine. Unfinished blocks and anything over 512 KB stay as source.

### Native terminal and CLI

Install the native CLI on Apple silicon macOS or Linux x64:

```sh
npm install -g @peer-agent/cli
peer --version
peer
```

You can also run it without a global install via `npx @peer-agent/cli`.

Run `peer` to open the Bot bound to your current folder. From an unbound folder, Peer opens the global Bot or shows the Bot list if you’ve hidden it. Use `peer --global` to open Peer from any folder, including when it’s hidden. Press `F3` to connect a model. The native terminal shares local project state with Desktop.

| Key | Action |
| --- | --- |
| `Ctrl+B / F2` | Open Chats, Pages, Routines, Vault, teams and group chats. |
| `Ctrl+P / F3` | Open the command palette / model connection. |
| `F4 / F6` | Show or hide the work panel / focus it. Open a dossier for a full-width view. |
| `F5 / Shift+F5` | Inspect current or earlier Bot tool steps. F5 in a Run opens its coordination record. |
| `Enter / Esc` | Send to the Matter’s main Bot from the composer, or open the selected Run. Esc returns. |
| `1–5 / Ctrl+R` | Choose a focused decision option / write a free answer. |
| `Ctrl+N` | Write a silent Matter note. |
| `1 / 2 / 3` | On a focused tool approval, allow once, always allow the displayed scope if eligible, or deny. For Peer’s project-creation card, 2 cancels. |

The native CLI uses the same local daemon. `peer bots matter` accepts the same commands as `peer matter`.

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

Replace `#12` with a Matter from the list. Matter commands use the Bot bound to the current directory. Pass `--workspace <id|path>` to select another registered workspace. Group, Pages, Routines and Vault lists use the device daemon’s directory. GitHub Releases also supplies native CLI archives for Apple silicon macOS and Linux x64. [CLI guide](https://ly-ccx.github.io/Peer-Agent/docs.html#cli)

<a id="-architecture-at-a-glance"></a>

## Local execution, permissions and evidence

Desktop and the native CLI/TUI share the same local Rust Core. The core builds for macOS, Linux and Windows MSVC. Model services think through the request, your computer runs the tools, and the interface surfaces decisions and results. Local contracts enforce authorization, and Evidence records what ran and what came back.

Files, project memory, credentials and permission records are managed on your machine. A cloud model receives the context Peer admits to its request. Shell input diagnostics identify rejected input so a worker can correct it, and recovery retains the record of interrupted work. Review the tool receipt when any outcome is uncertain.

Connect a model provider to run **Peer Core** out of the box with zero external CLI dependencies. **Settings → AI → Execution Engines** manages Codex CLI, Claude Code, OpenCode, Gemini CLI and other ACP agents side by side with equal first-class status. Both **Peer** and Project Bots let you switch engines, models and reasoning effort in place within the same conversation through the unified composer selector, carrying context forward quietly without splitting the thread. [Execution engines guide](https://ly-ccx.github.io/Peer-Agent/docs.html#execution-engines)

A Project Bot can delegate work to heterogeneous Workers running other engines. The **Work Panel** collects blockers, links, handoffs and closure decisions in the Matter. Managed workspaces enforce OS-level execution sandboxing and deterministic lifecycle hooks. Computer Use is off by default while its helper awaits physical-machine acceptance. [Work Panel guide](https://ly-ccx.github.io/Peer-Agent/docs.html#working) · [Desktop security guide](https://ly-ccx.github.io/Peer-Agent/docs.html#desktop-security)

Native **iOS and Android** clients connect to a desktop host through **Remote Access** over end-to-end encrypted LAN links or an optional zero-knowledge ciphertext relay (`peer-relay`). Enable access on Desktop, scan the pairing QR code and confirm the six-digit security code on both devices. Android ships a direct-install APK with Releases; iOS TestFlight is in preparation and can be built from source with Xcode. Physical-device acceptance and production push delivery are pending. [Remote Access guide](https://ly-ccx.github.io/Peer-Agent/docs.html#remote-access)

Open **Usage & Quotas** from the activity icon next to Settings in the Desktop sidebar. Each channel is one card, availability follows the tightest window, and the same cards appear under Settings → Usage. See quota windows, reset times, daily activity and channel budgets. Open **Settings → Usage** for trends, a heatmap and attribution breakdowns. The bundled offline price catalog supports separate USD and CNY totals. Opt in to local Codex or Claude Code logs to see separately labeled subscription usage estimates. [Usage and budgets guide](https://ly-ccx.github.io/Peer-Agent/docs.html#usage-quotas)

## Develop and extend

Use Rust 1.97 or newer (workspace Rust 1.100.1 pinned in CI), Node.js 22+ and pnpm 10.22.0. Linux desktop builds need `libgtk-4-dev`, `libpango1.0-dev`, `libwebkitgtk-6.0-dev`, `libdbus-1-dev` and `pkg-config`.

```sh
git clone https://github.com/ly-ccx/Peer-Agent.git
cd Peer-Agent
pnpm install --frozen-lockfile
pnpm dev
```

Build the native CLI and credential helper with `cargo build --locked -p peer-cli -p peer-credential-helper`. The source binary is `target/debug/peer-native` on macOS and Linux. Release archives install it as `peer`. [npm installer guide](packages/npm-cli/README.md)

Package native Desktop installers with `pnpm dist:mac` (macOS arm64 `.app` / `.dmg` / `.zip`), `pnpm dist:win` (Windows x64 `.exe` / `.zip`), or `pnpm dist:linux` (Linux x64 `.AppImage` / `.deb` / `.tar.gz`; requires `fakeroot`, `dpkg` and `appimagetool`).

See the guides for [MCP](https://ly-ccx.github.io/Peer-Agent/docs.html#mcp), [Skills](https://ly-ccx.github.io/Peer-Agent/docs.html#skill) and [Plugins](https://ly-ccx.github.io/Peer-Agent/docs.html#plugin).

Read [AGENTS.md](AGENTS.md) before contributing. Architecture decisions are maintained in [Peer-Knowledge](https://github.com/ly-ccx/Peer-Knowledge). Peer is licensed under the [MIT License](LICENSE).
