# Peer Relay

The standalone server listens on loopback at port 7443. Deploy an HTTPS reverse proxy on the same machine with TLS 1.3 and WebSocket upgrade support for `/relay`. Provision the host using `PEER_RELAY_HOST_ID` and a 32-byte `PEER_RELAY_HOST_KEY_HEX` from the service's secret store. `PEER_RELAY_LISTEN` selects a different loopback listener. The library also supports registering multiple trusted host keys before serving.

The daemon authenticates its own sockets and route-control requests with the host key. It installs each route with a new monotonic generation and the routing token derived by the client core. A mobile device uses that token for its socket. The daemon retires bootstrap routes when pairing completes, is cancelled, or expires. A relay restart discards every route. The daemon can restore only currently admitted routes from its own authorization state.

An active socket forwards binary envelopes of at most 4,096 bytes with a two-frame queue per direction. Backpressure or transport failure closes the route's active socket pair so the endpoints can reconnect and resume. Revocation closes both endpoints and fences a stale authorize retry. The relay keeps routing state in memory. Tests use a real WebSocket server and capture both TCP directions while pairing, exchanging Noise frames and revoking a device.

## Pair a device with a self-hosted relay

1. Read the daemon's public `hostId` with `peer daemon devices --json`. Provision that ID and a random 32-byte host key on the relay using the bootstrap variables above.
2. In the daemon's data home, create `remote-access-relay.key` as an owner-only file (mode `0600` on Unix). Put the exact `wss://…/relay` URL on the first line and the same 64-character hex key on the second line. For a private CA, place its public DER certificate in `remote-access-relay-ca.der`. The daemon loads these files at startup and verifies TLS 1.3 before sending any credential.
3. Enable remote access and set `relayUrl` to that URL through the local configuration RPC. Use `peer daemon pair` to print the invitation, `peer daemon pair --pending` to view the host code, and `peer daemon pair --confirm <confirmation_id> <fingerprint>` after comparing both screens.

For a private direct TLS endpoint, reverse-proxy WebSocket upgrades from the configured HTTPS path to the daemon's loopback `directBindAddress` (default `127.0.0.1:7444`). The direct socket uses the bounded binary Peer Noise frames. LAN advertises `_peer-daemon._tcp.local.` with the `hostId` and WebSocket `path` TXT fields when LAN discovery is enabled.
