use super::*;
use peer_contract::worker_delivery::SetWorkerEffortRequest;

pub(super) fn with_options(script: String) -> String {
    script.replace("    if method == \"initialize\":\n        assert params",r#"    if method == "initialize":
        effort = "medium"
        def options():
            return {"sessionId":session,"configOptions":[
                {"id":"model","category":"model","type":"select","currentValue":"model-a","options":[{"value":"model-a"}]},
                {"id":"thought_level","category":"Thought_Level","type":"select","currentValue":effort,
                 "options":[{"value":"low"},{"value":"medium"},{"value":"high"}]}]}
        assert params"#)
    .replace("                reply(rpc_id, sessionId=session)\n        else:",
        "                reply(rpc_id, **options())\n        else:")
    .replace("    elif method == \"session/prompt\":\n        assert params",r#"    elif method == "session/set_config_option":
        assert params["configId"] == "thought_level"
        effort = params["value"]
        reply(rpc_id, **options())
    elif method == "session/prompt":
        if worker and "write the fixture" in params["prompt"][0]["text"] and "Verification Reviewer" not in params["prompt"][0]["text"]:
            with pathlib.Path(__file__).with_suffix(".efforts").open("a") as file:
                print(effort, file=file)
            if effort == "low":
                import time
                for _ in range(250):
                    if pathlib.Path(__file__).with_suffix(".resume").exists():
                        break
                    time.sleep(.1)
                else:
                    raise Exception("effort was not changed while running")
                assert effort == "low"
        assert params"#)
    .replace(r#"pathlib.Path("fixture-effect.txt").write_text("applied")"#,
        r#"pathlib.Path("fixture-effect.txt").write_text(effort)"#)
    .replace("read_text()==\"applied\"", "read_text()==effort")
}

pub(super) async fn exercise(
    home: &Path,
    workspace: &Path,
    host: &crate::NativeProjectHost,
    scope: &str,
    parent: &str,
    service: &MatterService,
) {
    let turn = crate::matter::LiveDispatch {
        scope,
        workspace,
        conversation_id: parent,
        anchors: &["input-1".into()],
        holds_lease: true,
    };
    let receipt=service.dispatch_supervised(host.supervisor(),&turn,&json!({
        "title":"Worker effort", "goal":"write the fixture","instruction":"write the fixture",
        "doneMeans":["Fixture file exists"], "specBody":"Offline effort test",
        "workspaceMode":"worktree","isolation":"worktree","baseRef":"refs/heads/main",
        "subgoalId":"effort","operationId":"effort", "runtimeSpec":{
            "instanceId":"offline-acp","model":"model-a","effort":"low"}
    })).unwrap();
    let record = home.parent().unwrap().join("agy.efforts");
    let session = receipt["sessionId"].as_str().unwrap();
    run(host, scope, session, Some((&record, home))).await;
    let supervisor = host.supervisor();
    let first = supervisor.find_plan_by_session(scope, session).unwrap();
    assert_eq!(
        crate::session_projection::frozen_runtime_identity(&first).unwrap()["effort"],
        "low"
    );
    assert_eq!(
        supervisor
            .worker_effort_view(&first)
            .unwrap()
            .unwrap()
            .next_effort
            .as_deref(),
        Some("high")
    );
    assert_eq!(std::fs::read_to_string(&record).unwrap(), "low\n");
    host.ensure_lease(scope).unwrap();
    let next=service.handoff_supervised(supervisor,&turn,&json!({
        "matterId":receipt["matterId"],"operationId":"effort-next","brief":"write the fixture"
    })).unwrap();
    let second = next["sessionId"].as_str().unwrap();
    run(host, scope, second, None).await;
    let second_plan = supervisor.find_plan_by_session(scope, second).unwrap();
    assert_eq!(
        crate::session_projection::frozen_runtime_identity(&second_plan).unwrap()["effort"],
        "high"
    );
    assert_eq!(std::fs::read_to_string(record).unwrap(), "low\nhigh\n");
}

fn change(host: &crate::NativeProjectHost, scope: &str, session: &str, home: &Path) {
    let supervisor = host.supervisor();
    let source = supervisor.find_plan_by_session(scope, session).unwrap();
    let frozen = crate::session_projection::frozen_runtime_identity(&source)
        .unwrap()
        .clone();
    assert_eq!(frozen["effort"], "low");
    let view = supervisor.worker_effort_view(&source).unwrap().unwrap();
    assert_eq!(view.revision, 0);
    let mut request = SetWorkerEffortRequest {
        workspace_id: scope.into(),
        session_id: session.into(),
        follow_up_epoch: 0,
        expected_key: view.key,
        expected_revision: view.revision,
        effort: "unlisted".into(),
    };
    let writer = |ws: &str| host.holds_lease(ws);
    assert!(supervisor.set_worker_effort(&request, writer).is_err());
    request.effort = "high".into();
    request.follow_up_epoch = 2;
    assert!(supervisor.set_worker_effort(&request, writer).is_err());
    request.follow_up_epoch = 0;
    let next = supervisor.set_worker_effort(&request, writer).unwrap();
    assert_eq!(next.current_effort.as_deref(), Some("low"));
    assert_eq!(next.next_effort.as_deref(), Some("high"));
    assert_eq!(
        supervisor.set_worker_effort(&request, writer).unwrap(),
        next
    );
    request.effort = "medium".into();
    assert!(supervisor.set_worker_effort(&request, writer).is_err());
    let stored = crate::get_session_projected(home, session, Some("report")).unwrap();
    assert_eq!(stored["workerEffort"], json!(next));
    assert_eq!(stored["runtimeIdentity"], frozen);
}

pub(super) async fn run(
    host: &crate::NativeProjectHost,
    scope: &str,
    session: &str,
    mut marker: Option<(&Path, &Path)>,
) {
    let epoch = host.lease_epoch(scope).unwrap();
    host.heartbeat_logical_input(scope, &epoch).unwrap();
    assert!(
        host.supervisor()
            .promote_queued(scope, true)
            .unwrap()
            .start
            .iter()
            .any(|id| id == session)
    );
    let cancel = CancellationToken::new();
    let mut approve = Approve;
    let work = host.run_promoted_external_worker(scope, session, None, &mut approve, &cancel);
    tokio::pin!(work);
    loop {
        tokio::select! {
            _=tokio::time::sleep(std::time::Duration::from_millis(60)),if marker.is_some()=>{
                if let Some((path,home))=marker && path.exists(){
                    change(host,scope,session,home);
                    host.heartbeat_logical_input(scope,&epoch).unwrap();
                    std::fs::write(path.with_extension("resume"),"").unwrap();
                    marker=None;
                }
            }
            result=&mut work=>{
                let outcome=result.unwrap();
                assert_eq!(outcome.status,"completed","{:?}",outcome.stop);
                break;
            }
            _=tokio::time::sleep(std::time::Duration::from_secs(2))=>host.heartbeat_logical_input(scope,&epoch).unwrap(),
        }
    }
}
