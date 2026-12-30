//! The route stays mounted across worker updates. The header and controls
//! must describe the same run, including when the next epoch reuses a session.
use super::*;
use crate::rpc::worker_conversation::RunKey;
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::ui::matter) struct Status {
    pub capsule: (StatusTone, &'static str),
    pub settled_for_followup: bool,
    pub can_stop: bool,
    pub stopping: bool,
    pub interrupted: bool,
    pub stop_outcome: Option<&'static str>,
}

impl Status {
    pub fn is_active(self) -> bool {
        self.can_stop || self.stopping
    }
}

fn project(run: &MatterRunItem, terminal: bool) -> Status {
    let active = run.is_active() && !terminal;
    let stopping = active && run.is_stopping();
    let capsule = if terminal && run.is_active() {
        (StatusTone::Idle, "执行记录")
    } else {
        run_status_capsule(run, active)
    };
    let capsule = match capsule {
        (StatusTone::Success, _) if !terminal && run.state == "settled" => {
            (StatusTone::Success, "本轮已结束")
        }
        other => other,
    };
    Status {
        capsule,
        settled_for_followup: cfg!(all(
            feature = "local-daily",
            target_os = "macos",
            not(feature = "local-acceptance")
        )) && !terminal
            && run.state == "settled",
        can_stop: active && !stopping,
        stopping,
        interrupted: run.stop_outcome() == Some("interrupted"),
        stop_outcome: run.stop_outcome(),
    }
}

fn from_detail(
    detail: Option<&MatterDetailSnapshot>,
    mid: &str,
    rid: &str,
    key: &RunKey,
) -> Status {
    if let Some(d) = detail
        && d.workspace_id == key.ws
        && d.matter_id == mid
    {
        if let Some(r) = d.runs.iter().find(|r| {
            r.run_id == rid && r.session_id == key.session && r.follow_up_epoch == key.epoch
        }) {
            let mut status = project(r, d.is_terminal());
            status.settled_for_followup &= !d.runs.iter().any(|other| {
                other.session_id == key.session
                    && other.run_id != rid
                    && other.follow_up_epoch >= key.epoch
            });
            return status;
        }
        // A compact snapshot can retain a terminal summary only. Never use
        // that fallback to enable a stop or to override a newer run epoch.
        if !d.runs.iter().any(|r| r.run_id == rid)
            && let Some(summary) = d.worker_runs.iter().find(|w| {
                w.run_id == rid && w.session_id == key.session && w.follow_up_epoch == key.epoch
            })
        {
            let ended = MatterRunItem {
                state: summary.status.clone(),
                host_status: summary.host_status.clone(),
                ..Default::default()
            };
            if ended.stop_outcome().is_some() {
                return project(&ended, true);
            }
        }
    }
    Status {
        capsule: (StatusTone::Idle, "执行记录"),
        settled_for_followup: false,
        can_stop: false,
        stopping: false,
        interrupted: false,
        stop_outcome: None,
    }
}

pub(in crate::ui::matter) fn observe(
    detail: &MatterDetailSnapshot,
    run: &MatterRunItem,
    session: Signal<Value>,
    updates: Option<Signal<Option<MatterDetailSnapshot>>>,
) -> Memo<Status> {
    let mid = detail.matter_id.clone();
    let key = run.review_key(&detail.workspace_id);
    let terminal = detail.is_terminal();
    let initial = project(run, terminal);
    let original = run.clone();
    computed(move || {
        if let Some(updates) = updates {
            return updates.with(|d| from_detail(d.as_ref(), &mid, &original.run_id, &key));
        }
        // A detached view may have only session updates. A stale session
        // must never reactivate an ended run or apply a different epoch.
        if original.is_active()
            && !terminal
            && let Ok(s) =
                serde_json::from_value::<peer_contract::responses::WorkerSessionView>(session.get())
            && key.verified_session(&s).is_some()
            && let Some(state) = s.status
        {
            let mut current = original.clone();
            current.state = state.clone();
            current.host_status = Some(state);
            return project(&current, false);
        }
        initial
    })
}

#[cfg(test)]
#[test]
fn mounted_stop_is_bound_to_one_run_session_and_epoch() {
    let mut d = MatterDetailSnapshot {
        workspace_id: "w".into(),
        matter_id: "m".into(),
        runs: vec![MatterRunItem {
            session_id: "s".into(),
            run_id: "r".into(),
            follow_up_epoch: 3,
            state: "running".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let key = d.runs[0].review_key("w");
    let status = |d: &MatterDetailSnapshot| from_detail(Some(d), "m", "r", &key);
    assert!(status(&d).can_stop);
    assert!(!from_detail(None, "m", "r", &key).can_stop);
    assert!(!from_detail(Some(&d), "other", "r", &key).can_stop);
    assert!(!from_detail(Some(&d), "m", "other", &key).can_stop);
    d.runs[0].follow_up_epoch = 4;
    assert!(!status(&d).can_stop);
    d.runs[0].follow_up_epoch = 3;
    d.runs[0].host_status = Some("interrupted".into());
    assert!(status(&d).interrupted);
    assert!(!status(&d).can_stop);
    d.runs[0].state = "settled".into();
    d.runs[0].host_status = Some("completed".into());
    assert_eq!(status(&d).capsule.1, "本轮已结束");
    assert_eq!(
        status(&d).settled_for_followup,
        cfg!(all(
            feature = "local-daily",
            target_os = "macos",
            not(feature = "local-acceptance")
        ))
    );
    d.runs.push(MatterRunItem {
        session_id: "s".into(),
        run_id: "next".into(),
        follow_up_epoch: 4,
        state: "running".into(),
        ..Default::default()
    });
    assert!(!status(&d).settled_for_followup);
    d.runs.pop();
    d.status = "delivered".into();
    assert!(!status(&d).settled_for_followup);
    d.runs[0].state = "running".into();
    d.runs[0].host_status = None;
    assert!(!status(&d).can_stop);
}
