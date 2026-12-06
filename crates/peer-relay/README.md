# Peer Relay

The standalone server listens on loopback at port 7443. Deploy an HTTPS reverse proxy on the same machine with TLS 1.3 and WebSocket upgrade support for `/relay`. Provision the host using `PEER_RELAY_HOST_ID` and a 32-byte `PEER_RELAY_HOST_KEY_HEX` from the service's secret store. `PEER_RELAY_LISTEN` selects a different loopback listener. The library also supports registering multiple trusted host keys before serving.

The daemon authenticates its own sockets and route-control requests with the host key. It installs each route with a new monotonic generation and the routing token derived by the client core. A mobile device uses that token for its socket. The daemon retires bootstrap routes when pairing completes, is cancelled, or expires. A relay restart discards every route. The daemon can restore only currently admitted routes from its own authorization state.

An active socket forwards binary envelopes of at most 4,096 bytes with a two-frame queue per direction. Backpressure or transport failure closes the route's active socket pair so the endpoints can reconnect and resume. Revocation closes both endpoints and fences a stale authorize retry. The relay keeps routing state in memory. Tests use a real WebSocket server and capture both TCP directions while pairing, exchanging Noise frames and revoking a device.
