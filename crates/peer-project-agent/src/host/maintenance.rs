use super::*;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct MaintenanceNeed {
    pub needs_run: bool,
    pub needs_model: bool,
}

impl NativeProjectHost {
    /// Scheduling hint only. Execution rechecks ownership, registration and policy.
    pub fn maintenance_preflight(
        &self,
        ws: &str,
        at: &str,
        heartbeat: Option<&mut peer_store::matter::v10::WorkspaceHeartbeat>,
    ) -> MaintenanceNeed {
        let Some(profile) = self.profiles.read(ws).filter(BotProfile::is_active) else {
            return MaintenanceNeed::default();
        };
        let Ok(paths) = self.registry.paths() else {
            return MaintenanceNeed::default();
        };
        let Some(path) = paths.get(ws) else {
            return MaintenanceNeed::default();
        };
        let bot = profile.registration_id.as_deref().unwrap_or_default();
        let matter = match heartbeat {
            Some(h) => h.needs_matter_maintenance(ws, bot),
            None => peer_store::matter::v10::WorkspaceHeartbeat::open(&self.data_home)
                .and_then(|mut h| h.needs_matter_maintenance(ws, bot)),
        }
        .unwrap_or(true);
        let (watch, agent) = self.watches.has_due_work(ws, at, 60_000);
        let digest = profile
            .extra
            .get("digestTime")
            .and_then(Value::as_str)
            .unwrap_or("09:00");
        let (memory, model) = self
            .memory_preflight(ws, Path::new(path), at, digest)
            .unwrap_or((true, false));
        let needs_run = watch
            || memory
            || matter
            || self.supervisor.has_classic_session(ws, |_| true)
            || !self
                .inbox
                .read_cursor_document(ws)
                .pending_deliveries
                .is_empty()
            || self.digests.pending(ws) > 0;
        MaintenanceNeed {
            needs_run,
            needs_model: agent || model,
        }
    }

    fn memory_preflight(
        &self,
        ws: &str,
        path: &Path,
        at: &str,
        digest: &str,
    ) -> Result<(bool, bool), ProjectError> {
        use crate::memory::{consolidate, policy::PolicyGate, purge};
        let home = &self.data_home;
        // Neither a legacy corpus nor published topics nor a governance queue.
        // Missing roots are common after cutover. Never initialize them on a tick.
        if !crate::memory::has_maintenance_sources(home, ws) {
            return Ok((false, false));
        }
        let policy = PolicyGate::preview(home, ws)?;
        let (curate, model) = self.memory_curator.due_work(&policy, at)?;
        let run = curate
            || purge::has_due_work(home, ws)?
            || (policy.allows_curation()
                && ((policy.allows_legacy_read()
                    && self.memory_maintenance.is_due(ws, path, at, digest))
                    || (!self.workspace_busy(ws)
                        && !self.inputs.has_pending(ws)
                        && consolidate::has_due_work(
                            home,
                            &policy,
                            parse_iso_ms(at).unwrap_or_default(),
                        )?)));
        Ok((run, model))
    }
}
