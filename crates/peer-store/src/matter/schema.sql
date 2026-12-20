CREATE TABLE matter_numbers (
    scope TEXT PRIMARY KEY NOT NULL,
    last_number INTEGER NOT NULL CHECK(last_number > 0)
) STRICT;
CREATE TABLE matters (
    matter_id TEXT PRIMARY KEY NOT NULL,
    scope TEXT NOT NULL,
    number INTEGER NOT NULL CHECK(number > 0),
    document TEXT NOT NULL CHECK(json_valid(document)),
    title TEXT GENERATED ALWAYS AS (json_extract(document, '$.title')) NOT NULL,
    goal TEXT GENERATED ALWAYS AS (json_extract(document, '$.goal')) NOT NULL,
    constraints TEXT GENERATED ALWAYS AS (json_extract(document, '$.constraints')),
    done_means TEXT GENERATED ALWAYS AS (json_extract(document, '$.doneMeans')) NOT NULL,
    origin_kind TEXT GENERATED ALWAYS AS (json_extract(document, '$.origin.kind')) NOT NULL,
    origin_ref TEXT GENERATED ALWAYS AS (json_extract(document, '$.origin.ref')) NOT NULL,
    status TEXT GENERATED ALWAYS AS (json_extract(document, '$.status')) NOT NULL
        CHECK(status IN ('pending', 'in_progress', 'waiting', 'delivered', 'cancelled')),
    wait_reason TEXT GENERATED ALWAYS AS (json_extract(document, '$.waiting.reason')),
    wake_source_kind TEXT GENERATED ALWAYS AS (json_extract(document, '$.waiting.source.kind')),
    wake_source_ref TEXT GENERATED ALWAYS AS (json_extract(document, '$.waiting.source.ref')),
    needs_you INTEGER GENERATED ALWAYS AS (json_extract(document, '$.needsYou')) NOT NULL,
    decision TEXT GENERATED ALWAYS AS (json_extract(document, '$.needsYouDecision')),
    delivered_at TEXT GENERATED ALWAYS AS (json_extract(document, '$.delivery.deliveredAt')),
    delivery_summary TEXT GENERATED ALWAYS AS (json_extract(document, '$.delivery.summary')),
    delivery_commit TEXT GENERATED ALWAYS AS (json_extract(document, '$.delivery.commit')),
    delivery_artifacts TEXT GENERATED ALWAYS AS (json_extract(document, '$.delivery.artifacts')),
    delivery_history TEXT GENERATED ALWAYS AS (json_extract(document, '$.deliveryHistory')) NOT NULL,
    cancel_reason TEXT GENERATED ALWAYS AS (json_extract(document, '$.cancelReason')),
    cancel_settling INTEGER GENERATED ALWAYS AS (json_extract(document, '$.cancelSettling')) NOT NULL,
    revision INTEGER GENERATED ALWAYS AS (json_extract(document, '$.revision')) NOT NULL CHECK(revision > 0),
    brief_revision INTEGER GENERATED ALWAYS AS (json_extract(document, '$.briefRevision')) NOT NULL CHECK(brief_revision > 0),
    created_at TEXT GENERATED ALWAYS AS (json_extract(document, '$.createdAt')) NOT NULL,
    updated_at TEXT GENERATED ALWAYS AS (json_extract(document, '$.updatedAt')) NOT NULL,
    last_effective_change_at TEXT GENERATED ALWAYS AS (json_extract(document, '$.lastEffectiveChangeAt')) NOT NULL,
    activity_seq INTEGER NOT NULL DEFAULT 0,
    UNIQUE(scope, number),
    UNIQUE(scope, matter_id),
    CHECK((status = 'waiting' AND length(trim(wait_reason)) > 0
           AND length(trim(wake_source_kind)) > 0 AND length(trim(wake_source_ref)) > 0
           AND wait_reason IS NOT NULL AND wake_source_kind IS NOT NULL AND wake_source_ref IS NOT NULL)
           OR (status <> 'waiting' AND wait_reason IS NULL AND wake_source_kind IS NULL AND wake_source_ref IS NULL))
) STRICT;
CREATE INDEX matter_status ON matters(scope, status, last_effective_change_at DESC, number DESC);
CREATE INDEX matter_delivery ON matters(scope, delivered_at DESC, number DESC) WHERE status = 'delivered';
CREATE TABLE matter_session_owners (
    scope TEXT NOT NULL,
    session_id TEXT NOT NULL,
    matter_id TEXT NOT NULL,
    PRIMARY KEY(scope, session_id),
    UNIQUE(scope, session_id, matter_id),
    FOREIGN KEY(scope, matter_id) REFERENCES matters(scope, matter_id) ON DELETE CASCADE
) STRICT;
CREATE TABLE matter_runs (
    matter_id TEXT NOT NULL,
    scope TEXT NOT NULL,
    session_id TEXT NOT NULL,
    follow_up_epoch INTEGER NOT NULL CHECK(follow_up_epoch >= 0),
    document TEXT NOT NULL CHECK(json_valid(document)),
    supersedes_session_id TEXT GENERATED ALWAYS AS (json_extract(document, '$.supersedesSessionId')),
    role TEXT GENERATED ALWAYS AS (json_extract(document, '$.role')) NOT NULL,
    execution_mode TEXT GENERATED ALWAYS AS (json_extract(document, '$.executionMode')) NOT NULL
        CHECK(execution_mode IN ('write', 'read_only_review', 'read_only_research')),
    state TEXT GENERATED ALWAYS AS (json_extract(document, '$.state')) NOT NULL,
    started_at TEXT GENERATED ALWAYS AS (json_extract(document, '$.startedAt')),
    ended_at TEXT GENERATED ALWAYS AS (json_extract(document, '$.endedAt')),
    git_repo TEXT GENERATED ALWAYS AS (json_extract(document, '$.git.repo')),
    git_base_branch TEXT GENERATED ALWAYS AS (json_extract(document, '$.git.baseBranch')),
    git_base_sha TEXT GENERATED ALWAYS AS (json_extract(document, '$.git.baseSha')),
    git_task_branch TEXT GENERATED ALWAYS AS (json_extract(document, '$.git.taskBranch')),
    git_isolation TEXT GENERATED ALWAYS AS (json_extract(document, '$.git.isolation'))
        CHECK(git_isolation IN ('worktree', 'main_workspace', 'none')),
    PRIMARY KEY(matter_id, session_id, follow_up_epoch),
    FOREIGN KEY(scope, session_id, matter_id) REFERENCES matter_session_owners(scope, session_id, matter_id) ON DELETE CASCADE
) STRICT;
CREATE INDEX matter_active_runs ON matter_runs(matter_id, state);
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
CREATE TABLE matter_outbox (
    id INTEGER PRIMARY KEY,
    matter_id TEXT NOT NULL,
    activity_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending' CHECK(state IN ('pending', 'dispatched', 'settled', 'unknown')),
    payload_json TEXT NOT NULL CHECK(json_valid(payload_json)),
    UNIQUE(matter_id, activity_id, kind),
    FOREIGN KEY(matter_id, activity_id) REFERENCES matter_activities(matter_id, activity_id) ON DELETE CASCADE
) STRICT;
CREATE INDEX matter_outbox_state ON matter_outbox(state, id);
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
CREATE INDEX IF NOT EXISTS matter_active_clock ON matters(scope, needs_you, last_effective_change_at DESC, number DESC) WHERE status NOT IN ('delivered','cancelled');
