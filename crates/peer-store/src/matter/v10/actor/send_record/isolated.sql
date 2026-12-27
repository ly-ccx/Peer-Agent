-- Only installed by the fresh temporary fixture. No change to user_version or schema_migrations.
CREATE TABLE send_operation(
 scope TEXT NOT NULL, op TEXT NOT NULL, principal TEXT NOT NULL, registration TEXT NOT NULL,
 kind TEXT NOT NULL, target TEXT NOT NULL, method TEXT NOT NULL, request_digest TEXT NOT NULL,
 expected_revision INTEGER NOT NULL, authority TEXT NOT NULL, owner TEXT NOT NULL, generation INTEGER NOT NULL,
 PRIMARY KEY(scope,op)) STRICT;
CREATE TABLE send_content(
 delivery TEXT NOT NULL REFERENCES worker_deliveries(delivery_id), content_version INTEGER NOT NULL,
 body TEXT NOT NULL, attachments TEXT NOT NULL, digest TEXT NOT NULL,
 PRIMARY KEY(delivery,content_version)) STRICT;
CREATE TABLE send_member(
 scope TEXT NOT NULL, op TEXT NOT NULL, position INTEGER NOT NULL CHECK(position>=0),
 delivery TEXT NOT NULL, row_version INTEGER NOT NULL, content_version INTEGER NOT NULL,
 priority INTEGER NOT NULL, seq INTEGER NOT NULL,
 PRIMARY KEY(scope,op,position), UNIQUE(scope,op,delivery),
 FOREIGN KEY(scope,op) REFERENCES send_operation,
 FOREIGN KEY(delivery,content_version) REFERENCES send_content) STRICT;
CREATE TABLE send_stage(
 scope TEXT NOT NULL, op TEXT NOT NULL, stage INTEGER NOT NULL CHECK(stage>=0),
 delivery TEXT NOT NULL REFERENCES worker_deliveries(delivery_id), row_version INTEGER NOT NULL,
 status TEXT NOT NULL, mode TEXT, revision INTEGER NOT NULL CHECK(revision>0),
 queued INTEGER NOT NULL CHECK(queued BETWEEN 0 AND 4294967295), phase TEXT NOT NULL, policy TEXT NOT NULL,
 PRIMARY KEY(scope,op,stage), FOREIGN KEY(scope,op) REFERENCES send_operation) STRICT;
CREATE TABLE send_command(
 dispatch TEXT PRIMARY KEY, scope TEXT NOT NULL, op TEXT NOT NULL, attempt TEXT NOT NULL UNIQUE,
 receiver TEXT NOT NULL, turn TEXT NOT NULL, ticket TEXT NOT NULL, claim_version INTEGER NOT NULL,
 claim_owner TEXT NOT NULL, lease_until INTEGER NOT NULL, epoch INTEGER NOT NULL,
 consumed INTEGER NOT NULL DEFAULT 0 CHECK(consumed IN (0,1)), confirmation TEXT UNIQUE,
 UNIQUE(ticket,claim_version), UNIQUE(scope,op), FOREIGN KEY(scope,op) REFERENCES send_operation,
 CHECK(confirmation IS NULL OR consumed=1)) STRICT;
