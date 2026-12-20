CREATE TABLE IF NOT EXISTS vault_rules (
  id TEXT PRIMARY KEY NOT NULL,
  bot_id TEXT,
  capability TEXT NOT NULL,
  revision INTEGER NOT NULL,
  revoked INTEGER NOT NULL,
  document TEXT NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS vault_rule_lookup ON vault_rules(capability, bot_id, revoked);
CREATE TABLE IF NOT EXISTS vault_rule_events (
  sequence INTEGER PRIMARY KEY,
  rule_id TEXT NOT NULL,
  event TEXT NOT NULL,
  at TEXT NOT NULL,
  document TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS vault_rule_matches (
  rule_id TEXT NOT NULL,
  call_id TEXT NOT NULL,
  PRIMARY KEY(rule_id, call_id)
) STRICT;
CREATE TABLE IF NOT EXISTS vault_rule_operations (
  operation_id TEXT PRIMARY KEY NOT NULL,
  fingerprint TEXT NOT NULL,
  receipt TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS vault_approval_intents (
  operation_id TEXT PRIMARY KEY NOT NULL,
  approval_id TEXT UNIQUE NOT NULL,
  binding TEXT NOT NULL,
  rule TEXT NOT NULL
) STRICT;
