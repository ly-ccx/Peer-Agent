CREATE TABLE decision_gates (
    gate_id TEXT PRIMARY KEY NOT NULL CHECK(length(gate_id)>0),
    scope TEXT NOT NULL,
    matter_id TEXT NOT NULL,
    expected_matter_version INTEGER NOT NULL CHECK(expected_matter_version BETWEEN 1 AND 9007199254740991),
    context_md TEXT NOT NULL CHECK(length(CAST(context_md AS BLOB))<=4096),
    questions_json TEXT NOT NULL CHECK(json_valid(questions_json) AND json_type(questions_json)='array' AND json_array_length(questions_json) BETWEEN 1 AND 8),
    status TEXT NOT NULL CHECK(status IN ('open','answered','superseded','cancelled')),
    answers_json TEXT CHECK(answers_json IS NULL OR (json_valid(answers_json) AND json_type(answers_json)='array')),
    created_by_run_id TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(version BETWEEN 1 AND 9007199254740991),
    CHECK((status='answered')=(answers_json IS NOT NULL)),
    FOREIGN KEY(scope,matter_id) REFERENCES matters(scope,matter_id) ON DELETE CASCADE
) STRICT;
CREATE UNIQUE INDEX decision_one_open ON decision_gates(scope,matter_id) WHERE status='open';
CREATE INDEX decision_history ON decision_gates(scope,matter_id,created_at);

CREATE TABLE matter_orphan_epochs (
    scope TEXT NOT NULL,
    matter_id TEXT NOT NULL,
    epoch INTEGER NOT NULL CHECK(epoch BETWEEN 1 AND 9007199254740991),
    activity_at_ms INTEGER NOT NULL,
    due_at_ms INTEGER NOT NULL CHECK(due_at_ms>=activity_at_ms),
    fired_revision INTEGER CHECK(fired_revision BETWEEN 1 AND 9007199254740991),
    state TEXT NOT NULL CHECK(state IN ('pending','paused','fired','closed')),
    CHECK(state='closed' OR (state='fired')=(fired_revision IS NOT NULL)),
    PRIMARY KEY(scope,matter_id,epoch),
    FOREIGN KEY(scope,matter_id) REFERENCES matters(scope,matter_id) ON DELETE CASCADE
) STRICT;
CREATE UNIQUE INDEX orphan_one_current ON matter_orphan_epochs(scope,matter_id) WHERE state<>'closed';
CREATE UNIQUE INDEX orphan_fired_revision ON matter_orphan_epochs(scope,matter_id,fired_revision) WHERE fired_revision IS NOT NULL;
CREATE INDEX orphan_due ON matter_orphan_epochs(state,due_at_ms);
