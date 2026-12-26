-- ADR 176 single-writer TurnSchedulerActor execution slot & drain-policy table.
-- Additive v11 extension: preserves v10/schema.sql (0 B diff) and v11/migration.sql (0 B diff).

CREATE TABLE worker_scheduler_slots(
    scope TEXT NOT NULL,
    target_kind TEXT NOT NULL CHECK(target_kind IN ('matter_run','standalone_worker','main_chat')),
    target_id TEXT NOT NULL,
    slot_phase TEXT NOT NULL DEFAULT 'idle' CHECK(slot_phase IN ('idle','preparing','streaming_or_tools','awaiting_approval','stopping','recovery_blocked')),
    active_turn_id TEXT,
    has_visible_text INTEGER NOT NULL DEFAULT 0 CHECK(has_visible_text IN (0,1)),
    drain_policy TEXT NOT NULL DEFAULT 'auto' CHECK(drain_policy IN ('auto','paused_after_stop','paused_after_failure')),
    pause_reason TEXT,
    owner_epoch TEXT,
    state_revision INTEGER NOT NULL DEFAULT 0 CHECK(state_revision>=0),
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(scope, target_kind, target_id)
) STRICT;

CREATE INDEX idx_scheduler_slots_owner ON worker_scheduler_slots(owner_epoch, slot_phase)
    WHERE slot_phase!='idle';
