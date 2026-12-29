# Peer Desktop NSH (`apps/desktop-nsh`)

Pure-Rust native desktop shell for Peer Agent (`ADR 166` / `v0.2.0-rc.1`), built on
`longbridge/nsh 0.11.x` with `js` disabled (zero QuickJS, zero Chromium, zero Electron)
and connected directly in-process to `peer_core_rpc::LocalCoreClient`.

## Architecture

- **Independent Cargo workspace** (`exclude = ["apps/desktop-nsh"]` in root `Cargo.toml`) so
  `apps/desktop-nsh/Cargo.lock` stays isolated from the core 14-crate workspace lockfile while
  sharing `crates/peer-core-rpc` via path dependency.
- **Window Model v2**: Frameless `TitleBarOptions` (`height = 48pt`, `controls_offset = (16, 18)`,
  `controls = System`) and `QuitMode::Platform`.
- **Offline HTML/SVG Canvas Sandbox**: Ephemeral `incognito(true)`, empty navigation allowlist,
  128-bit CSPRNG CSP nonce per render, and `#[serde(deny_unknown_fields)]` message schema.

## Updating NSH

The desktop manifest accepts compatible updates from `0.11.1`. Refresh the NSH
family together and review `apps/desktop-nsh/Cargo.lock` before the locked build.

```bash
cargo update --manifest-path apps/desktop-nsh/Cargo.toml -p nsh-base -p nsh-core -p nsh-engine -p nsh-updater -p nsh-testing -p nsh-platform-macos -p nsh-platform-linux -p nsh-platform-windows
```

The `highlight` feature supplies the shared native Editor and TextView syntax
support. Review the embedded grammar and theme notices in
`assets/THIRD_PARTY_NOTICES.md` against the SBOM when the assets change.

## Verification Commands

```bash
cargo fmt --manifest-path apps/desktop-nsh/Cargo.toml --all -- --check
cargo clippy --manifest-path apps/desktop-nsh/Cargo.toml --all-targets --locked -- -D warnings
cargo test --manifest-path apps/desktop-nsh/Cargo.toml --locked
python3 apps/desktop-nsh/lab/sbom_audit.py
python3 apps/desktop-nsh/lab/check-nsh-ui-conventions.py
```
