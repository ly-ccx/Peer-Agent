//! Only follow the explicit submission from this still-mounted editor.
//! Background updates, an unrelated successor or a newer draft never navigate.
use super::*;
use crate::{state::matter_input::WorkerInput, ui::shell::TaskWorkspaceTarget};
use peer_contract::delivery_receipt::ContinuationReceipt;
use std::cell::Cell;

fn successor(
    selected: &TaskWorkspaceTarget,
    detail: &MatterDetailSnapshot,
    receipt: &ContinuationReceipt,
) -> Option<TaskWorkspaceTarget> {
    let k = &receipt.original.key;
    let TaskWorkspaceTarget::MatterRun {
        matter_id,
        route_key,
    } = selected
    else {
        return None;
    };
    if !receipt.matches(k)
        || *matter_id != k.matter_id
        || detail.workspace_id != k.workspace_id
        || detail.matter_id != k.matter_id
        || *route_key
            != crate::rpc::matter::worker_route_key(
                &k.workspace_id,
                &k.session_id,
                k.predecessor_epoch()?,
                &k.run_id,
            )
    {
        return None;
    }
    let epoch = k.predecessor_epoch()?.checked_add(1)?;
    let mut rows = detail
        .runs
        .iter()
        .filter(|r| r.session_id == k.session_id && r.follow_up_epoch >= epoch);
    let next = rows.next()?;
    if next.follow_up_epoch != epoch
        || next.run_id != receipt.reserved_run_id
        || rows.next().is_some()
    {
        return None;
    }
    Some(TaskWorkspaceTarget::MatterRun {
        matter_id: matter_id.clone(),
        route_key: next.route_key(&k.workspace_id),
    })
}

impl WorkerEditor {
    pub(super) fn follow_confirmed(
        &self,
        receipt: ContinuationReceipt,
        revision: u64,
        original: Arc<WorkerInput>,
        bridge: Arc<RuntimeBridge>,
        ime: Signal<ImeCompositionGuard>,
    ) {
        let (Some(slot), Some(fields)) = (self.slot, self.fields) else {
            return;
        };
        let owner = self.clone();
        self.mount_owner.run(move || {
            let detail = fields.matter_detail(&receipt.original.key.matter_id);
            let done = Cell::new(false);
            effect(move || {
                if done.get() {
                    return;
                }
                let Some(selected) = slot.0.get_untracked() else {
                    return;
                };
                let Some(next) = detail.with(|d| successor(&selected, d.as_ref()?, &receipt))
                else {
                    return;
                };
                done.set(true);
                if owner.drafts.with_untracked(|map| {
                    map.get(&owner.key).is_some_and(|row| {
                        row.instance == owner.instance
                            && row.revision == revision
                            && !row.pending
                            && row.mode == Mode::Worker
                            && row.empty()
                    })
                }) && !ime.with_untracked(|guard| guard.is_composing())
                    && original.same_thread_source(&bridge)
                {
                    slot.0.set(Some(next));
                }
            });
        });
    }
}

#[test]
fn only_follow_the_receipted_round_from_the_original_view() {
    use crate::rpc::MatterRunItem;
    use peer_contract::delivery_receipt::{ContinuationOrigin, FollowupKey, FollowupSender};
    let mut receipt = ContinuationReceipt {
        original: ContinuationOrigin {
            key: FollowupKey {
                workspace_id: "w".into(),
                registration_id: "reg".into(),
                logical_conversation_id: "l".into(),
                matter_id: "m".into(),
                run_id: "old".into(),
                session_id: "s".into(),
                epoch: "1".into(),
                operation_id: "op".into(),
            },
            sender: FollowupSender::Desktop {
                client: "1".into(),
                connection: "1".into(),
                generation: "1".into(),
                attachment: "1".into(),
                access_revision: "1".into(),
                incarnation: "1".into(),
            },
            content_sha256: "b".repeat(64),
            input_instance: "1".into(),
            draft_revision: "1".into(),
        },
        reserved_run_id: "next".into(),
        reserved_epoch: "2".into(),
        queue_seq: "2".into(),
    };
    let run = |id: &str, epoch| MatterRunItem {
        session_id: "s".into(),
        run_id: id.into(),
        follow_up_epoch: epoch,
        ..Default::default()
    };
    let select = |r: &MatterRunItem| TaskWorkspaceTarget::MatterRun {
        matter_id: "m".into(),
        route_key: r.route_key("w"),
    };
    let selected = select(&run("old", 1));
    let mut detail = MatterDetailSnapshot {
        workspace_id: "w".into(),
        matter_id: "m".into(),
        runs: vec![run("old", 1)],
        ..Default::default()
    };
    assert_eq!(successor(&selected, &detail, &receipt), None);
    detail.runs.push(run("next", 2));
    let next = select(&detail.runs[1]);
    assert_eq!(successor(&selected, &detail, &receipt), Some(next.clone()));
    assert_eq!(successor(&next, &detail, &receipt), None);
    detail.runs.push(run("late", 3));
    assert_eq!(successor(&selected, &detail, &receipt), None);
    detail.runs.pop();
    receipt.reserved_epoch = "3".into();
    assert_eq!(successor(&selected, &detail, &receipt), None);
    receipt.reserved_epoch = "2".into();
    detail.runs[1].run_id = "different".into();
    assert_eq!(successor(&selected, &detail, &receipt), None);
    detail.runs[1] = run("next", 2);
    detail.workspace_id = "other".into();
    assert_eq!(successor(&selected, &detail, &receipt), None);
}
