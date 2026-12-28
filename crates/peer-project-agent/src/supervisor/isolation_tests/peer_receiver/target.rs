use super::*;
use crate::matter::{DetailPage, LiveDispatch, MatterService};
use crate::supervisor::checkpoint;
use peer_store::matter::MatterQuery;

#[test]
fn writable_matter_target_has_one_bound_plan_before_native_admission() {
    let home = tempdir().unwrap();
    let root = home.path().join("isolated");
    let _catalog =
        peer_runtime::manifest::RuntimeInstanceStore::create_isolated_worker_root(&root).unwrap();
    let f = Fixture::at_root(home, &root);
    let ws = &f.scope;
    let policy = peer_store::PolicyStore::new(&root);
    let level = peer_protocol::LocalAccessLevel::SessionLocal;
    policy.initialize(level, &now_iso(), None).unwrap();
    let access = policy.read_or_register(ws, &now_iso()).unwrap();
    if access.access_level != level {
        policy
            .update_existing(ws, access.revision, level, &now_iso())
            .unwrap();
    }
    let supervisor = f.host.supervisor();
    let service = MatterService::new(&root);
    let turn = LiveDispatch {
        scope: ws,
        workspace: f.workspace.path(),
        conversation_id: &f.parent,
        anchors: &[],
        holds_lease: f.host.holds_lease(ws),
    };
    let request = json!({
        "operationId": "dispatch-edit", "title": "Edit a file",
        "goal": "Edit a local fixture if needed.",
        "instruction": "Review the local fixture and correct it if needed.",
        "doneMeans": "Report changes", "specBody": "Report any changes to the fixture.",
        "accessMode": "workspace_write", "deliveryContract": "conditional_fix",
        "workspaceBinding": "in_place", "workspaceMode": "in_place"
    });
    let created = service
        .dispatch_supervised(supervisor, &turn, &request)
        .unwrap();
    let matter = created["matterId"].as_str().unwrap();
    let id = created["runId"].as_str().unwrap();
    supervisor.promote_queued(ws, true).unwrap();
    let store = checkpoint::worker_store(&root);
    let read = || {
        store
            .require(
                ws,
                MatterQuery::detail(matter, None, (0, 20), (None, 30), None),
            )
            .unwrap()
    };
    let (doc, _, _, runs, snapshot) = read();
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    assert_eq!(doc["activeRunId"], id);
    assert_eq!(run["runId"], id);
    assert_eq!(run["executionMode"], "write");
    let plan_id = run["planId"].as_str().unwrap();
    let frozen = snapshot
        .review()
        .worker_snapshot(plan_id, id)
        .unwrap()
        .unwrap();
    let plan = checkpoint::project(frozen.clone());
    let origin = &plan["delegationOrigin"];
    assert_eq!(plan["checkpointRun"], id);
    assert_eq!(plan["planId"], plan_id);
    assert_eq!(origin["workspaceId"], *ws);
    assert_eq!(origin["matterId"], matter);
    assert_eq!(origin["sessionId"], run["sessionId"]);
    assert_eq!(origin["followUpEpoch"], run["followUpEpoch"]);
    assert_eq!(origin["readOnly"], false);
    assert!(plan["checkpointVersion"].as_u64().is_some_and(|v| v > 0));
    assert!(
        origin["executionGeneration"]
            .as_str()
            .is_some_and(|v| !v.is_empty())
    );
    assert!(
        origin["initialAttemptId"]
            .as_str()
            .is_some_and(|v| !v.is_empty())
    );
    assert!(origin["runtimeAdmission"].is_null());
    assert!(snapshot.review().worker_snapshot(plan_id, "other").is_err());
    assert!(snapshot.review().worker_snapshot("other", id).is_err());
    let proof = supervisor.bound_worker_preflight(&plan).unwrap().unwrap();
    assert!(proof.is_reserved());
    assert_eq!(proof.run, id);
    assert_eq!(proof.plan, plan_id);
    assert_eq!(proof.session, run["sessionId"]);
    let detail = service.get(ws, matter, &DetailPage::default()).unwrap();
    let actual = &detail["runs"][0];
    let summary = &detail["workerRuns"][0];
    eprintln!(
        "run={id} plan={plan_id} state={} checkpoint={} generation={} initial={} summary active={} readOnly={} detail attempt={} cid={} version={} generation={}",
        actual["state"],
        plan["checkpointVersion"],
        origin["executionGeneration"],
        origin["initialAttemptId"],
        summary["isActive"],
        summary["isReadOnly"],
        actual["attemptId"],
        actual["workerConversationId"],
        actual["checkpointVersion"],
        actual["executionGeneration"]
    );
    assert_eq!(detail["runs"].as_array().unwrap().len(), 1);
    assert_eq!(detail["workerRuns"].as_array().unwrap().len(), 1);
    assert_eq!(actual["executionMode"], "write");
    assert_eq!(actual["planId"], plan_id);
    for field in ["sessionId", "followUpEpoch", "runId"] {
        assert_eq!(actual[field], run[field]);
        assert_eq!(summary[field], run[field]);
    }
    assert_eq!(summary["isReadOnly"], false);
    assert_eq!(summary["isActive"], true);
    assert!(actual["workerConversationId"].is_null());
    assert!(actual["runtimeIdentity"].is_null());
    assert!(
        supervisor
            .followup_episode(
                run["sessionId"].as_str().unwrap(),
                run["followUpEpoch"].as_u64().unwrap()
            )
            .is_none()
    );
    let after = read().4;
    assert_eq!(
        after
            .review()
            .worker_snapshot(plan_id, id)
            .unwrap()
            .unwrap(),
        frozen
    );
}
