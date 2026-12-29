//! The route stays mounted across worker updates. The header and controls
//! must describe the same run, including when the next epoch reuses a session.
use super::*;
use crate::rpc::worker_conversation::RunKey;
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Status {
    pub capsule: (StatusTone, &'static str),
    pub can_stop: bool,
    pub interrupted: bool,
}

fn project(run: &MatterRunItem, terminal: bool) -> Status {
    let interrupted =
        run.host_status.as_deref() == Some("interrupted") || run.state == "interrupted";
    let active = run.is_active() && !terminal && !interrupted;
    let capsule = if interrupted {
        (StatusTone::Warning, "执行中断")
    } else if terminal && run.is_active() {
        (StatusTone::Idle, "执行记录")
    } else {
        run_status_capsule(run, active)
    };
    Status {
        capsule,
        can_stop: active && run.state != "stopping",
        interrupted,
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
        && let Some(r) = d.runs.iter().find(|r| {
            r.run_id == rid && r.session_id == key.session && r.follow_up_epoch == key.epoch
        })
    {
        return project(r, d.is_terminal());
    }
    Status {
        capsule: (StatusTone::Idle, "执行记录"),
        can_stop: false,
        interrupted: false,
    }
}

pub(super) fn observe(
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
            && !initial.interrupted
            && let Ok(s) =
                serde_json::from_value::<peer_contract::responses::WorkerSessionView>(session.get())
            && key.verified_session(&s).is_some()
            && let Some(state) = session.with(|s| s["status"].as_str().map(str::to_owned))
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
    d.runs[0].host_status = None;
    d.status = "delivered".into();
    assert!(!status(&d).can_stop);
}
