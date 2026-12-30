//! Only these typed domain operations may be composed by other crates.
//! Text and proof inputs become owned before the worker sees them.
use super::*;
use event_waits::EventWait;
use v10::WorkerLaunch;
use worktree_fences::{Binding, Fence, ProtectedCheckout, WorkerKey};

macro_rules! operations {
    ($($op:ident ($($input:ident : &$owned:ty),* ; $($arg:ident : $ty:ty),*) -> $out:ty;)*) => {$(
        impl MatterQuery<$out> {
            pub fn $op($($input: &$owned,)* $($arg: $ty),*) -> Self {
                $(let $input = $input.to_owned();)*
                Self::new(move |r| r.$op($(&$input,)* $($arg),*))
            }
        }
    )*}
}

operations! {
    counts(;) -> (u64,u64);
    bot_wakes(;) -> Vec<Value>;
    armed_waits(; limit: usize) -> Vec<EventWait>;
    last_cancelled_run(id: &str; ) -> Option<String>;
    cited_gate_reply(id: &str, gate: &str, activity: &str; ) -> Option<String>;
    open_collaboration_events(id: &str;) -> Vec<Value>;
    require_never_dispatched(id: &str;) -> ();
    recent_activities(id: &str; limit:u32) -> Vec<Activity>;
    latest_matter_artifacts(id: &str; ) -> Vec<MatterArtifactRecord>;
    presentation_records(id: &str; ) -> Option<v10::MatterPresentationRecords>;
    live_runs_for_session(id: &str, session: &str; ) -> Vec<Value>;
    get_by_number(; number: u64) -> Value;
    execution_contract(run: &str; ) -> Option<Value>;
    runs(id: &str; offset: u32, limit: u32, live_only: bool) -> Vec<Value>;
    run(id: &str, session: &str; epoch: u64) -> Value;
    waiting_for(kind: &str, reference: &str; ) -> Vec<Value>;
    outbox(; limit: u32) -> Vec<OutboxIntent>;
    has_dispatch_intent(id: &str; ) -> bool;
    pending_handoffs(; ) -> Vec<Value>;
    open_matters(; ) -> Vec<Value>;
    staged_delivery(run: &str; epoch: u64, token: i64) -> Option<String>;
    reservation_cancelled_at(id: &str, run: &str; revision: u64) -> bool;
    matter_event(matter_id: &str, event_ref: &str; ) -> Option<MatterEventRow>;
    replay(operation: &str, request: &Value; ) -> Option<MatterCommit>;
    isolated_output(matter: &str, run: &str; epoch: u64) -> String;
    handoff_lease_fence(matter: &str, run: &str; ) -> Option<(i64, u64)>;
    worker_submission(matter: &str, run: &str; epoch: u64) -> Option<Value>;
    worker_dispatch_reserved(op: &str; ) -> bool;
    wait(id: &str; ) -> EventWait;
    recent_project_runs(; limit: u32) -> Vec<Value>;
    is_registered_parent(bot: &str, parent: &str; ) -> bool;
    active_review(plan: &str, verifier: &str; ) -> bool;
    matter_logical_parent(bot: &str, matter: &str; ) -> String;
    preflight_worker(bot: &str, matter: &str, plan: &str, session: &str; epoch: u64, attempt: u64) -> WorkerLaunch;
    historical_binding(plan: &str; ) -> Option<Binding>;
    binding(key: &str; ) -> Option<Binding>;
    worker_fence(k: &WorkerKey; ) -> Option<Fence>;
    has_unreconciled_fence(id: &str; ) -> bool;
    repair_receipt(session: &str, operation: &str, digest: &str; ) -> Option<Value>;
    protected_checkouts(; ) -> Vec<ProtectedCheckout>;
    binding_fenced(key: &str; ) -> bool;
    worktree_refs(id: &str; ) -> Vec<Value>;
    verify_worker_launch(proof: &WorkerLaunch; ) -> ();
    group_presence_facts(group_id: &str; ) -> MatterPresenceFacts;
}
impl MatterQuery<Vec<String>> {
    pub fn proved_worker_sessions() -> Self {
        Self::new(|r| r.pending_worker_sessions(None, true))
    }
}
impl MatterQuery<bool> {
    pub fn pending_work(at: &str) -> Self {
        let at = at.to_owned();
        Self::new(move |r| {
            Ok(!r.pending_worker_sessions(None, true)?.is_empty()
                || !r.pending_handoffs()?.is_empty()
                || !r.waiting_for("timer", &at)?.is_empty())
        })
    }
    pub fn historical_session(session: &str) -> Self {
        let session = session.to_owned();
        Self::new(move |r| {
            let Some(owner) = r.session_owner(&session)? else {
                return Ok(false);
            };
            r.is_historical_claim(&owner, &session)
        })
    }
    pub fn cancellation_pending(id: &str) -> Self {
        let id = id.to_owned();
        Self::new(move |r| {
            Ok(r.has_unreconciled_fence(&id)?
                || r.runs(&id, 0, 100, true)?.iter().any(|r| {
                    matches!(
                        r["state"].as_str(),
                        Some("running" | "waiting" | "unknown" | "stopping")
                    )
                }))
        })
    }
    pub fn unsettled(id: &str) -> Self {
        let id = id.to_owned();
        Self::new(move |r| {
            Ok(r.get(&id)?["cancelSettling"] == true || r.has_unsettled_execution(&id)?)
        })
    }
}
impl MatterQuery<Value> {
    pub fn session_document(id: &str, session: Option<&str>) -> Self {
        let id = id.to_owned();
        let session = session.map(str::to_owned);
        Self::new(move |r| {
            if let Some(session) = session
                && r.session_owner(&session)?.as_deref() != Some(&id)
            {
                return Err(E::NotFound);
            }
            r.get(&id)
        })
    }
}

pub type EventWindow = (Vec<MatterEventRow>, i64, Vec<MatterArtifactRecord>);
impl MatterQuery<EventWindow> {
    pub fn session_events(id: &str, session: &str, after: i64) -> Self {
        let id = id.to_owned();
        let session = session.to_owned();
        Self::new(move |r| {
            if r.session_owner(&session)?.as_deref() != Some(&id) {
                return Err(E::NotFound);
            }
            Ok((
                r.list_matter_events(&id, after, 100)?,
                r.latest_matter_event_seq(&id)?,
                r.latest_matter_artifacts(&id)?,
            ))
        })
    }
}
impl MatterQuery<(Vec<EventWait>, Vec<EventWait>)> {
    pub fn wait_window(start: &str, end: &str, tail: bool) -> Self {
        let start = start.to_owned();
        let end = end.to_owned();
        Self::new(move |r| {
            Ok((
                if tail { r.armed_waits(33)? } else { vec![] },
                r.settled_waits_in_window(&start, &end, 65)?,
            ))
        })
    }
}
impl MatterQuery<bool> {
    pub fn blocked_worker(id: &str, run: &str, epoch: u64) -> Self {
        let id = id.to_owned();
        let run = run.to_owned();
        Self::new(move |r| Ok(r.has_unreconciled_fence(&id)? || r.retired_worker(&run, epoch)?))
    }
}
impl MatterQuery<()> {
    pub fn check_plan(id: &str, session: &str, bindings: Vec<String>) -> Self {
        let id = id.to_owned();
        let session = session.to_owned();
        Self::new(move |r| {
            if (!id.is_empty() && r.has_unreconciled_fence(&id)?)
                || r.has_unreconciled_fence(&session)?
            {
                return Err(E::SessionOwned);
            }
            for key in bindings {
                if r.binding_fenced(&key)? {
                    return Err(E::SessionOwned);
                }
            }
            Ok(())
        })
    }
}
impl MatterQuery<bool> {
    pub fn live_slot(id: &str, session: &str, epoch: u64, run: &str) -> Self {
        let id = id.to_owned();
        let session = session.to_owned();
        let run = run.to_owned();
        Self::new(move |r| r.is_live_worker_slot(&id, &session, epoch, &run))
    }
}

impl MatterQuery<Vec<String>> {
    pub fn origin_groups(ids: std::collections::HashSet<String>) -> Self {
        Self::new(move |r| {
            let mut out = vec![];
            for id in ids {
                let doc = match r.get(&id) {
                    Ok(doc) => doc,
                    Err(E::NotFound) => continue,
                    Err(e) => return Err(e),
                };
                if let Some(group) = doc["originGroupChatId"].as_str() {
                    out.push(group.to_owned());
                }
            }
            Ok(out)
        })
    }
}

impl MatterQuery<Vec<Value>> {
    pub fn first_page(group: MatterGroup, limit: u32) -> Self {
        Self::new(move |r| r.list(group, None, limit))
    }
}
impl MatterQuery<Option<OutboxIntent>> {
    pub fn latest_dispatch_intent(id: &str) -> Self {
        let id = id.to_owned();
        Self::new(move |r| {
            let last = r.recent_activities(&id, 1)?.pop().ok_or(E::NotFound)?;
            r.dispatch_intent(
                &id,
                last.payload["reservationActivityId"]
                    .as_str()
                    .ok_or(E::Invalid)?,
            )
        })
    }
}

impl MatterQuery<Option<(String, i64)>> {
    pub fn turn_completion(bot: &str) -> Self {
        let bot = bot.to_owned();
        Self::new(move |r| {
            // Match bot_presence_facts on a damaged private record: never
            // announce a completion. Keep operational read errors distinct.
            match r.bot_turn_presence(&bot) {
                Ok(v) => Ok(v.2),
                Err(v10::Error::DigestConflict) => Ok(None),
                Err(e) if e.is_busy() => Err(E::Busy),
                Err(_) => Err(E::Unavailable),
            }
        })
    }
}
