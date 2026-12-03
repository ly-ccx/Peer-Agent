<p align="center"><img src="docs/logo.png" alt="Peer" width="96"></p>

<h1 align="center">Peer Agent</h1>

<p align="center"><strong>An AI colleague for each project.</strong></p>
<p align="center"><strong>English</strong> · <a href="README.zh-CN.md">简体中文</a> · <a href="https://ly-ccx.github.io/Peer-Agent/">Website</a> · <a href="https://ly-ccx.github.io/Peer-Agent/docs.html">User guide</a> · <a href="https://github.com/ly-ccx/Peer-Agent/releases">Downloads</a></p>

Connect a model and start chatting with **Peer**, the built-in global Bot. It can summarize activity across your projects and, with your approval for each request, bind a folder or create a managed Project Bot. Rename Peer, customize its avatar, or choose whether it appears and stays pinned in the Bot list.

Bind a repository or working folder to a **Project Bot**. It keeps the project’s rules, structure, decisions and history close at hand. Give each Bot a distinctive 19° peek-in cat avatar so you can recognize it as you switch projects.

Tell the Bot what you want to achieve and where it should stop for your input. In the main conversation or a Matter thread, the Bot can read and write files, run commands, search the web and use connected Skills and MCP tools within your permissions. It can act directly or delegate to a background worker. Direct approvals and tool steps stay in the conversation. Open the **Work Panel** to follow Matters and delegated tasks. When a Matter is verified and delivered, its card takes you back to the work.

> This guide follows the 0.1 Project Bot development line. This branch targets beta channel **`0.1.0-rc.50`** for its release candidate. Stable `0.0.18` uses the classic interface. Check available builds and their notes on the [published releases page](https://github.com/ly-ccx/Peer-Agent/releases).

<a id="-task-flow-handoff-continuity-follow-up"></a>

## The persistent workspace

Peer is pinned by default. Its AskBeforeLocal policy asks for approval before local work. Choose a Project Bot for a single project, or start a group chat with two to six Bots. The member strip identifies the coordinator and each speaker. Cat presence indicates availability, with more detail on hover in graphical clients.

Open **Chats**, **Pages**, **Routines** or **Vault** from the navigator. Pages brings Matter dossiers, Markdown documents and sandboxed HTML canvases into one catalogue. The daemon schedules Routines and exposes read-only Watches. Vault holds global rules, templates and scoped approval rules.

### Follow a Matter from request to delivery

A new outcome normally gets a numbered Matter. Its dossier keeps the agreed goal, completion criteria and waivers, Run identities, review evidence and typed deliverables together. Follow the activity timeline from agreement through execution, verification and delivery. Open a Run to examine the exact session and follow-up epoch that produced the evidence.

Send a message to the main Bot from the dossier. Choose a numbered decision or enter a free answer when a decision needs you. A silent note records context without waking the Bot. Tool approvals have their own scope and revision.

Peer runs delegated Git writes in a separate worktree by default, preserving uncommitted changes in your main working directory. For a folder with multiple repositories, select the repositories to change. Peer records their baselines and surfaces a retryable blocked state when isolation cannot be prepared. A Matter supports one active write Run. Read-only research and reviews pinned to a fixed commit can proceed alongside isolated writes. Review evidence and Git lineage before integrating the changes.

### Choose a browser for a Project Bot

Browser Use 2.0 uses one Rust engine. Choose the embedded workbench (`embedded_workbench`) to watch the page, take over, or use Design Mode to point at an element. Terminal and background work normally use a fresh `managed_isolated` profile. If a target becomes unavailable, choose how to continue. Peer keeps the original target identity throughout the request.

Open **Browser sessions and profiles** in the browser workbench or Vault. To retain a sign-in, create a named profile and explicitly select it for the current conversation. Its creating workspace and Bot own it permanently. One session can use it at a time. After closing that session, the same Bot can reopen it. Deleting it removes its sign-in data and retires its scoped grants.

To use a tab in a running Chrome 144+ instance, open `chrome://inspect/#remote-debugging` in that instance and enable remote debugging. In Peer, enter that instance’s `DevToolsActivePort` path, review Chrome’s connection prompt, choose the tab and set its lifetime (1–900 seconds). Give the displayed selection ID to the Bot in the same conversation. Review the origin, tab, Bot and lifetime on Peer’s separate one-time approval. Revoke the selection in the workbench, Vault or CLI. Expiry and disconnection release the connection while Chrome and its tabs stay open. Group members, Routines and delegated workers need their own eligible target.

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

Use `peer browser detach <selection-id>` to disconnect. Dialog decisions and file transfers show their scope for review. For an upload from an unbound Classic session, Peer returns `CLASSIC_UPLOAD_UNAVAILABLE`. Open the Project Bot conversation to review the file selection and transfer.

## See what your Bot remembers

Open **Memory** in the Bot profile to review global and project memory, automatic curation and cross-project preference learning. Peer uses a rebuildable local SQLite FTS5 index for existing memory search. It recalls relevant details as needed and keeps the stable prompt prefix reusable for providers that support caching. Delegated work can receive a read-only snapshot. Changes to memory policy apply before model requests are sent.

The Markdown-first format stores a readable `MEMORY.md` and `topics/<slug>.md` under `~/.peer-agent/projects/<workspaceId>/memory/` after offline migration. It checks file metadata and anchors and screens writes for recognized plaintext credentials. The current preview keeps the existing memory store on normal startup. [Memory guide](docs/docs.html#memory)

<a id="-quick-start"></a>

## Get started

### Desktop

1. Choose a platform build from [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases). Back up your complete Peer data directory before upgrading.
2. Open **Peer** and connect a model to start chatting.
3. When you want a dedicated Project Bot, bind a folder or create a managed project. Start with a concrete request such as “Find why startup is slow. Fix the cause if you can preserve the public API, and show me the regression check.”
4. To start a new Matter in the same project, give the current Bot a new goal in the main conversation. Open the **Work Panel** to follow it.

In the Project Bot view, press `Cmd+N` on macOS or `Ctrl+N` on Windows and Linux to open the new Project Bot panel.

On Linux x64, choose `Peer-Agent-<ver>-x64.AppImage` or the `.deb` from the release. AppImage updates use the feed for that channel, `beta-linux.yml` for preview builds or `latest-linux.yml` for stable builds that provide Linux updates.

Peer Frost v2 has dark and paper-light appearances. In the Bot’s appearance settings, customize the tilted cat’s coat, headwear and neckwear, or randomize the combination. The theme color carries through to the avatar backdrop and chat bubbles. The Work Panel opens as a rounded floating card. The conversation makes room on wide layouts, and the card stays inside the Bot’s main area on narrow layouts, keeping the sidebar and top bar available. Open Markdown, source with line numbers or a Diff beside the conversation. An eligible file outside the workspace requires confirmation for a single read-only preview.

### Native terminal and CLI

```sh
npm install -g @peer-agent/cli@rc
peer --version
peer
```

Run `peer` to open the Bot bound to your current folder. From an unbound folder, Peer opens the global Bot or shows the Bot list if you’ve hidden it. Use `peer --global` to open Peer from any folder, including when it’s hidden. Press `F3` to connect a model. **Peer Frost v2 Terminal Edition** shares local project state with Desktop. Tier 1 keeps the chat in focus. Tier 2 opens the work panel beside it on wider terminals. Tier 3 gives the selected dossier or Run the full reading area.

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

Replace `#12` with a Matter from the list. Matter commands use the Bot bound to the current directory. Pass `--workspace <id|path>` to select another registered workspace. Group, Pages, Routines and Vault lists use the device daemon’s directory. GitHub Releases also supplies native CLI archives for Apple silicon macOS and Linux x64. [CLI guide](docs/docs.html#cli)

<a id="-architecture-at-a-glance"></a>

## Local execution, permissions and evidence

Peer’s eight-crate Rust Core, with no unsafe blocks in its own source, serves Desktop, the native TUI and CLI. The core builds for macOS, Linux and Windows MSVC. Model services think through the request, your computer runs the tools, and the interface surfaces decisions and results. Local contracts enforce authorization, and Evidence records what ran and what came back.

Files, project memory, credentials and permission records are managed on your machine. A cloud model receives the context Peer admits to its request. Shell input diagnostics identify rejected input so a worker can correct it, and recovery retains the record of interrupted work. Review the tool receipt when any outcome is uncertain.

For Gemini API-key channels, set a local monthly spend budget and calibrate the estimate against AI Studio with a separate billing window or manual entry. [Model setup and budgets](docs/docs.html#model)

## Develop and extend

Use Node.js 25, pnpm 10.22.0 and Rust 1.88 or newer. Linux builds need `libdbus-1-dev` and `pkg-config`.

```sh
git clone --branch PeerAgent/dev/0.1.0 https://github.com/ly-ccx/Peer-Agent.git
cd Peer-Agent
pnpm install --frozen-lockfile
pnpm dev
```

Build the native CLI and credential helper with `cargo build --locked -p peer-cli -p peer-credential-helper`. The source binary is `target/debug/peer-native` on macOS and Linux. Release archives install it as `peer`. [npm installer guide](packages/npm-cli/README.md)

On Linux x64, use `pnpm pack:linux` to build an unpacked Desktop app or `pnpm dist:linux` to build the AppImage and `.deb`. Packaging uses `fakeroot` and `dpkg`.

See the guides for [MCP](docs/docs.html#mcp), [Skills](docs/docs.html#skill) and [Plugins](docs/docs.html#plugin). For embedding in a custom Node host, see the [Runtime SDK](packages/runtime-sdk/README.md).

Read [AGENTS.md](AGENTS.md) before contributing. Architecture decisions are maintained in [Peer-Knowledge](https://github.com/ly-ccx/Peer-Knowledge). Peer is licensed under the [MIT License](LICENSE).
