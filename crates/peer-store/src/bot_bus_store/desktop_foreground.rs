//! The device action gate is the only caller of these operations. An ordinary
//! BotBus reserve, force-release, expiry or startup sweep cannot clear this slot.

use super::{BotBusStore, LeaseRequest, Result, StoredLease};
use peer_protocol::bot_bus::{HostResourceKind, LeaseState};

impl BotBusStore {
    pub fn acquire_desktop_foreground(
        &self,
        holder: &str,
        run: &str,
        host: &str,
        now: i64,
        ttl_ms: u64,
    ) -> Result<Option<StoredLease>> {
        if holder.is_empty() || run.is_empty() || host.is_empty() || ttl_ms > 10_000 {
            return Err("LEASE_INVALID_WINDOW".into());
        }
        self.try_transaction(|tx| {
            let lease = tx.reserve_lease(&LeaseRequest {
                holder,
                run,
                resource: HostResourceKind::DesktopForeground,
                now,
                ttl_ms,
                host,
                approved: true,
                wait: false,
            })?;
            Ok(lease.map(|change| change.lease))
        })
    }

    pub fn check_desktop_foreground(&self, lease: &StoredLease, now: i64) -> Result<bool> {
        self.try_transaction(|tx| {
            Ok(tx.lease(&lease.id)?.is_some_and(|current| {
                same_lease(&current, lease)
                    && current.state == LeaseState::Active
                    && now < current.expires
            }))
        })
    }

    pub fn release_desktop_foreground_quiesced(&self, lease: &StoredLease, now: i64) -> Result<()> {
        self.try_transaction(|tx| {
            let current = tx.lease(&lease.id)?.ok_or("LEASE_NOT_FOUND")?;
            if !same_lease(&current, lease) {
                return Err("LEASE_NOT_OWNED".into());
            }
            if current.state == LeaseState::Released {
                return Ok(());
            }
            if current.state != LeaseState::Active {
                return Err("LEASE_NOT_ACTIVE".into());
            }
            tx.end_lease(current, "released", now)?;
            Ok(())
        })
    }
}

fn same_lease(current: &StoredLease, expected: &StoredLease) -> bool {
    current.resource == HostResourceKind::DesktopForeground
        && expected.resource == current.resource
        && expected.id == current.id
        && expected.token == current.token
        && expected.holder == current.holder
        && expected.run == current.run
        && expected.host == current.host
}
