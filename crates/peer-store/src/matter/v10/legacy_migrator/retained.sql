CREATE TABLE matter_numbers (
    scope TEXT PRIMARY KEY NOT NULL,
    last_number INTEGER NOT NULL CHECK(last_number > 0)
) STRICT;
CREATE TABLE matter_session_owners (
    scope TEXT NOT NULL,
    session_id TEXT NOT NULL,
    matter_id TEXT NOT NULL,
    PRIMARY KEY(scope, session_id),
    UNIQUE(scope, session_id, matter_id),
    FOREIGN KEY(scope, matter_id) REFERENCES matters(scope, matter_id) ON DELETE CASCADE
) STRICT;
CREATE TABLE matter_activities (
    activity_id TEXT PRIMARY KEY NOT NULL,
    matter_id TEXT NOT NULL REFERENCES matters(matter_id) ON DELETE CASCADE,
    seq INTEGER NOT NULL CHECK(seq > 0),
    kind TEXT NOT NULL CHECK(kind IN ('created', 'brief_updated', 'status_changed', 'comment',
        'decision_asked', 'decision_answered', 'run_dispatched', 'run_settled', 'delivered', 'reopened',
        'cancelled', 'session_claimed')),
    actor_kind TEXT NOT NULL CHECK(actor_kind IN ('user', 'main_bot', 'worker', 'host')),
    body TEXT NOT NULL,
    payload_json TEXT NOT NULL CHECK(json_valid(payload_json)),
    operation_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(matter_id, seq),
    UNIQUE(matter_id, activity_id)
) STRICT;
CREATE TABLE matter_idempotency (
    scope TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    matter_id TEXT NOT NULL,
    fingerprint BLOB NOT NULL CHECK(length(fingerprint) = 32),
    receipt_json TEXT NOT NULL CHECK(json_valid(receipt_json)),
    PRIMARY KEY(scope, operation_id)
) STRICT;
CREATE TABLE matter_memory_refs (
    matter_id TEXT NOT NULL REFERENCES matters(matter_id) ON DELETE CASCADE,
    memory_token BLOB NOT NULL,
    reference TEXT CHECK(reference IS NULL OR json_valid(reference)),
    PRIMARY KEY(matter_id, memory_token, reference)
);
CREATE UNIQUE INDEX matter_memory_tombstone ON matter_memory_refs(matter_id, memory_token)
    WHERE reference IS NULL;
CREATE TABLE matter_memory_erasures (
    memory_token BLOB PRIMARY KEY NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('pending','scrubbed','settled')),
    affected_count INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE IF NOT EXISTS matter_successors (
 scope TEXT NOT NULL, previous TEXT NOT NULL, operation TEXT NOT NULL,
 phase TEXT NOT NULL CHECK(phase IN ('prepared','stopping_old','activated')),
 successor TEXT, PRIMARY KEY(scope,previous), UNIQUE(scope,operation)
);
CREATE TABLE IF NOT EXISTS matter_dispatch_slots (
 scope TEXT NOT NULL, anchor_key TEXT NOT NULL, operation TEXT NOT NULL,
 fingerprint TEXT NOT NULL, run_id TEXT, receipt TEXT, PRIMARY KEY(scope,anchor_key), UNIQUE(scope,operation)
);
CREATE TABLE IF NOT EXISTS matter_delivery_candidates (
 scope TEXT NOT NULL,run_id TEXT NOT NULL,epoch INTEGER NOT NULL,token INTEGER NOT NULL,
 kind TEXT NOT NULL,body TEXT NOT NULL,digest TEXT NOT NULL,PRIMARY KEY(scope,run_id,epoch,token,kind)
);
CREATE INDEX idx_event_waits_scope_status_updated ON event_waits(scope,status,updated_at DESC);
CREATE INDEX settled_wait_clock ON event_waits(scope,updated_at DESC) WHERE status!='armed';
CREATE INDEX activity_clock ON matter_activities(created_at DESC,seq DESC,activity_id DESC);
