# Mobile client core

This crate implements Peer's mobile pairing, authenticated transport, offline projection and remote-request contracts. The daemon remains the authority for execution, approval CAS, accounting and synchronization events. The mobile mirror owns a read projection and an outbox.

## Pairing and routes

1. The daemon loads an Ed25519 signing key and a separate X25519 Noise key from its credential store. One registry owns pairing and device admission for that host. An unconsumed QR lasts five minutes and is discarded on daemon restart.
2. Both ends complete Noise IKpsk2 and derive the six-digit fingerprint from the final handshake transcript. Each side requires local confirmation for an initial pairing. The device then proves possession of its identity key inside the authenticated channel. A reconnect uses the same device grant, a fresh Noise handshake and a fresh signature.
3. The client explicitly exports its device credential to platform-protected storage. The daemon stores its grant database in the daemon's private data directory. If transmission of the first grant receipt is interrupted after the host commits, the host can revoke that incomplete enrollment and issue a fresh QR.
4. Platform adapters implement `HostConnector` and `FrameTransport`. A relay path uses the bootstrap `RelayAccess` from the QR, then switches to the independently derived device route. Relay frames carry raw Noise messages. Direct paths use `HandshakeRequest` to identify the initial offer or grant. Network changes call `HostConnectionPool::refresh`, which selects the highest priority authenticated path, syncs by the committed cursor and drains the pending outbox.
5. A host consumes `HostSession::revocation` alongside its connection loop. `revoke_device_and_routes` persists local revocation before asking the daemon adapter to retire relay and push routes. If the route service is temporarily unreachable, the daemon can retry retirement without reopening local authorization. Host sessions recheck the durable authorization at the transport and approval boundaries.

## Transactions and native adapters

- The host supplies contiguous, one-based event sequences for each authenticated host. A gap rolls back the entire receive batch. The host resumes from `last_seen_seq`. The mirror publishes a process-local snapshot revision after commit.
- The outbox commits a dispatch identity before the first transport write. After an interrupted send, the client reconciles that identity with the host. A host must affirm non-admission before the client requeues an unknown dispatch.
- The native hardware adapter exposes a device identity key and an independent, user-presence-gated approval key. P-256 uses an uncompressed SEC1 public key and a DER ECDSA/SHA-256 signature. The app owns Secure Enclave or StrongBox key creation and access controls. The high-risk approval signature binds the host, grant, device, ticket and parameter hash. The daemon supplies its authoritative ticket and applies the decision through its existing CAS and permission path.
- The app can await the next `watch_snapshot` revision through the generated Swift or Kotlin binding. A revision is scoped to the open handle. Notification services can use `decrypt_push_envelope_ffi` with the device's push key and a transport-bounded envelope without opening the database.
