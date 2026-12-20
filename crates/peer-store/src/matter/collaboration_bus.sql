CREATE TABLE matter_events (
    matter_id TEXT NOT NULL REFERENCES matters(matter_id) ON DELETE CASCADE,
    seq INTEGER NOT NULL CHECK(seq >= 1),
    event_id TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL CHECK(kind IN (
        'run_started','progress','question','reply','needs_you',
        'owner_reply','submission','revision_request','handoff_run','resolution'
    )),
    author_role TEXT NOT NULL CHECK(author_role IN ('parent_bot','worker','owner','host')),
    author_id TEXT NOT NULL,
    run_id TEXT,
    reply_to_event_id TEXT,
    blocking INTEGER NOT NULL DEFAULT 0 CHECK(blocking IN (0,1)),
    body TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(payload_json)),
    artifact_path TEXT,
    artifact_sha256 TEXT,
    created_at TEXT NOT NULL,
    PRIMARY KEY (matter_id, seq)
) STRICT;
CREATE INDEX idx_matter_events_reply ON matter_events(matter_id, reply_to_event_id);

CREATE TABLE matter_artifacts (
    matter_id TEXT NOT NULL REFERENCES matters(matter_id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    run_id TEXT NOT NULL DEFAULT '',
    version INTEGER NOT NULL,
    relative_path TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    bytes INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (matter_id, kind, run_id, version)
) STRICT;

CREATE TABLE matter_run_leases (
    run_id TEXT PRIMARY KEY,
    matter_id TEXT NOT NULL,
    fencing_token INTEGER NOT NULL,
    heartbeat_at_ms INTEGER NOT NULL,
    ttl_ms INTEGER NOT NULL DEFAULT 60000,
    state TEXT NOT NULL CHECK(state IN ('active','released','expired')),
    updated_at TEXT NOT NULL
) STRICT;
