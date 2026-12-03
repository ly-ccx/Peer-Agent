<p align="center"><img src="docs/logo.png" alt="Peer" width="96"></p>

<h1 align="center">Peer Agent</h1>

<p align="center"><strong>An AI colleague for each project.</strong></p>
<p align="center"><strong>English</strong> · <a href="README.zh-CN.md">简体中文</a> · <a href="https://ly-ccx.github.io/Peer-Agent/">Website</a> · <a href="https://ly-ccx.github.io/Peer-Agent/docs.html">User guide</a> · <a href="https://github.com/ly-ccx/Peer-Agent/releases">Downloads</a></p>

Connect a model and start chatting with **Peer**, the built-in global Bot. It can summarize activity across your projects and, with your approval for each request, bind a folder or create a managed Project Bot. Rename Peer, customize its avatar, or choose whether it appears and stays pinned in the Bot list.

Bind a repository or working folder to a **Project Bot**. It keeps the project’s rules, structure, decisions and history close at hand. Give each Bot a distinctive 19° peek-in cat avatar so you can recognize it as you switch projects.

Tell the Bot what you want to achieve and where it should stop for your input. In the main conversation or a Matter thread, the Bot can read and write files, run commands, search the web and use connected Skills and MCP tools within your permissions. It can act directly or delegate to a background worker. Direct approvals and tool steps stay in the conversation. Open the **Work Panel** to follow Matters and delegated tasks. When a Matter is verified and delivered, its card takes you back to the work.

> This guide follows the 0.1 Project Bot development line. This branch targets beta channel **`0.1.0-rc.50`** for its release candidate. Stable `0.0.18` uses the classic interface. Check available builds and their notes on the [published releases page](https://github.com/ly-ccx/Peer-Agent/releases).

<a id="-task-flow-handoff-continuity-follow-up"></a>

## Work with a Matter

A **Matter** is a numbered brief for one outcome. Open it from the Work Panel to read three sections.

| Section | What you’ll find |
| --- | --- |
| Agreement and deliverables | The goal, what counts as done, and the recorded Git lineage when available, shown as `repo · base@sha → branch`. |
| Execution and evidence | The Runs that worked on the Matter, the evidence behind the result, and the reason for any wait. |
| Discussion and decisions | The Matter’s own thread for comments, follow-ups and decisions. |

The Work Panel on Desktop and in the native terminal lists Matters and delegated tasks together in compact, single-line rows. **Needs You** appears when work awaits a decision. **In Progress** includes running, queued and waiting work. **Closed** includes delivered, successful, failed and cancelled work. Open an item for its current details, or use **History** on Desktop to search the Bot’s archive.

Workers bring routine questions to the main Bot. If it can decide within the agreed scope, work proceeds. A product trade-off, destructive action or missing preference can bring up a **Needs You** decision. Choose an option on Desktop or press the option number shown in the terminal. Peer records the choice and routes it back to the work. Open a Run’s collapsed **Coordination Log** to see what was discussed. Tool permissions still use their own approval controls.

Peer runs delegated Git writes in a separate worktree by default, preserving uncommitted changes in your main working directory. For a folder with multiple repositories, select the repositories to change. Peer records their baselines and surfaces a retryable blocked state when isolation cannot be prepared. A Matter supports one active write Run. Read-only research and reviews pinned to a fixed commit can proceed alongside isolated writes. Review evidence and Git lineage before integrating the changes.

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

Run `peer` to open the Bot bound to your current folder. From an unbound folder, Peer opens the global Bot or shows the Bot list if you’ve hidden it. Use `peer --global` to open Peer from any folder, including when it’s hidden. Press `F3` to connect a model. **Peer Frost v2 Terminal Edition** shares local project state with Desktop.

| Key | Action |
| --- | --- |
| `F4` / `F6` | Toggle / focus the same Work Panel. |
| `F5` / `Shift+F5` | Toggle the focused or latest tool steps / open older steps in the conversation or Matter thread. |
| `Enter` | Open the selected Matter or Run. Run breadcrumbs show the way back. |
| `1` / `2` | Choose a numbered decision option while viewing the Matter outside the composer. Follow the numbers shown. |
| `Tab` | In Matter details, switch focus to or from its comment composer. |
| `Ctrl+B` or `F2` | Switch Bots. The global Bot carries a `[Global]` label. |
| `Ctrl+P` | Change global Bot visibility or pinning. After a Project Bot is created, choose **Open** to switch to it. |
| `Ctrl+T` | Request execution takeover from the current host. |

Use `/theme` for Obsidian or Paper. The layout adapts across compact, medium and wide terminals. Use `peer --classic` for a regular task session. Scripts can read and comment on the same Matters.

```sh
peer bots matter list --json
peer bots matter show '#12'
peer bots matter comment '#12' --text "Keep the public API unchanged."
```

Replace `#12` with a Matter from the list. These commands use the Bot bound to the current directory unless you pass `--workspace <id>`. GitHub Releases also supplies native CLI archives for Apple silicon macOS and Linux x64. [CLI guide](docs/docs.html#cli)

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
