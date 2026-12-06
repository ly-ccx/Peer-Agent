# Peer Android · RC.54 M4

The repository builds the Kotlin 2 / Compose app on Ubuntu in the Peer Android workflow. The workflow builds API 28 Rust libraries with cargo-ndk, generates Kotlin bindings, packages the standalone AAR, then runs the unit tests and eight Paper/Obsidian Roborazzi captures. The Debug APK includes both native ABIs.

The device uses its Android Keystore StrongBox identity for pairing. QR and pasted invitations pass into the same Noise exchange and display the six-digit transcript fingerprint. Confirm on both the phone and host. The app persists the grant under an Android Keystore wrapping key. A user can cancel the exchange, and an expired invitation requires a new code on the host. A StrongBox-capable Android 9+ device is required for a real pairing.

## Runtime boundary in this wave

- The transport and pairing path use the actual UniFFI/AAR with Android NSD, WebSocket, and the existing binary relay protocol.
- The daemon in #565 denies post-pairing business requests. The client displays the paired host and handles offline or denied operations without creating execution or approval receipts.
- The current FFI supplies read-only snapshots, a durable outbox, approval attestation/submission, Stop, and local push decryption. It does not supply typed engine/model state, thread handoff, process release, device revocation, question responses, or push subscription. The bridge exposes explicit unavailable results for these seams until the host supports them. Devices can still be revoked from the existing daemon CLI.
- Firebase needs deployment-specific Android resources. The direct service accepts an explicitly enabled host-provisioned route. Push delivery needs the upstream subscription and provisioned endpoints.
- Fixture data is limited to JVM tests. Mock approvals and handoff receipts exercise the rendering and interaction states.

## Verification

Run the workflow on a branch containing the Android project. With the AAR available at `app/libs/peer-mobile-ffi.aar`, the equivalent app tasks are:

```sh
./gradlew :app:testDebugUnitTest
./gradlew :app:recordRoborazziDebug
./gradlew :app:assembleDebug
```

CI supplies the Linux UniFFI library and the host JNA library for the authenticated push-decryption test. APK and snapshots are separate workflow artifacts. The screenshots review the specified four tabs with an isolated multi-host fixture. StrongBox, biometric hardware, OS IME, pairing latency and network handover require an installed build on a physical device.
