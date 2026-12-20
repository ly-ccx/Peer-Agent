CREATE TABLE bus_messages (
    id TEXT PRIMARY KEY,
    issuer TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    correlation TEXT NOT NULL,
    created INTEGER NOT NULL,
    packet BLOB NOT NULL CHECK(length(packet) <= 65536),
    broadcast_context BLOB CHECK(length(broadcast_context) <= 65536)
);
CREATE INDEX message_replay ON bus_messages(issuer,idempotency_key,created DESC);
CREATE INDEX message_retention ON bus_messages(created);
CREATE TABLE bus_deliveries (
    id TEXT PRIMARY KEY,
    message TEXT NOT NULL REFERENCES bus_messages,
    recipient TEXT NOT NULL,
    topic TEXT,
    correlation TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('pending','delivering','awaiting_async_reply','completed','expired','dead_letter')),
    can_wake INTEGER NOT NULL,
    priority INTEGER NOT NULL,
    ready INTEGER NOT NULL,
    expires INTEGER NOT NULL,
    deadline INTEGER,
    attempt INTEGER NOT NULL CHECK(attempt BETWEEN 1 AND 3),
    coalesced INTEGER NOT NULL CHECK(coalesced >= 1),
    envelope BLOB NOT NULL CHECK(length(envelope) <= 65536),
    conversation TEXT,
    receipt BLOB CHECK(length(receipt) <= 16384),
    UNIQUE(message,recipient)
);
CREATE INDEX delivery_wake_ready ON bus_deliveries(recipient,ready) WHERE state='pending' AND can_wake=1;
CREATE INDEX delivery_inbox ON bus_deliveries(recipient,expires,state)
    WHERE state IN ('pending','delivering','awaiting_async_reply');
CREATE INDEX delivery_merge ON bus_deliveries(topic,correlation,recipient,ready) WHERE state='pending';
CREATE INDEX delivery_expiry ON bus_deliveries(state,expires);
CREATE TABLE bus_fencing_seq (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), token INTEGER NOT NULL CHECK(token>=0)
);
INSERT INTO bus_fencing_seq VALUES(1,0);
CREATE TABLE host_leases (
    id TEXT PRIMARY KEY, resource TEXT NOT NULL, holder TEXT NOT NULL, run TEXT NOT NULL,
    token INTEGER NOT NULL UNIQUE CHECK(token>0),
    state TEXT NOT NULL CHECK(state IN ('draining','active','released','expired','drain_timed_out')),
    created INTEGER NOT NULL, drain_until INTEGER NOT NULL, expires INTEGER NOT NULL,
    holder_host TEXT NOT NULL, heartbeat INTEGER NOT NULL
);
CREATE UNIQUE INDEX lease_reservation ON host_leases(resource) WHERE state IN ('draining','active');
CREATE TABLE lease_recipients (
    lease TEXT NOT NULL REFERENCES host_leases ON DELETE CASCADE,
    bot TEXT NOT NULL, cleared INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(lease,bot)
);
CREATE TABLE lease_waiters (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, resource TEXT NOT NULL, holder TEXT NOT NULL,
    run TEXT NOT NULL, host TEXT NOT NULL, ttl INTEGER NOT NULL, UNIQUE(resource,holder,run)
);
CREATE TABLE bus_audit_log (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, kind TEXT NOT NULL,
    subject TEXT NOT NULL, bot TEXT NOT NULL
);
CREATE INDEX audit_retention ON bus_audit_log(at);
CREATE TABLE bus_mutes (bot TEXT PRIMARY KEY);
PRAGMA user_version=2;
CREATE TABLE worker_registrations (
    id TEXT PRIMARY KEY, bot TEXT NOT NULL, session TEXT NOT NULL, title TEXT NOT NULL,
    resource_tags TEXT NOT NULL, started INTEGER NOT NULL, host TEXT NOT NULL
);
CREATE INDEX workers_by_bot ON worker_registrations(bot);
CREATE TABLE bus_rates (bot TEXT NOT NULL, bucket TEXT NOT NULL, tokens REAL NOT NULL, at INTEGER NOT NULL, PRIMARY KEY(bot,bucket));
CREATE TABLE bus_routes (issuer TEXT NOT NULL, recipient TEXT NOT NULL, correlation TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX route_window ON bus_routes(correlation,issuer,recipient,at);
CREATE INDEX route_cleanup ON bus_routes(at);
CREATE INDEX IF NOT EXISTS audit_bot_at ON bus_audit_log(bot,at DESC,seq DESC);
CREATE INDEX IF NOT EXISTS message_bot_at ON bus_messages(issuer,created DESC);
CREATE INDEX IF NOT EXISTS delivery_recipient ON bus_deliveries(recipient,message);
