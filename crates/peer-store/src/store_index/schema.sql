BEGIN IMMEDIATE;
CREATE TABLE schema_meta(
 id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL CHECK(version=1),
 generation INTEGER NOT NULL CHECK(generation>0),
 state TEXT NOT NULL CHECK(state IN ('building','ready','degraded')));
INSERT INTO schema_meta VALUES(1,1,1,'building');
CREATE TABLE migration_markers(
 source_kind TEXT NOT NULL, relative_path TEXT NOT NULL, file_id TEXT NOT NULL,
 generation INTEGER NOT NULL, committed_offset INTEGER NOT NULL CHECK(committed_offset>=0),
 rows_seen INTEGER NOT NULL CHECK(rows_seen>=0), sha256 TEXT NOT NULL CHECK(length(sha256)=64),
 complete INTEGER NOT NULL CHECK(complete IN (0,1)),
 PRIMARY KEY(source_kind,relative_path,generation)) WITHOUT ROWID;
CREATE TABLE conversations_index(
 conversation_id TEXT PRIMARY KEY NOT NULL, workspace TEXT NOT NULL,
 updated_at INTEGER NOT NULL, active INTEGER NOT NULL CHECK(active IN (0,1)),
 revision INTEGER NOT NULL, deleted INTEGER NOT NULL CHECK(deleted IN (0,1)),
 payload TEXT NOT NULL CHECK(json_valid(payload)));
CREATE INDEX conv_recent ON conversations_index(workspace,deleted,updated_at DESC,conversation_id);
CREATE INDEX conv_active ON conversations_index(workspace,active,deleted,updated_at DESC,conversation_id);
CREATE TABLE goals_index(
 workspace TEXT NOT NULL, goal_id TEXT NOT NULL, revision INTEGER NOT NULL,
 status TEXT NOT NULL, updated_at INTEGER NOT NULL, payload TEXT NOT NULL CHECK(json_valid(payload)),
 PRIMARY KEY(workspace,goal_id)) WITHOUT ROWID;
CREATE UNIQUE INDEX goals_by_id ON goals_index(goal_id);
CREATE INDEX goals_recent ON goals_index(workspace,status,updated_at DESC,goal_id);
CREATE TABLE approvals_index(
 workspace TEXT NOT NULL, approval_id TEXT NOT NULL, revision INTEGER NOT NULL,
 status TEXT NOT NULL, updated_at INTEGER NOT NULL, payload TEXT NOT NULL CHECK(json_valid(payload)),
 PRIMARY KEY(workspace,approval_id)) WITHOUT ROWID;
CREATE INDEX approvals_pending ON approvals_index(workspace,status,updated_at,approval_id);
CREATE TABLE usage_dedup(
 conversation_id TEXT NOT NULL, turn_id TEXT NOT NULL, shard TEXT NOT NULL,
 byte_offset INTEGER NOT NULL CHECK(byte_offset>=0), sha256 TEXT NOT NULL CHECK(length(sha256)=64),
 PRIMARY KEY(conversation_id,turn_id)) WITHOUT ROWID;
CREATE TABLE conversation_usage_totals(
 conversation_id TEXT PRIMARY KEY NOT NULL, runtime_turn_count INTEGER NOT NULL CHECK(runtime_turn_count>=0),
 lifetime_usage TEXT NOT NULL CHECK(json_valid(lifetime_usage)), last_event_ms INTEGER NOT NULL);
CREATE TABLE conversation_segments(
 conversation_id TEXT NOT NULL REFERENCES conversations_index(conversation_id),
 segment INTEGER NOT NULL CHECK(segment>=0), relative_path TEXT NOT NULL UNIQUE,
 sealed INTEGER NOT NULL CHECK(sealed IN (0,1)), committed_bytes INTEGER NOT NULL CHECK(committed_bytes>=0),
 message_count INTEGER NOT NULL CHECK(message_count>=0), generation INTEGER NOT NULL,
 PRIMARY KEY(conversation_id,segment)) WITHOUT ROWID;
CREATE UNIQUE INDEX hot_segment ON conversation_segments(conversation_id) WHERE sealed=0;
CREATE TABLE conversation_tail_index(
 conversation_id TEXT NOT NULL, seq INTEGER NOT NULL CHECK(seq>0), segment INTEGER NOT NULL,
 message_id TEXT NOT NULL, kind TEXT NOT NULL, byte_offset INTEGER NOT NULL CHECK(byte_offset>=0),
 byte_len INTEGER NOT NULL CHECK(byte_len>0), sha256 TEXT NOT NULL CHECK(length(sha256)=64),
 PRIMARY KEY(conversation_id,seq),
 FOREIGN KEY(conversation_id,segment) REFERENCES conversation_segments(conversation_id,segment)) WITHOUT ROWID;
CREATE INDEX tail_kind ON conversation_tail_index(conversation_id,kind,seq DESC);
CREATE INDEX tail_id ON conversation_tail_index(conversation_id,message_id);
CREATE TABLE input_settlement(
 conversation_id TEXT NOT NULL, input_id TEXT NOT NULL, attempt_turn_id TEXT NOT NULL,
 terminal_seq INTEGER NOT NULL, outcome TEXT NOT NULL,
 PRIMARY KEY(conversation_id,input_id,attempt_turn_id),
 FOREIGN KEY(conversation_id,terminal_seq) REFERENCES conversation_tail_index(conversation_id,seq)) WITHOUT ROWID;
CREATE INDEX usage_position ON usage_dedup(shard,byte_offset DESC);
CREATE TABLE usage_cursor(
 shard TEXT PRIMARY KEY NOT NULL, file_id TEXT NOT NULL,
 next_offset INTEGER NOT NULL CHECK(next_offset>=0), boundary_sha256 TEXT NOT NULL CHECK(length(boundary_sha256)=64));
COMMIT;
