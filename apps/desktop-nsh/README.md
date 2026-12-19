# Peer Desktop NSH (`apps/desktop-nsh`)

Pure-Rust native desktop shell for Peer Agent (`ADR 166` / `v0.2.0-rc.1`), built on
`longbridge/nsh = "=0.10.1"` with `js` disabled (zero QuickJS, zero Chromium, zero Electron)
and connected directly in-process to `peer_core_rpc::LocalCoreClient`.

## Architecture

- **Independent Cargo workspace** (`exclude = ["apps/desktop-nsh"]` in root `Cargo.toml`) so
  `apps/desktop-nsh/Cargo.lock` stays isolated from the core 14-crate workspace lockfile while
  sharing `crates/peer-core-rpc` via path dependency.
- **Window Model v2**: Frameless `TitleBarOptions` (`height = 48pt`, `controls_offset = (16, 18)`,
  `controls = System`) and `QuitMode::Platform`.
- **Offline HTML/SVG Canvas Sandbox**: Ephemeral `incognito(true)`, empty navigation allowlist,
  128-bit CSPRNG CSP nonce per render, and `#[serde(deny_unknown_fields)]` message schema.

## Verification Commands

```bash
cargo fmt --manifest-path apps/desktop-nsh/Cargo.toml --all -- --check
cargo clippy --manifest-path apps/desktop-nsh/Cargo.toml --all-targets --locked -- -D warnings
cargo test --manifest-path apps/desktop-nsh/Cargo.toml --locked
python3 apps/desktop-nsh/lab/sbom_audit.py
python3 apps/desktop-nsh/lab/check-nsh-ui-conventions.py
```
