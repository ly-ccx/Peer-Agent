CREATE TABLE event_waits (
    wait_id TEXT PRIMARY KEY NOT NULL CHECK(length(wait_id)>0),
    scope TEXT NOT NULL CHECK(length(scope)>0),
    bot_id TEXT NOT NULL CHECK(bot_id=scope),
    matter_id TEXT,
    conversation_id TEXT,
    kind TEXT NOT NULL CHECK(kind IN ('pr','workflow_run','webhook','process_exit','timer_once')),
    once INTEGER NOT NULL DEFAULT 1 CHECK(once=1),
    filter_json TEXT NOT NULL CHECK(json_valid(filter_json) AND json_type(filter_json)='object'),
    source_id TEXT NOT NULL CHECK(length(source_id)>0),
    cursor_json TEXT NOT NULL CHECK(json_valid(cursor_json)),
    deadline_at TEXT,
    deadline_at_ms INTEGER,
    status TEXT NOT NULL CHECK(status IN ('armed','fired','expired','cancelled','failed')),
    outcome_json TEXT CHECK(outcome_json IS NULL OR json_valid(outcome_json)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(version BETWEEN 1 AND 9007199254740991),
    FOREIGN KEY(scope,matter_id) REFERENCES matters(scope,matter_id) ON DELETE CASCADE,
    CHECK(matter_id IS NOT NULL OR (conversation_id IS NOT NULL AND length(conversation_id)>0)),
    CHECK((deadline_at IS NULL)=(deadline_at_ms IS NULL)),
    CHECK(kind<>'timer_once' OR (deadline_at_ms IS NOT NULL AND filter_json='{}'))
) STRICT;
CREATE INDEX wait_due ON event_waits(status,deadline_at_ms);
CREATE INDEX wait_matter ON event_waits(scope,matter_id,status);
CREATE INDEX wait_source ON event_waits(source_id,status);
CREATE TABLE wait_deliveries (
    source_id TEXT NOT NULL,
    delivery_id TEXT NOT NULL,
    body_digest TEXT NOT NULL CHECK(length(body_digest)=64),
    received_at_ms INTEGER NOT NULL,
    PRIMARY KEY(source_id,delivery_id),
    UNIQUE(source_id,body_digest)
) STRICT;
CREATE TABLE bot_wait_outbox (
    wait_id TEXT PRIMARY KEY NOT NULL REFERENCES event_waits(wait_id) ON DELETE CASCADE,
    scope TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    event_id TEXT NOT NULL UNIQUE,
    state TEXT NOT NULL CHECK(state IN ('pending','dispatched','settled','unknown','suppressed')),
    payload_json TEXT NOT NULL CHECK(json_valid(payload_json))
) STRICT;
CREATE INDEX bot_wait_pending ON bot_wait_outbox(scope,state);
