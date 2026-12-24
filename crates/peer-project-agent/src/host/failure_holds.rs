use super::*;

impl NativeProjectHost {
    pub(super) fn thread_hold_key<'a>(
        workspace: &'a str,
        main: &str,
        target: &str,
    ) -> std::borrow::Cow<'a, str> {
        if target == main {
            workspace.into()
        } else {
            format!("{workspace}/matter/{target}").into()
        }
    }

    pub fn failure_hold(&self, workspace_id: &str) -> Option<FailureHold> {
        self.failure_holds.lock().ok()?.get(workspace_id).cloned()
    }

    pub fn clear_workspace_failure_holds(&self, workspace_id: &str) {
        let matter_prefix = format!("{workspace_id}/matter/");
        if let Ok(mut holds) = self.failure_holds.lock() {
            holds.retain(|key, _| key != workspace_id && !key.starts_with(&matter_prefix));
        }
    }

    pub fn any_failure_trial_due(&self, workspace_id: &str, now_ms: i64) -> bool {
        let matter_prefix = format!("{workspace_id}/matter/");
        self.failure_holds.lock().is_ok_and(|holds| {
            holds.iter().any(|(key, hold)| {
                (key == workspace_id || key.starts_with(&matter_prefix))
                    && now_ms >= hold.hold_until_ms
            })
        })
    }

    pub fn clear_failure_hold(&self, workspace_id: &str) -> bool {
        self.failure_holds
            .lock()
            .is_ok_and(|mut holds| holds.remove(workspace_id).is_some())
    }

    pub(super) fn is_wake_held(&self, workspace_id: &str, now_ms: i64) -> bool {
        self.failure_hold(workspace_id)
            .is_some_and(|hold| now_ms < hold.hold_until_ms)
    }

    pub(super) fn begin_timed_failure_trial(&self, key: &str) -> bool {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let Ok(mut holds) = self.failure_holds.lock() else {
            return false;
        };
        let Some(hold) = holds
            .get_mut(key)
            .filter(|hold| now_ms >= hold.hold_until_ms)
        else {
            return false;
        };
        // A trial that fails before producing a new signal stays rate-limited.
        hold.hold_until_ms = now_ms.saturating_add(60_000);
        true
    }

    pub fn input_failure_hold(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
    ) -> Option<InputDeliveryBlocker> {
        if !thread.is_main() {
            return None;
        }
        let hold = self.failure_hold(workspace_id)?;
        let code = match hold.reason.as_str() {
            "usage_limit" => "MODEL_USAGE_LIMIT",
            "circuit_open" => "MODEL_CIRCUIT_OPEN",
            "auth_rejected" => "MODEL_AUTH_REJECTED",
            _ => return None,
        };
        let fg = foreground::Foreground::open(self, &self.profiles.read(workspace_id)?).ok()?;
        let count = fg
            .kernel
            .pending_foreground_count(workspace_id, &fg.bot, &fg.logical, None)
            .ok()?;
        if count == 0 {
            return None;
        }
        let mut blocker = InputDeliveryBlocker::new(
            InputDeliveryStage::Execution,
            code,
            u32::try_from(count).ok(),
        );
        blocker.updated_at = hold.updated_at;
        Some(blocker)
    }

    pub(super) fn record_failure_hold(
        &self,
        workspace_id: &str,
        outcome: &AgentTurnOutcome,
        now_ms: i64,
    ) {
        let Some(signal) = &outcome.failure_hold else {
            if !matches!(
                outcome.end,
                TurnEndKind::Failed { .. }
                    | TurnEndKind::CircuitOpen
                    | TurnEndKind::UserStopped
                    | TurnEndKind::Preempted
            ) {
                self.clear_failure_hold(workspace_id);
            }
            return;
        };
        let Ok(mut holds) = self.failure_holds.lock() else {
            return;
        };
        let (reason, last_error) = match signal {
            FailureHoldSignal::UsageLimit { last_error, .. } => {
                ("usage_limit", last_error.as_str())
            }
            FailureHoldSignal::CircuitOpen { .. } => ("circuit_open", "model_circuit_open"),
            FailureHoldSignal::AuthRejected => ("auth_rejected", "model_auth_rejected"),
        };
        let count = holds
            .get(workspace_id)
            .filter(|hold| hold.reason == reason)
            .map_or(1, |hold| hold.consecutive_holds.saturating_add(1));
        let hold_until_ms = match signal {
            FailureHoldSignal::UsageLimit {
                retry_after_seconds,
                ..
            } => {
                let fallback_seconds = 60_u64 << (count - 1).min(4);
                now_ms.saturating_add(
                    retry_after_seconds.unwrap_or(fallback_seconds).min(600) as i64 * 1000,
                )
            }
            FailureHoldSignal::CircuitOpen { open_until_ms } => {
                open_until_ms.unwrap_or_else(|| now_ms.saturating_add(crate::CIRCUIT_COOLDOWN_MS))
            }
            FailureHoldSignal::AuthRejected => i64::MAX,
        };
        holds.insert(
            workspace_id.to_owned(),
            FailureHold {
                reason: reason.to_owned(),
                hold_until_ms,
                consecutive_holds: count,
                last_error: last_error.to_owned(),
                updated_at: now_iso(),
            },
        );
    }

    /// A forced coordination escalation can settle even while model admission
    /// is held. Fresh user input retains the ordinary preemption priority.
    pub fn settle_held_coordination(
        &self,
        workspace: &str,
        parent: &str,
    ) -> Result<bool, ProjectError> {
        if matches!(
            self.inputs.pending_probe(workspace),
            crate::input_queue::PendingProbe::Pending { unread: 1.., .. }
        ) || !self.holds_lease(workspace)
        {
            return Ok(false);
        }
        let at = parse_iso_ms(&now_iso()).unwrap_or(0);
        let mut changed = false;
        for event in self.supervisor.prepare_coordination_wakes(workspace, at)? {
            let target = event["targetConversationId"].as_str().unwrap_or(parent);
            let events = std::slice::from_ref(&event);
            if event["kind"] == "worker_question" && event["payload"]["loopGuardTriggered"] == true
            {
                self.supervisor
                    .settle_coordination_wakes(workspace, target, events, false, false)?;
            } else if let Some(hold) =
                self.failure_hold(&Self::thread_hold_key(workspace, parent, target))
                && hold.hold_until_ms > at
            {
                self.supervisor.retry_coordination_wakes(
                    workspace,
                    target,
                    events,
                    Some(hold.reason.as_str()),
                )?;
            } else {
                continue;
            }
            changed = true;
        }
        Ok(changed)
    }
}
