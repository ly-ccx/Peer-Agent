use super::*;
use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

fn percentiles(label: &str, mut values: Vec<Duration>) -> Duration {
    values.sort();
    let at = |p: usize| values[(values.len() * p).div_ceil(100) - 1];
    println!(
        "{label}: p50 {:?} p95 {:?} p99 {:?} max {:?}",
        at(50),
        at(95),
        at(99),
        at(100)
    );
    at(99)
}

#[test]
#[ignore = "isolated release timing gate"]
fn idle_matter_scale() {
    for count in [61, 221] {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = Arc::new(crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap());
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Scale"))
            .unwrap();
        let scope = &entry.workspace_id;
        host.ensure_lease(scope).unwrap();
        let main = profile.agent_conversation_id.as_deref().unwrap();
        let service = MatterService::new(home.path());
        let mut ids = Vec::new();
        for i in 0..count {
            let opened=service.create_user(scope,&format!("create-{i}"),parse(json!({"title":format!("Review {i}"),"goal":"Check changes","doneMeans":"Tests pass"})).unwrap()).unwrap();
            ids.push(matter_id(&opened.receipt).unwrap().to_owned());
        }
        service.store.write(scope,|tx|->Result<()>{
            for (i,id) in ids.iter().enumerate(){
                let session=format!("session-{i}");
                let mut doc=tx.get(id)?;
                let versions=current_versions(&doc);
                doc["activeRunId"]=json!(session);
                for epoch in 0..=u64::from(i==55){
                    let revision=format!("revision-{epoch}");
                    tx.link_run(id,&session,epoch,&json!({"sessionId":session,"role":"worker","executionMode":"write","state":"settled","hostStatus":if i==55{"result_ready"}else{"failed"},"followUpEpoch":epoch,"briefRevision":1,"resultRevision":revision}))?;
                    if i!=55{continue}
                    let key=format!("wake-{epoch}");
                    tx.activity(id,&mut peer_store::matter::Activity{activity_id:key.clone(),seq:0,kind:"run_settled".into(),actor_kind:"host".into(),body:String::new(),payload:json!({}),operation_id:key.clone(),created_at:"2026-12-01T00:00:00Z".into()})?;
                    tx.enqueue(id,&key,"wake_matter_thread",&json!({"wakeKind":"session_ended","status":"result_ready","sessionId":session,"followUpEpoch":epoch,"resultRevision":revision,"wakeRetry":{"exhausted":epoch==1,"attempts":3}}))?;
                    tx.set_intent_state(tx.terminal_wake_id(id,&key)?,"pending",if epoch==1{"unknown"}else{"settled"})?;
                    doc["candidateReview"]=json!({"phase":"review_failed","candidate":{"resultRevision":revision}});
                }
                tx.replace(id,versions,&doc)?;
            }
            Ok(())
        }).unwrap();
        let plans = home.path().join("goal-plans");
        fs::create_dir_all(&plans).unwrap();
        let mut index = String::new();
        for n in 0..1888 {
            let i = n % 250;
            let plan = format!("plan-{i}");
            index.push_str(&format!(
                "{}\n",
                json!({"planId":plan,"status":"failed","updatedAt":"2026-12-01T00:00:00Z"})
            ));
            if n < 250 {
                fs::write(plans.join(format!("{plan}.json")),json!({"planId":plan,"status":"failed","conversationId":format!("session-{i}"),"delegationOrigin":{"workspaceId":scope,"sessionId":format!("session-{i}"),"parentConversationId":main,"matterId":ids.get(i)}}).to_string()).unwrap();
            }
        }
        fs::write(plans.join("index.jsonl"), index).unwrap();
        assert_eq!((0..100).filter(|_| service.has_work(scope)).count(), 0);
        for pass in 1..=2 {
            let start = Instant::now();
            assert!(
                service
                    .pump(host.supervisor(), scope, main)
                    .unwrap()
                    .is_empty()
            );
            println!("{count} matters, pass {pass}: {:?}", start.elapsed());
        }
        let catalog = host.supervisor().projected_delegated_summaries();
        assert_eq!(catalog.len(), 250);
        // Match pump_pass: the read connection has already been opened
        // and used for the handoff probe. Full pump timings include this cost.
        let mut pass = MatterService::new(home.path());
        pass.store.begin_read_request().unwrap();
        pass.read(scope, |read| Ok(read.unwrap().pending_handoffs()?))
            .unwrap();
        let start = Instant::now();
        pass.reconcile_active_activity(host.supervisor(), scope, None)
            .unwrap();
        let elapsed = start.elapsed();
        println!("activity {elapsed:?}");
        assert!(elapsed < Duration::from_millis(5));
        assert!(Arc::ptr_eq(
            &catalog,
            &host.supervisor().projected_delegated_summaries()
        ));
        let id = &ids[0];
        host.assert_no_physical_task(scope, id).unwrap();
        let at = "2026-12-01T00:00:00Z";
        ConversationStore::new(home.path()).append_message_idempotent(id,
            &json!({"id":"late-reply","kind":"agent_reply","role":"assistant","createdAt":at,"content":"done"}),at,None).unwrap();
        service.pump(host.supervisor(), scope, main).unwrap();
        let admitted = service
            .read(scope, |read| {
                Ok(read
                    .unwrap()
                    .activity_sources(None)?
                    .into_iter()
                    .filter(|row| row.1 > 0)
                    .collect::<Vec<_>>())
            })
            .unwrap();
        assert_eq!(admitted, vec![(id.clone(), 1, 0, true)]);
        if count != 221 {
            continue;
        }
        if std::env::var_os("PEER_TEST_IDLE_WINDOW").is_some() {
            // Start a fresh index explicitly so the malformed source is
            // imported even if the workspace has a current index already.
            let broken = tempfile::tempdir().unwrap();
            let usage = broken.path().join("usage");
            fs::create_dir_all(&usage).unwrap();
            fs::write(
                usage.join("requests.jsonl"),
                b"{\"usageScope\":\"runtime_turn\"}\n",
            )
            .unwrap();
            ConversationStore::new(broken.path()).resume_usage_delivery();
            std::thread::sleep(Duration::from_secs(2));
            println!("idle start");
            for _ in 0..4 {
                assert!(!service.has_work(scope));
                std::thread::sleep(Duration::from_secs(5));
            }
            println!("idle end");
            host.ensure_lease(scope).unwrap();
        }
        let path = home.path().join("probe");
        fs::write(&path, [42; 9216]).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&runtime, async {
            let stop = CancellationToken::new();
            let pumps = async {
                let mut completed = 0;
                while !stop.is_cancelled() {
                    assert!(host.lease_epoch(scope).is_some());
                    host.settle_worker_matter_async(scope, &stop).await;
                    completed += 1;
                }
                println!("concurrent pump requests {completed}");
                assert!(completed > 1);
            };
            let timer = async {
                let mut samples = Vec::new();
                for _ in 0..120 {
                    let start = Instant::now();
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    samples.push(start.elapsed().saturating_sub(Duration::from_millis(10)));
                }
                stop.cancel();
                samples
            };
            let reads = async {
                let mut files = Vec::new();
                let mut matters = Vec::new();
                while !stop.is_cancelled() {
                    let p = path.clone();
                    let start = Instant::now();
                    assert_eq!(
                        tokio::task::spawn_blocking(move || fs::read(p).unwrap())
                            .await
                            .unwrap()
                            .len(),
                        9216
                    );
                    files.push(start.elapsed());
                    let (root, ws, id) = (home.path().to_owned(), scope.clone(), ids[0].clone());
                    let start = Instant::now();
                    tokio::task::spawn_blocking(move || {
                        MatterService::new(&root)
                            .matter_read(&ws, &json!({"matterId":id}))
                            .unwrap()
                    })
                    .await
                    .unwrap();
                    matters.push(start.elapsed());
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                percentiles("file", files);
                percentiles("matter_read", matters);
            };
            let (_, samples, _) = tokio::join!(pumps, timer, reads);
            assert!(percentiles("timer", samples) < Duration::from_millis(50));
        });
    }
}
