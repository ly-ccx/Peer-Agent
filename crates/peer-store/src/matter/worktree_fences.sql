CREATE TABLE managed_worktrees (
    worktree_id TEXT PRIMARY KEY,
    scope TEXT NOT NULL,
    binding_key TEXT NOT NULL UNIQUE,
    plan_id TEXT,
    version INTEGER NOT NULL CHECK(version >= 1)
) STRICT;
CREATE TABLE worktree_refs (
    worktree_id TEXT NOT NULL REFERENCES managed_worktrees(worktree_id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK(kind IN ('pr','issue','url')),
    normalized_key TEXT NOT NULL,
    url TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY(worktree_id,normalized_key)
) STRICT;
CREATE TABLE worker_fences (
    scope TEXT NOT NULL,
    session_id TEXT NOT NULL,
    follow_up_epoch INTEGER NOT NULL CHECK(follow_up_epoch >= 0),
    attempt_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    worktree_id TEXT REFERENCES managed_worktrees(worktree_id),
    generation TEXT NOT NULL,
    fencing_token INTEGER NOT NULL DEFAULT 1 CHECK(fencing_token >= 1),
    disposition TEXT NOT NULL CHECK(disposition IN ('active','stopping','stopped','abandoned')),
    fenced INTEGER NOT NULL CHECK(fenced IN (0,1)),
    reason TEXT NOT NULL,
    proof_ref TEXT,
    version INTEGER NOT NULL CHECK(version >= 1),
    PRIMARY KEY(scope,session_id,follow_up_epoch,attempt_id)
) STRICT;
CREATE INDEX worker_fences_tree ON worker_fences(worktree_id,fenced);
CREATE INDEX worker_fences_run ON worker_fences(scope,run_id,generation);

-- Legacy lease writers share the same SQLite serialization point. A stale
-- attempt cannot reacquire a lease, even after successful reconciliation.
CREATE TRIGGER fenced_run_lease BEFORE INSERT ON matter_run_leases
WHEN EXISTS (
    SELECT 1 FROM worker_fences f JOIN matters m ON m.scope=f.scope
    WHERE m.matter_id=NEW.matter_id AND (f.run_id=NEW.run_id OR f.session_id=NEW.run_id)
    AND (f.fenced OR (f.disposition <> 'active' AND f.follow_up_epoch>=NEW.follow_up_epoch))
)
BEGIN SELECT RAISE(ABORT,'WORKTREE_FENCED'); END;
