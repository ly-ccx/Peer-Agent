ALTER TABLE matter_activities ADD COLUMN projection_kind TEXT;

CREATE TABLE matter_activity_admissions (
    matter_id TEXT NOT NULL REFERENCES matters(matter_id) ON DELETE CASCADE,
    stream TEXT NOT NULL,
    ordinal INTEGER NOT NULL CHECK(ordinal > 0),
    source_id TEXT NOT NULL,
    source_revision TEXT NOT NULL,
    activity_id TEXT NOT NULL REFERENCES matter_activities(activity_id) ON DELETE CASCADE,
    PRIMARY KEY(matter_id, stream, ordinal),
    UNIQUE(matter_id, stream, source_id, source_revision)
) STRICT;
