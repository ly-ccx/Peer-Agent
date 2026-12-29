//! Exercise the existing owner and handler, without attaching a desktop or
//! treating a draft snapshot as a send receipt.
use super::*;
use crate::daemon::test_host::Serving;
use std::fs;
mod tray;

const RED: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=";
const BLUE: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn image(id: &str, data: &str) -> Value {
    json!({"id":id,"name":"same.png","kind":"image","mimeType":"image/png",
        "size":68,"sourceKind":"user_upload","dataUrl":format!("data:image/png;base64,{data}")})
}

#[tokio::test]
async fn pending_original_and_later_edit_require_intact_blobs() {
    let (home, engine) = Serving::start("0.1.0-test").await;
    let workspace = tempfile::tempdir().unwrap();
    let ctx = engine.context_for_client(0);
    assert!(!ctx.input_negotiated() && !ctx.receipt_negotiated());
    let created = crate::project_bot_live::handle_create(
        &ctx,
        json!({"path":workspace.path(),"displayName":"Draft"}),
    )
    .await
    .unwrap();
    let ws = created["workspaceId"].as_str().unwrap();
    let read = || {
        handle_bot_read_input_draft(&ctx, json!({"workspaceId":ws,"surface":"desktop"})).unwrap()
    };
    let mut request = json!({
        "workspaceId":ws,"surface":"desktop","revision":0,
        "uploads":[image("a",RED),image("b",BLUE)],
        "draft":{"text":"","attachmentIds":[]},
        "pending":[{"inputId":"inp-B","text":"  B\n  ","createdAt":"2026-12-28T01:00:00.000Z",
            "quoteRefs":["q"],"attachmentIds":["a","b"]}]
    });
    let write = |r: &Value| handle_bot_write_input_draft(&ctx, r.clone()).unwrap();
    assert_eq!(write(&request)["revision"], 1);
    request["revision"] = json!(1);
    request["draft"] = json!({"text":" C ","attachmentIds":["a","c"]});
    request["uploads"] = json!([image("c", RED)]);
    assert_eq!(write(&request)["revision"], 2);
    assert_eq!(write(&request)["code"], "DRAFT_CONFLICT");
    let response = read();
    let snapshot = &response["snapshot"];
    assert_eq!(snapshot["revision"], 2);
    assert_eq!(snapshot["draft"]["text"], " C ");
    assert_eq!(
        snapshot["draft"]["attachments"],
        json!([image("a", RED), image("c", RED)])
    );
    assert_eq!(snapshot["pending"].as_array().unwrap().len(), 1);
    let b = &snapshot["pending"][0];
    assert_eq!(b["inputId"], "inp-B");
    assert_eq!(b["text"], "  B\n  ");
    assert_eq!(b["quoteRefs"], json!(["q"]));
    assert_eq!(b["attachments"], json!([image("a", RED), image("b", BLUE)]));
    let root = home.path().join("project-runtime").join(ws);
    let index = root.join("input-drafts/desktop.json");
    let original = fs::read(&index).unwrap();
    let stored: Value = serde_json::from_slice(&original).unwrap();
    let digest = stored["uploads"]["b"].as_str().unwrap();
    let blob = root
        .join("input-draft-blobs")
        .join(format!("{digest}.json"));
    let bytes = fs::read(&blob).unwrap();
    fs::write(&blob, serde_json::to_vec(&image("b", RED)).unwrap()).unwrap();
    let swapped = read();
    assert_eq!(swapped["code"], "DRAFT_UNAVAILABLE");
    assert!(swapped.get("snapshot").is_none());
    fs::remove_file(&blob).unwrap();
    assert_eq!(read()["code"], "DRAFT_UNAVAILABLE");
    assert_eq!(fs::read(&index).unwrap(), original);
    fs::write(blob, bytes).unwrap();
    assert_eq!(read(), response);
    let mut duplicate = stored.clone();
    duplicate["pending"]
        .as_array_mut()
        .unwrap()
        .push(stored["pending"][0].clone());
    fs::write(&index, serde_json::to_vec(&duplicate).unwrap()).unwrap();
    assert_eq!(read()["code"], "INVALID_DRAFT");
    let mut repeated = stored;
    repeated["pending"][0]["attachmentIds"] = json!(["a", "a"]);
    fs::write(&index, serde_json::to_vec(&repeated).unwrap()).unwrap();
    assert_eq!(read()["code"], "DRAFT_UNAVAILABLE");
    fs::write(&index, original).unwrap();
    assert_eq!(read(), response);
    home.finish().await;
}

use peer_contract::worker_delivery::{QueueListRequest, WorkerDeliveryTargetKind};
use peer_store::matter::{
    v10::{
        actor::send_record::{
            QueueAnswer, QueueDecision, read_queue_answer, read_scoped_desktop_queue,
        },
        actor_for,
    },
    v11::*,
};

const BODY: &str = "  original B\n ";
const MODE: &str = "PEER_TEST_DRAFT_WRITER";
const ID: &str = "inp-B";

fn pictures() -> Vec<peer_contract::worker_delivery::QueuedAttachmentMeta> {
    [image("a", RED), image("b", BLUE)]
        .iter()
        .map(crate::worker_delivery_rpc::hydrated_value_to_queued_meta)
        .collect()
}

async fn store_sample() {
    let (home, engine) = Serving::start("0.1.0-test").await;
    let ctx = engine.context_for_client(0);
    assert!(!ctx.input_negotiated() && !ctx.receipt_negotiated());
    let work = tempfile::tempdir().unwrap();
    let created = crate::project_bot_live::handle_create(
        &ctx,
        json!({"path":work.path(),"displayName":"Cold"}),
    )
    .await
    .unwrap();
    let ws = created["workspaceId"].as_str().unwrap();
    let host = ctx.project_host.host();
    let profile = host.profiles().read(ws).unwrap();
    let logical = host.logical_main(&profile).unwrap();
    let bot = profile.registration_id.unwrap();
    host.ensure_lease(ws).unwrap();
    let epoch = ctx.project_host.owner_epoch();
    // Two independent owners. No inference from equal text, number, or file
    // revision that this file is the mounted editor which submitted the row.
    let saved = handle_bot_write_input_draft(
        &ctx,
        json!({
            "workspaceId":ws,"surface":"desktop","revision":0,
            "uploads":[image("a",RED),image("b",BLUE),image("c",RED)],
            "draft":{"text":" C ","attachmentIds":["a","c"]},
            "pending":[{"inputId":ID,"text":BODY,"createdAt":"2026-12-28T01:00:00.000Z",
                "quoteRefs":[],"attachmentIds":["a","b"]}]
        }),
    )
    .unwrap();
    assert_eq!(saved["revision"], 1);
    let now = || chrono::Utc::now().timestamp_millis();
    let actor = actor_for(home.path()).unwrap();
    let kind = DeliveryTargetKind::MainChat;
    actor
        .set_slot_phase(
            ws.into(),
            kind,
            logical.clone(),
            ExecutionSlotPhase::AwaitingApproval,
            Some("turn".into()),
            Some(true),
            Some(QueueDrainPolicy::Auto),
            None,
            Some(epoch.into()),
            DeliveryEngineKind::Peer,
            true,
            now(),
        )
        .unwrap();
    let parts = pictures();
    let valid = peer_project_agent::supervisor::delivery::complete_main_images;
    assert!(valid(&parts));
    let mut cut = parts.clone();
    cut[1].size_bytes = Some(69);
    assert!(!valid(&cut));
    cut[1].data_url = None;
    assert!(!valid(&cut));
    assert!(!valid(&[parts[0].clone(), parts[0].clone()]));
    let answer = actor
        .decide_desktop_queue(
            EnqueueDeliveryCmd {
                delivery_id: ID.into(),
                scope: ws.into(),
                target_kind: kind,
                target_id: logical.clone(),
                matter_id: None,
                run_id: None,
                session_id: Some(logical.clone()),
                sender_kind: DeliverySenderKind::User,
                sender_ref: "owner:desktop".into(),
                intent: DeliveryIntent::Followup,
                body_text: BODY.into(),
                attachments_json: serde_json::to_string(&parts).unwrap(),
                engine_kind: DeliveryEngineKind::Peer,
                supports_mid_turn_steer: true,
                ack_unknown_risk: false,
                interrupt_requested: false,
                write_mode: false,
                claim_owner: format!("submit_input:{}", std::process::id()),
                claim_ttl_ms: 120000,
                now_ms: now(),
            },
            bot.clone(),
            host.host_id().into(),
            epoch.into(),
            true,
        )
        .unwrap();
    let QueueDecision::Committed(
        original @ QueueAnswer::Queued {
            version: 1,
            queued: 1,
            ..
        },
    ) = answer
    else {
        panic!("{answer:?}")
    };
    let req = QueueListRequest {
        workspace_id: ws.into(),
        target_kind: WorkerDeliveryTargetKind::MainChat,
        target_id: logical,
    };
    let list = host
        .supervisor()
        .list_worker_queue(&req, Some(&bot))
        .unwrap();
    assert!(
        host.supervisor()
            .list_worker_queue(&req, Some("changed"))
            .is_err()
    );
    assert_eq!(list.items.len(), 1);
    let row = &list.items[0];
    assert_eq!(row.queue_id, ID);
    assert_eq!(row.version, 1);
    assert_eq!(row.full_text, BODY);
    assert_eq!(row.attachments, parts);
    eprintln!("writer {} {ID} {original:?} images a,b", std::process::id());
    let path = home.path().to_path_buf();
    let parent = home.drain().await.keep();
    assert_eq!(path.parent(), Some(parent.as_path()));
    fs::write(
        std::env::temp_dir().join("sample"),
        serde_json::to_vec(&(path, req, bot, original, std::process::id())).unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn cold_records_never_reopen_the_desktop_origin() {
    if std::env::var_os(MODE).is_some() {
        store_sample().await;
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix("")
        .rand_bytes(4)
        .tempdir()
        .unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--test-threads=1",
            "--nocapture",
        ])
        .env("TMPDIR", scratch.path())
        .env(MODE, "1")
        .status()
        .unwrap();
    assert!(status.success());
    let (root, req, bot, answer, pid): (
        std::path::PathBuf,
        QueueListRequest,
        String,
        QueueAnswer,
        u32,
    ) = serde_json::from_slice(&fs::read(scratch.path().join("sample")).unwrap()).unwrap();
    assert_ne!(std::process::id(), pid);
    assert!(root.starts_with(scratch.path()));
    let ws = &req.workspace_id;
    let logical = &req.target_id;
    let profile = BotProfileStore::new(&root)
        .read_strict(ws)
        .unwrap()
        .unwrap();
    assert!(profile.is_active() && profile.registration_id.as_ref() == Some(&bot));
    let s = peer_project_agent::supervisor::SessionSupervisor::new(&root, Some(1));
    #[cfg(feature = "local-acceptance")]
    {
        let denied = s.list_worker_queue(&req, Some(&bot)).unwrap_err();
        assert_eq!(denied.code, "RUNTIME_INSTANCE_CONTINUITY_UNKNOWN");
    }
    #[cfg(not(feature = "local-acceptance"))]
    {
        let list = s.list_worker_queue(&req, Some(&bot)).unwrap();
        assert_eq!(list.items.len(), 1);
        assert_eq!(list.items[0].queue_id, ID);
        assert_eq!(list.items[0].full_text, BODY);
        assert_eq!(list.items[0].attachments, pictures());
        assert!(s.list_worker_queue(&req, Some("other")).is_err());
        use peer_contract::worker_delivery::WorkerDeliveryTargetKind as Target;
        assert!(!s.uses_scoped_queue(Target::StandaloneWorker).unwrap());
        assert!(!s.uses_scoped_queue(Target::MatterRun).unwrap());
    }
    // Independent observation of synthetic records only. Never start the
    // daemon, acquire the lease, issue a new command or fill an editor here.
    let draft = InputDraftStore::new(&root)
        .read_hydrated(ws, "desktop", true)
        .unwrap();
    assert_eq!(draft.revision, 1);
    assert_eq!(draft.draft.text, " C ");
    assert_eq!(
        draft.draft.attachments,
        vec![image("a", RED), image("c", RED)]
    );
    assert_eq!(draft.pending.len(), 1);
    assert_eq!(draft.pending[0].input_id, ID);
    assert_eq!(draft.pending[0].text, BODY);
    assert_eq!(
        draft.pending[0].attachments,
        vec![image("a", RED), image("b", BLUE)]
    );
    let read = |id: &str| {
        read_queue_answer(
            &root,
            ws.clone(),
            bot.clone(),
            logical.clone(),
            id.into(),
            std::time::Instant::now() + std::time::Duration::from_secs(5),
        )
        .unwrap()
    };
    assert_eq!(read("missing"), None);
    for _ in 0..2 {
        assert_eq!(read(ID).as_ref(), Some(&answer));
        let snap =
            read_scoped_desktop_queue(&root, ws.clone(), bot.clone(), logical.clone()).unwrap();
        assert_eq!(snap.items.len(), 1);
        let row = &snap.items[0];
        assert_eq!(row.delivery_id, ID);
        assert_eq!(row.version, 1);
        assert_eq!(row.delivery_status, DeliveryStatus::Queued);
        assert_eq!(row.body_text, BODY);
        assert_eq!(
            row.attachments_json,
            serde_json::to_string(&pictures()).unwrap()
        );
    }
    eprintln!(
        "observer {} {ID} {answer:?}, a,b intact, C a,c intact, scoped list checked",
        std::process::id()
    );
}
