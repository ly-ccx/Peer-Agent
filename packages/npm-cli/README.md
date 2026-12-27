# Peer Agent terminal and CLI

Install the Peer Agent native CLI and TUI from npm. Run `peer` in your project folder to open its Bot or bind the folder, or run it from any folder to open global Peer.

```sh
npm install -g @peer-agent/cli
peer --version
peer
```

You can also run it directly via `npx @peer-agent/cli`. The npm installer requires Node.js 20 or later and downloads the native Rust executable for your platform from GitHub Releases. For a direct install, download a version-matched archive from GitHub Releases and put its directory on your PATH. Keep `peer-credential-helper` next to `peer`. [GitHub Releases](https://github.com/ly-ccx/Peer-Agent/releases)

| Published CLI archive | Platform |
| --- | --- |
| `peer-darwin-arm64.tar.gz` | Apple silicon macOS |
| `peer-linux-x64.tar.gz` | Linux x64 |

## Follow a Matter

- `F4` toggles the Work Panel. `F6` focuses it.
- Select a Matter and press `Enter`. From its details, open a Run or post in the Matter’s own comment composer.
- Press the number shown on a Needs You card with the comment composer out of focus.
- `Ctrl+B` switches Bots. `Ctrl+T` requests execution takeover from the current host.
- `/theme` selects light, dark or system appearance.

The terminal and Desktop share the local project and permission records under the same Peer data home. Run Matter commands from the bound directory or pass `--workspace <id>`. Replace `#12` below with the number of an existing Matter.

```sh
peer matter list --json
peer matter show '#12' --json
peer matter comment '#12' --text "Keep the public API unchanged."
```

See the [terminal and CLI guide](https://ly-ccx.github.io/Peer-Agent/docs.html#cli) for the Work Panel, decision keys and shared data.

## Updates and uninstall

```sh
peer update --check
peer update
```

Both commands follow the installed release channel. The first reports the available version. The second installs an update using the current npm, pnpm or archive install method. Back up your Peer data before upgrading and restart `peer` afterward.

Use `npm uninstall -g @peer-agent/cli` to remove an npm installation. The shared user data under `~/.peer-agent` remains on your device.

## Installer and source builds

The installer downloads the CLI archive from the GitHub release matching the npm package version. It skips downloads inside the monorepo by default. `PEER_AGENT_SKIP_DOWNLOAD=1` skips the fetch, `PEER_AGENT_FORCE_DOWNLOAD=1` enables it in a checkout, and `PEER_AGENT_RELEASE_BASE` selects a release mirror.

```sh
cargo build --release --locked -p peer-cli -p peer-credential-helper
node scripts/package-cli-archive.mjs --native
```

The first command builds `peer-native` and the credential helper. The archive script packages the supported local target and names the runnable CLI `peer`.

Peer Agent’s own material is source-available under the [MIT + No Capture License (MITNC-1.1)](LICENSE). See [NOTICE](NOTICE) for scope and retained notices.
