use super::*;
use crate::project_host::wake_tests;
use base64::Engine as _;
use peer_protocol::projection::{CauseCode, FailureFacts, FailureStage, FailureSubjectV1};
use peer_runtime::credentials::HelperClient;
use peer_store::matter::v10 as db;
use tokio::net::TcpListener;

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn manual_retry_requires_current_authority_and_one_intact_input() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let ws_dir = tempfile::tempdir().unwrap();
    let config = json!({"version":2,"channels":[{"id":"chat","name":"Test","provider":"openai",
        "channelId":"openai","authMethod":"oauth_chatgpt","oauthConfigured":true,"oauthAccountId":"fixture",
        "oauthExpires":3900000000000_i64,"baseUrl":"https://service.invalid"}],
        "models":[{"id":"entry","groupId":"chat","model":"gpt-5.6-luna","enabled":true,"isDefault":true,"maxOutputTokens":16384}]});
    fs::write(root.join("llm-providers.json"), config.to_string()).unwrap();
    fs::write(root.join(".native-cli-fixture"), "isolated").unwrap();
    fs::write(root.join(".synthetic-vault-key"), [21u8; 32]).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    fs::write(
        root.join(".native-model-oauth-fixture.json"),
        json!({"modelBaseUrl":base,"tokenUrl":format!("{base}/token")}).to_string(),
    )
    .unwrap();
    let vault = HelperClient::for_home(root).unwrap();
    let stop = CancellationToken::new();
    let key = "model/chat/oauth-tokens";
    vault.set(key,&json!({"access":"fixture-old","refresh":"only-once","expires":3900000000000_i64,"accountId":"fixture"}).to_string(),&stop).await.unwrap();
    let engine = wake_tests::start_engine(root, None);
    let mut c = negotiated(&engine).await;
    let host = engine.project_host.host();
    let (entry, profile) = host.bind_workspace(ws_dir.path(), Some("test")).unwrap();
    let ws = entry.workspace_id;
    let logical = host.logical_main(&profile).unwrap();
    let bot = wake_tests::register_scoped(&engine.project_host, &ws);

    host.ensure_lease(&ws).unwrap();
    let image = base64::engine::general_purpose::STANDARD.encode(vec![7; 309141]);
    let mut parent = String::new();
    host.submit_desktop_input_observed(&peer_project_agent::SubmitInputRequest {
        workspace_id:&ws, input_id:"manual", surface:"desktop",text:"original",
        anchor_refs: vec![], quote_refs: vec![], task_refs: vec![], attachment_refs: vec![],
        attachments:vec![json!({"id":"one","name":"one.png","size":309141,"kind":"image","mimeType":"image/png",
            "dataUrl":format!("data:image/png;base64,{image}")})], answer_to:None,history_ref:None,
        history_snapshot_id:None,history_confirmed:None
    },&logical,None,|id,_,_|parent=id.into()).unwrap();
    assert!(!parent.is_empty());
    engine.project_host.commit_pending_foreground_timeline(&ws);
    // Same window and image reader as the main composer. A large image
    // becomes an external blob in the canonical history before any model reply.
    let page = c
        .request(
            "project.bot.readConversation",
            json!({"workspaceId":ws,
        "conversationId":logical,"limit":50,"view":"interactions","includeQuietFeed":true}),
        )
        .await;
    assert_eq!(page["result"]["ok"], true, "{:?}", page["error"]);
    assert_eq!(page["result"]["logicalConversationId"], logical);
    let rows = page["result"]["messages"].as_array().unwrap();
    let mut originals = rows.iter().filter(|m| m["inputId"] == "manual");
    let m = originals
        .next()
        .expect("accepted user message before first reply");
    assert!(originals.next().is_none());
    assert_eq!(m["content"], "original");
    assert_eq!(m["role"], "user");
    assert_eq!(m["attachments"].as_array().unwrap().len(), 1);
    let photo = &m["attachments"][0];
    assert_eq!(photo["id"], "one");
    assert_eq!(photo["name"], "one.png");
    assert_eq!(photo["size"], 309141);
    let digest = photo["blobDigest"].as_str().unwrap();
    assert_eq!(digest.len(), 64);
    let read_image = json!({"workspaceId":ws,"blobDigest":digest,"mimeType":"image/png"});
    let r = c.request("project.bot.read_input_image", read_image).await;
    assert!(
        r["result"]["dataUrl"].as_str() == Some(format!("data:image/png;base64,{image}").as_str())
    );

    db::actor_for(root)
        .unwrap()
        .with_kernel(true, |k| {
            let now = chrono::Utc::now().timestamp_millis();
            let owner = host.host_id();
            let generation = k.workspace_writer_state(&ws)?.map(|s| s.generation);
            let writer = k.acquire_or_renew_workspace_lease(&ws, owner, generation, now, 15000)?;
            let fence = db::Fence {
                workspace: &ws,
                owner,
                generation: writer.generation,
                now,
            };
            let failure = FailureFacts::new(FailureStage::ModelLoad, CauseCode::ModelLoadFailed)
                .bind(
                    FailureSubjectV1::Attempt {
                        attempt_id: parent.clone(),
                    },
                    None,
                    true,
                    false,
                )
                .unwrap();
            k.transition_attempt(
                db::Operation {
                    fence,
                    key: "initial",
                },
                &parent,
                1,
                db::Transition::Failed(&failure),
            )?;
            Ok(())
        })
        .unwrap();
    let read = json!({"workspaceId":ws,"botId":bot,"logicalConversationId":logical,"limit":20,"locale":"zh"});
    let method = "project.bot.readProjectionV1";
    let v = c.request(method, read.clone()).await;
    assert_eq!(v["result"]["attempts"][0]["retryable"], true, "{v}");
    let id = format!("retry_attempt-{parent}");
    assert!(
        v["result"]["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["actionId"] == id && a["enabled"] == true)
    );
    let retry = "project.bot.retryAttempt";
    let command = json!({"workspaceId":ws,"botId":bot,"logicalConversationId":logical,"expectedVersion":2,
        "operationId":format!("retry-{parent}-2"),"actionId":id});
    let mut other = Client::new(&engine).await;
    assert!(other.request(retry, command.clone()).await["error"].is_object());
    let mut stale = command.clone();
    stale["expectedVersion"] = json!(3);
    assert!(c.request(retry, stale).await["error"].is_object());
    let count = || {
        rusqlite::Connection::open(root.join(peer_store::matter::MATTER_DATABASE))
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM turn_attempts WHERE parent_attempt_id=?",
                [&parent],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
    };
    assert_eq!(count(), 0);
    // A changed attachment between display and press fences the old action.
    let path = root
        .join("project-runtime")
        .join(&ws)
        .join("attachment-blobs")
        .join(format!("{digest}.png"));
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, vec![9; bytes.len()]).unwrap();
    let unavailable = c.request(method, read.clone()).await;
    assert_eq!(unavailable["result"]["attempts"][0]["retryable"], false);
    let blocked = unavailable["result"]["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["actionId"] == id)
        .unwrap();
    assert_eq!(blocked["enabled"], false);
    assert_eq!(blocked["blockedReason"], "retry_original_unavailable");
    assert!(c.request(retry, command.clone()).await["error"].is_object());
    assert_eq!(count(), 0);
    fs::write(&path, bytes).unwrap();
    let r = c.request(retry, command.clone()).await;
    assert_eq!(r["result"]["status"], "committed", "{r}");
    assert_ne!(r["result"]["receipt"], parent);
    assert!(r["result"]["receipt"].is_string());
    let replay = c.request(retry, command).await;
    assert_eq!(
        replay["result"]["receipt"], r["result"]["receipt"],
        "{replay}"
    );
    assert_eq!(count(), 1);
    let v = c.request(method, read).await;
    assert!(
        !v["result"]["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["actionId"] == id)
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(120), listener.accept())
            .await
            .is_err()
    );
}
