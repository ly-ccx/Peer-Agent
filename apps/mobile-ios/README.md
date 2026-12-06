# Peer Mobile · iOS

`PeerMobileApp` consumes the generated UniFFI Swift adapter and both arm64 slices of
`PeerMobileFFI.xcframework`. The app keeps the daemon as the source of execution,
approval, ledger and thread receipts. The Swift package owns presentation and iOS
interaction state. Rust owns encrypted sessions, revisions, the SQLite mirror and
the durable outbox.

## Build and test

Run `swift test` from `Packages/PeerMobileKit`. If a command-line Swift installation
does not load its bundled Testing macro plugin, pass it explicitly with
`swift test -Xswiftc -load-plugin-library -Xswiftc <path-to-libTestingMacros.dylib>`.

App, extension and package sources compile in Swift 6. The generated UniFFI 0.31
source compiles in its own Swift 5 language-mode target for compatibility with the
stricter Swift 6.4 transfer checks.

On an Xcode host with iOS SDKs, XcodeGen and Rust stable, install the
`aarch64-apple-ios` and `aarch64-apple-ios-sim` targets, run
`Scripts/build-ffi.sh` and `xcodegen generate`, then build the `PeerMobile` scheme.
The Mobile iOS workflow runs the same build on a real iPhone Simulator and exports
the test result bundle, build logs and PNG captures in Paper and Obsidian. Simulator
snapshots use isolated fixtures. Install and test on a signed physical device to
measure Secure Enclave, camera, APNs and actual remote Stop latency.

## Interaction and facts

| Flow | Fact owner | Controls and recovery |
| --- | --- | --- |
| Colleagues | Host-scoped Rust mirror | Choose one host or federation, open a conversation, and long-press to manage local pins. |
| Conversation | Rust mirror and durable outbox | Draft per conversation, withdraw pending sends, and reconcile dispatches by their original ID. The handoff sheet requires host preview and a receipt naming a new thread. |
| Approvals | Host decision and CAS receipt | Only eligible low and medium risk tickets offer standing grants. High-risk approval requires the complete slide and Secure Enclave biometric signature. A remote decision immediately moves the ticket to completed. |
| Hosts and engines | Pairing grant, host projection and ledger | Compare the six-digit fingerprint with the host before recording its grant. Present per-currency totals and subscription reference separately. |
| Push | Per-host notification key and authenticated Rust payload | The extension handles bounded ciphertext only and delivers a generic fallback on any error. The high-risk Rust variant contains no command body. |

The current #565 daemon accepts the Noise pairing handshake and then answers
every mobile request with `Denied`. It does not publish the synchronized facts
needed to render current runs, conversation engine bindings, approval command
details, questions, group membership or host process telemetry. The current
mobile FFI also has no Scheme B handoff RPC, remote device management, idle-process
release, or runtime/model fields on dispatch. The app leaves absent facts empty
and reports unavailable operations. Live end-to-end acceptance depends on the
corresponding host and FFI wiring. The standalone interaction tests use typed
fixture facts to exercise the screens and fail-closed paths.
