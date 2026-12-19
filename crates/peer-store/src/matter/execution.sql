CREATE TABLE IF NOT EXISTS matter_successors (
 scope TEXT NOT NULL, previous TEXT NOT NULL, operation TEXT NOT NULL,
 phase TEXT NOT NULL CHECK(phase IN ('prepared','stopping_old','activated')),
 successor TEXT, PRIMARY KEY(scope,previous), UNIQUE(scope,operation)
);
CREATE TABLE IF NOT EXISTS matter_dispatch_slots (
 scope TEXT NOT NULL, anchor_key TEXT NOT NULL, operation TEXT NOT NULL,
 fingerprint TEXT NOT NULL, run_id TEXT, receipt TEXT, PRIMARY KEY(scope,anchor_key), UNIQUE(scope,operation)
);
CREATE TABLE IF NOT EXISTS matter_reply_repairs (
 scope TEXT NOT NULL, turn_id TEXT NOT NULL, PRIMARY KEY(scope,turn_id)
);
CREATE TABLE IF NOT EXISTS matter_delivery_candidates (
 scope TEXT NOT NULL,run_id TEXT NOT NULL,epoch INTEGER NOT NULL,token INTEGER NOT NULL,
 kind TEXT NOT NULL,body TEXT NOT NULL,digest TEXT NOT NULL,PRIMARY KEY(scope,run_id,epoch,token,kind)
);
CREATE TABLE IF NOT EXISTS matter_contracts (
 scope TEXT NOT NULL,run_id TEXT NOT NULL,contract TEXT NOT NULL,digest TEXT NOT NULL,
 PRIMARY KEY(scope,run_id)
);
