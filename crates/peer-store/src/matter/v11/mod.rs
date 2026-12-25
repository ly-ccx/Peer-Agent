//! ADR 175 `matters.sqlite` v11 incremental migration and unified worker delivery / queue storage.
//!
//! Invariants:
//! - `v10/schema.sql` remains 100% untouched (39,384 bytes).
//! - Upgrading an existing v10 database to v11 runs inside a single idempotent
//!   `BEGIN IMMEDIATE` transaction, preserves the `schema_migrations` row for
//!   `version = 10`, and inserts a verified `version = 11` row.
//! - Read-only WAL connections (`open_live_readonly`) support both `user_version = 10`
//!   and `user_version = 11`, while future schema versions (`>= 12`) are rejected.

pub mod delivery;
pub use delivery::*;

use super::v10::{Error, Result};
use rusqlite::{Connection, TransactionBehavior};
use sha2::{Digest, Sha256};

pub const V11_SCHEMA_VERSION: i64 = 11;
pub const V11_MIGRATION_SQL: &str = include_str!("migration.sql");

pub fn schema_signature(db: &Connection) -> Result<String> {
    let mut h = Sha256::new();
    let mut q = db.prepare(
        "SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY type, name",
    )?;
    for s in q.query_map([], |r| r.get::<_, String>(0))? {
        h.update(s?.as_bytes());
        h.update([0]);
    }
    Ok(format!("{:x}", h.finalize()))
}

pub fn v11_migration_checksum(v10_signature: &str, v11_signature: &str) -> String {
    let raw = format!("v10:{v10_signature}:v11:{v11_signature}");
    format!("{:x}", Sha256::digest(raw.as_bytes()))
}

pub fn has_v11_schema(db: &Connection) -> Result<bool> {
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    Ok(version >= V11_SCHEMA_VERSION)
}

/// Idempotently upgrade a verified v10 `matters.sqlite` database to v11 inside a
/// single `BEGIN IMMEDIATE` transaction. Returns `Ok(true)` if the migration ran
/// on this call, or `Ok(false)` if the database was already at v11.
pub fn ensure_migrated(db: &mut Connection) -> Result<bool> {
    let current: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current == V11_SCHEMA_VERSION {
        return Ok(false);
    }
    if current != 10 {
        return Err(Error::Version(current));
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let locked_version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if locked_version == V11_SCHEMA_VERSION {
        tx.commit()?;
        return Ok(false);
    }
    if locked_version != 10 {
        return Err(Error::Version(locked_version));
    }
    let v10_sig = schema_signature(&tx)?;
    tx.execute_batch(V11_MIGRATION_SQL)?;
    let v11_sig = schema_signature(&tx)?;
    let checksum = v11_migration_checksum(&v10_sig, &v11_sig);
    tx.execute(
        "INSERT INTO schema_migrations(version, checksum, applied_at) VALUES(11, ?1, CAST(round(unixepoch('subsec')*1000) AS INTEGER))",
        [checksum],
    )?;
    tx.execute_batch("PRAGMA main.user_version=11")?;
    tx.commit()?;
    Ok(true)
}
