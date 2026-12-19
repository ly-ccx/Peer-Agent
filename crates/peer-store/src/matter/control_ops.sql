CREATE TABLE control_operations (
    scope TEXT NOT NULL,
    principal TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    method TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('pending','committed','unknown')),
    subject_id TEXT,
    receipt_json TEXT CHECK(receipt_json IS NULL OR json_valid(receipt_json)),
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY(scope, principal, operation_id),
    CHECK((state='committed') = (receipt_json IS NOT NULL))
) STRICT;
