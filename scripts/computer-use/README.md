# ADR 157 private macOS helper

The Peer workspace builds the pure Rust client and control plane. It has no Cua dependency. Build the independent candidate on native macOS arm64 with Cargo, Python 3.9 or newer, and the macOS SDK.

```sh
python3 scripts/computer-use/build-macos-arm64.py --output /tmp/peer-cua-arm64
```

The build checks the source archive and upstream Cargo.lock against `cua-driver.lock.json`, selects the SDK with default features disabled, and records the resolved normal/build license graph and actual native links. A local copy of the pinned source can be supplied with `--archive`. The output contains a private executable, the upstream MIT notice, and build and dependency receipts. The SDK graph includes MPL-2.0 dependencies. Release packaging needs a separate notices, signing, and notarization review. The local receipt marks the executable ineligible for production.

| Candidate operation | macOS arm64 | Other platforms |
| --- | --- | --- |
| Private stdio handshake and shutdown | Available to the verified host adapter | Synthetic fixtures |
| Non-prompting TCC preflight after explicit host request | Available on the actual helper process | Synthetic fixtures |
| Native tree, window capture, semantic or pixel input, foreground activation | Closed pending audited OS primitives and real interactivity verification | Synthetic fixtures |
| Browser, Electron, and WebView | Control plane requires the existing Browser Provider and CDP gate | Same control plane |

The private protocol has typed `hello`, `preflight`, and `stop` requests. It launches no upstream runtime and exposes no generic tool dispatch. The native adapter reports every desktop action unsupported. Core host integration still needs to provide the real PermissionGrant, lease and journal stores, publisher verification, CDP registration, Surface classification, and model encoders. The fixture status and the preflight result grant no production capability.

To exercise the actual built helper through Peer’s client, run the scoped CU09 test with its absolute path. This is a local synthetic-signature fixture and does not exercise signed Desktop packaging.

```sh
PEER_CU_TEST_HELPER=/tmp/peer-cua-arm64/peer-computer-use-helper \
  cargo test --locked -p peer-computer-use --test red_team_cu01_cu12 cu09 -- --nocapture
```
