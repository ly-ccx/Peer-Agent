# Peer Android · RC.54 M4

The repository builds the Kotlin 2 / Compose app on Ubuntu in the Peer Android workflow. The workflow builds API 28 Rust libraries with cargo-ndk, generates Kotlin bindings, packages the standalone AAR, then runs the unit tests and eight Paper/Obsidian Roborazzi captures. The Debug APK includes both native ABIs.

The device uses its Android Keystore StrongBox identity for pairing. QR and pasted invitations pass into the same Noise exchange and display the six-digit transcript fingerprint. Confirm on both the phone and host. The app persists the grant under an Android Keystore wrapping key. A user can cancel the exchange, and an expired invitation requires a new code on the host. A StrongBox-capable Android 9+ device is required for a real pairing.

## Connected beta

- The native bridge uses UniFFI for encrypted pairing, direct or relayed connections, and structured host sync.
- The daemon handles message dispatch, approval decisions, Stop, chat handoff, paired-device operations and idle engine process release. The client reports unavailable operations explicitly, including answering a remote question.
- Firebase needs deployment-specific configuration. Full per-thread offline sending and production FCM delivery remain pending.
- JVM fixtures exercise rendering and interaction states, including rejected approvals and handoffs.

## Verification

Run the workflow on a branch containing the Android project. With the AAR available at `app/libs/peer-mobile-ffi.aar`, the equivalent app tasks are:

```sh
./gradlew :app:testDebugUnitTest
./gradlew :app:recordRoborazziDebug
./gradlew :app:assembleDebug
```

CI supplies the Linux UniFFI library and the host JNA library for the authenticated push-decryption test. APK and snapshots are separate workflow artifacts. The screenshots review the specified four tabs with an isolated multi-host fixture. StrongBox, biometric hardware, OS IME, pairing latency and network handover require an installed build on a physical device.
