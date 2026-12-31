//! Drive the scoped desktop transport and the main-chat runner. No personal
//! data or real provider. An unselected child may not enter the initial prompt.
use super::*;
use std::fs;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selected_folders_sibling_roots_plus_image_and_document() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    let roots = [
        dir.path().join("one/actorcore"),
        dir.path().join("two/actorcore"),
    ];
    for path in [&home, &project, &roots[0], &roots[1]] {
        fs::create_dir_all(path).unwrap();
    }
    for path in &roots {
        fs::create_dir(path.join("nested")).unwrap();
        fs::write(path.join("nested/unselected.txt"), "unrequested body").unwrap();
    }
    let turns = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let server = start_gated_mock_server(
        turns.clone(),
        entered.clone(),
        release.clone(),
        seen.clone(),
    )
    .await;
    let engine = start_engine(&home, server.endpoint.clone());
    let (ws, bot, logical) = setup_workspace(&home, &project, &engine);
    let mut items = Vec::new();
    let ingest = "attachments.ingest_path";
    #[cfg(unix)]
    {
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(roots[0].parent().unwrap(), &alias).unwrap();
        let path = alias.join("actorcore");
        let reply=rpc_call(&engine,ingest,json!({"workspaceId":ws,"path":path,"id":"dir-link","name":"actorcore","mimeType":"inode/directory"})).await;
        assert_eq!(reply["result"]["code"], "PATH_DENIED", "{reply}");
    }
    for (i, path) in roots.iter().enumerate() {
        let payload = json!({"workspaceId":ws,"path":path,"id":format!("dir-{i}"),"name":"actorcore","mimeType":"inode/directory"});
        let reply = rpc_call(&engine, ingest, payload).await;
        assert_eq!(reply["result"]["ok"], true, "{reply}");
        let part = reply["result"]["attachment"].clone();
        assert_eq!(part["kind"], "folder");
        assert_eq!(part["sizeBytes"], 0);
        assert!(!part.to_string().contains("nested"));
        assert!(!part.to_string().contains(path.to_str().unwrap()));
        items.push(part);
    }
    assert_ne!(items[0]["blobDigest"], items[1]["blobDigest"]);
    let file = dir.path().join("manifest.txt");
    fs::write(&file, "this one was selected").unwrap();
    let doc=rpc_call(&engine,ingest,json!({"workspaceId":ws,"path":file,"id":"doc","name":"manifest.txt","mimeType":"text/plain"})).await;
    assert_eq!(doc["result"]["ok"], true, "{doc}");
    items.push(doc["result"]["attachment"].clone());
    items.push(json!({"id":"tiny","name":"tiny.png","kind":"image","mimeType":"image/png","sizeBytes":68,
        "dataUrl":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="}));
    // Match the desktop boundary. A Core staging summary may carry
    // sourceKind, which is not a field on the scoped submit wire.
    let items: Vec<Value> = items
        .into_iter()
        .map(|item| {
            let chip: peer_contract::conversation::ComposerAttachmentPayload =
                serde_json::from_value(item).unwrap();
            json!(chip)
        })
        .collect();
    let request = |id: &str, parts: &[Value]| {
        json!(peer_contract::delivery_receipt::ScopedInputRequest {
            registration_id: bot.clone(),
            conversation_id: logical.clone(),
            input: peer_contract::conversation::SubmitInputRequest {
                workspace_id: ws.clone(),
                input_id: id.into(),
                surface: "desktop".into(),
                text: "你看看呢？".into(),
                attachments: serde_json::from_value(json!(parts)).unwrap(),
                quote_refs: Vec::new(),
                answer_to: None,
                runtime_override: None,
            }
        })
    };
    let submit = "project.bot.submitInput";
    let mut wrong = items.clone();
    wrong[0]["blobDigest"] = items[1]["blobDigest"].clone();
    let rejected = rpc_call(&engine, submit, request("wrong-folder", &wrong)).await;
    assert_eq!(
        rejected["result"]["code"], "FOLDER_REFERENCE_UNAVAILABLE",
        "{rejected}"
    );
    fs::rename(&roots[1], dir.path().join("moved")).unwrap();
    fs::create_dir(&roots[1]).unwrap();
    let rejected = rpc_call(&engine, submit, request("replaced-folder", &items)).await;
    assert_eq!(
        rejected["result"]["inputId"], "replaced-folder",
        "{rejected}"
    );
    assert_eq!(
        rejected["result"]["code"], "FOLDER_REFERENCE_UNAVAILABLE",
        "{rejected}"
    );
    assert_eq!(turns.load(Ordering::SeqCst), 0);
    fs::remove_dir(&roots[1]).unwrap();
    fs::rename(dir.path().join("moved"), &roots[1]).unwrap();
    let accepted = rpc_call(&engine, submit, request("good-folders", &items)).await;
    assert_eq!(accepted["result"]["ok"], true, "{accepted}");
    timeout(Duration::from_secs(10), entered.notified())
        .await
        .expect("no model call");
    let content = seen.lock().unwrap()[0].clone();
    // The desktop re-reads the interaction page and may repeat the same
    // submit on a lost receipt. The page must preserve the selection in
    // order, without a local path, duplicate row or second model request.
    let duplicate = rpc_call(&engine, submit, request("good-folders", &items)).await;
    let page=rpc_call(&engine,"project.bot.readConversation",
        json!({"workspaceId":ws,"conversationId":logical,"limit":50,"view":"interactions","includeQuietFeed":true})).await;
    release.notify_one();
    assert_eq!(duplicate["result"]["ok"], true, "{duplicate}");
    assert_eq!(duplicate["result"]["replayed"], true);
    let mut swapped = items.clone();
    swapped.swap(0, 1);
    let mismatch = rpc_call(&engine, submit, request("good-folders", &swapped)).await;
    assert_ne!(mismatch["result"]["ok"], true);
    assert_eq!(turns.load(Ordering::SeqCst), 1);
    let rows = page["result"]["messages"]
        .as_array()
        .unwrap_or_else(|| panic!("{page}"));
    let originals: Vec<_> = rows
        .iter()
        .filter(|row| row["inputId"] == "good-folders" && row["role"] == "user")
        .collect();
    assert_eq!(originals.len(), 1);
    let parts = originals[0]["attachments"].as_array().unwrap();
    assert_eq!(parts.len(), 4, "{parts:?}");
    for (part, original) in parts.iter().zip(&items) {
        assert_eq!(part["id"], original["id"]);
        assert_eq!(part["kind"], original["kind"]);
        if part["kind"] == "folder" {
            assert_eq!(part["blobDigest"], original["blobDigest"]);
            assert_eq!(part["name"], "actorcore");
            assert!(!part.to_string().contains(dir.path().to_str().unwrap()));
        }
    }
    for att in &items[..2] {
        let key = att["blobDigest"].as_str().unwrap();
        assert!(
            content.contains(&format!("__peer_folders__/{key}")),
            "{content}"
        );
    }
    assert!(
        content.contains("this one was selected") && content.contains("image/png"),
        "{content}"
    );
    assert!(
        !content.contains("unrequested body")
            && !content.contains("unselected.txt")
            && !content.contains(dir.path().to_str().unwrap())
    );
    wait_for_answer(&home, "good-folders").await;
    assert_eq!(turns.load(Ordering::SeqCst), 1);
    // Replaying history must not reopen a selection, even before it moves.
    let historical = json!({"role":"user","content":"你看看呢？","attachments":&items[..2]});
    let projected = peer_project_agent::attachments::project_user_message_for_model_in_workspace(
        &home,
        &ws,
        &historical,
    )
    .unwrap()
    .to_string();
    assert!(projected.contains("actorcore") && !projected.contains("__peer_folders__"));
    // Moving a folder after delivery must not block unrelated text.
    fs::rename(&roots[0], dir.path().join("archived")).unwrap();
    let mut followup = request("after-folders", &[]);
    followup["text"] = json!("下一条普通消息");
    let next = rpc_call(&engine, submit, followup).await;
    assert_eq!(next["result"]["ok"], true, "{next}");
    wait_for_answer(&home, "after-folders").await;
    assert_eq!(turns.load(Ordering::SeqCst), 2);
    let second = seen.lock().unwrap()[1].clone();
    assert!(second.contains("下一条普通消息") && !second.contains("__peer_folders__"));
    shutdown_engine(&engine).await;
}

pub(super) async fn wait_for_answer(home: &Path, id: &str) {
    timeout(Duration::from_secs(22), async {
        loop {
            let n:i64=MatterKernelV10::open_live_readonly(home).unwrap().db_ref().query_row(
                "SELECT count(*) FROM turn_attempts a JOIN timeline_outbox t
                 ON t.entity_id=a.attempt_id AND t.deterministic_message_id=a.timeline_message_id
                 WHERE a.input_id=?1 AND a.state='answered' AND t.state='acked' AND t.purpose='answer'",
                [id],|r|r.get(0)).unwrap();
            if n==1 {break}
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }).await.unwrap_or_else(|_|panic!("reply did not settle for {id}"));
}
#[cfg(unix)]
pub(super) fn start_acp_fixture(
    home: &Path,
    repo: &Path,
    script: &str,
) -> (Arc<CoreEngine>, String, String, String) {
    use peer_protocol::{
        runtime_harness::{RuntimeBinding, RuntimeKind},
        runtime_manifest::RuntimeInstanceUpsertInput,
    };
    use peer_runtime::manifest::{ManifestCatalog, RuntimeInstanceStore, preset};
    use std::os::unix::fs::PermissionsExt;
    let fake = home.join("fake-acp");
    fs::write(&fake, script).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let store = RuntimeInstanceStore::new(home);
    let product = "antigravity_acp";
    let mut settings = preset(ManifestCatalog::get(product).unwrap()).settings;
    settings.binary_path = Some(fake.to_str().unwrap().into());
    let instance_id = settings.instance_id.clone();
    store
        .upsert(RuntimeInstanceUpsertInput {
            expected_revision: Some(store.list().unwrap().revision),
            instance: settings,
        })
        .unwrap();
    let engine = start_engine(home, "http://127.0.0.1:1".into());
    let (ws, bot, logical) = setup_workspace(home, repo, &engine);
    engine
        .project_host
        .host
        .set_direct_thread_runtime(
            &ws,
            Some(&logical),
            &RuntimeBinding {
                kind: RuntimeKind::Acp,
                instance_id: Some(instance_id),
                acp_product_id: Some(product.into()),
                model: Some("fixture-model".into()),
                ..Default::default()
            },
        )
        .unwrap();
    (engine, ws, bot, logical)
}

/// Match the external ACP route used by the desktop. The local peer only
/// receives labels. It must ask the real control server for each operation.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selected_folders_acp_reaches_control_tools_and_reads_only_the_requested_children() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let repo = root.path().join("project");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&repo).unwrap();
    let script = concat!(
        "#!/usr/bin/env python3\n",
        include_str!("../../../../peer-runtime/tests/fixtures/control-discovery.py"),
        r#"
import re, pathlib, urllib.request
if "--version" in sys.argv:
    print("fixture v2.4.5")
    sys.exit(0)
base = pathlib.Path(__file__).parent
session = "folder-session"
def record_error(kind, problem, tb):
    while tb.tb_next is not None:
        tb = tb.tb_next
    with (base / "checks").open("a") as f:
        f.write(kind.__name__ + " at " + str(tb.tb_lineno) + " HTTP " + str(getattr(problem, "code", "-")) + "\n")
sys.excepthook = record_error
def emit(**frame):
    print(json.dumps(dict(jsonrpc="2.0", **frame)), flush=True)
def check(step, success):
    with (base / "checks").open("a") as f:
        f.write(step + (" ok" if success else " failed") + "\n")
    assert success
for raw in sys.stdin:
    frame = json.loads(raw)
    method, reply, params = frame.get("method"), frame.get("id"), frame.get("params", {})
    if method == "initialize":
        emit(id=reply,result=dict(protocolVersion=1,agentCapabilities={"mcpCapabilities":{"http":True}},agentInfo={"name":"fixture","version":"2.4.5"}))
    elif method in ("session/load", "session/new"):
        if params["mcpServers"]:
            discover_control(params["mcpServers"])
        else:
            # CLI-first uses the same scoped control service. In libtest the
            # CLI binary is the test harness, so use the shared test client.
            discover_control([{"url": os.environ["PEER_CONTROL_MCP_ENDPOINT"]}], cli=True)
        emit(id=reply,result=dict(sessionId=session,models={"currentModelId":"fixture-model","availableModels":[{"modelId":"fixture-model","name":"Fixture"}]}))
    elif method == "session/prompt":
        text = "\n".join(block.get("text","") for block in params["prompt"])
        paths = list(dict.fromkeys(re.findall(r"__peer_folders__/[a-f0-9]{64}",text)))
        check("initial", len(paths)==2 and "actorcore_motions" in text and "actorcore" in text and "workspace list" in text and
              str(base.parent / "actorcore") not in text and "walk.txt" not in text and "sample-motion" not in text)
        client, url, headers = control_connection
        for i,path in enumerate(paths):
            for name,args,expected in [("list",dict(path=path),"run"),("read",dict(path=path+"/run/walk.txt"),"sample-motion-"+str(i)),
                                      ("search",dict(path=path,query="sample-motion"),"walk.txt")]:
                payload = dict(jsonrpc="2.0", id=10+i*3+["list","read","search"].index(name), method="tools/call", params=dict(name="workspace_"+name, arguments=args))
                req = urllib.request.Request(url, json.dumps(payload).encode(), headers)
                with client.open(req, timeout=5) as response:
                    data = json.dumps(json.load(response))
                check(name+str(i), expected in data and "private-fixture" not in data and "unrequested body" not in data and str(base.parent / "actorcore") not in data)
        emit(method="session/update", params={"sessionId":session, "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Read requested entries."}}})
        emit(id=reply,result=dict(stopReason="end_turn"))
    elif reply is not None:
        emit(id=reply,result={})
"#
    );
    let (engine, ws, bot, logical) = start_acp_fixture(&home, &repo, script);
    let mut files = Vec::new();
    for (i, name) in ["actorcore", "actorcore_motions"].into_iter().enumerate() {
        let dir = root.path().join(name);
        fs::create_dir_all(dir.join("run")).unwrap();
        fs::write(dir.join("run/walk.txt"), format!("sample-motion-{i}")).unwrap();
        fs::write(dir.join("other.txt"), "unrequested body").unwrap();
        fs::write(dir.join(".env"), "sample-motion-private-fixture").unwrap();
        let payload = json!({"workspaceId":ws,"path":dir,"id":format!("pick-{i}"),"name":name,"mimeType":"inode/directory"});
        let part = rpc_call(&engine, "attachments.ingest_path", payload).await;
        assert_eq!(part["result"]["ok"], true, "{part}");
        files.push(serde_json::from_value(part["result"]["attachment"].clone()).unwrap());
    }
    let id = "external-folders";
    let request = peer_contract::delivery_receipt::ScopedInputRequest {
        registration_id: bot,
        conversation_id: logical,
        input: peer_contract::conversation::SubmitInputRequest {
            workspace_id: ws,
            input_id: id.into(),
            surface: "desktop".into(),
            text: "你看看呢？".into(),
            attachments: files,
            quote_refs: vec![],
            answer_to: None,
            runtime_override: None,
        },
    };
    let submit = rpc_call(&engine, "project.bot.submitInput", json!(request)).await;
    assert_eq!(submit["result"]["ok"], true, "{submit}");
    wait_for_answer(&home, id).await;
    let checks = fs::read_to_string(home.join("checks")).unwrap_or_default();
    shutdown_engine(&engine).await;
    assert_eq!(
        checks,
        "initial ok\nlist0 ok\nread0 ok\nsearch0 ok\nlist1 ok\nread1 ok\nsearch1 ok\n"
    );
}
