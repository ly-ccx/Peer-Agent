//! Private unix streams only. Test configuration is never linked into production.
use super::*;
use tokio::net::{UnixListener, UnixStream};

#[test]
#[ignore = "invoked by joint_host in the isolated fixture"]
fn joint_cold() {
    let root = std::env::current_dir().unwrap();
    let snap = ModelConfigStore::new(&root).read_existing().unwrap();
    let raw: Value =
        serde_json::from_slice(&fs::read(root.join("llm-providers.json")).unwrap()).unwrap();
    assert_eq!(snap.value.to_string(), raw.to_string());
    let rows = crud::list_providers(&root).unwrap();
    let groups = crud::list_groups(&root).unwrap();
    for model in raw["models"].as_array().unwrap() {
        let ch = raw["channels"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == model["groupId"])
            .unwrap();
        for set in [&rows, &groups] {
            let row = set
                .iter()
                .find(|r| r["id"] == model["id"] && r["groupId"] == model["groupId"])
                .unwrap();
            for k in ["name", "baseUrl"] {
                assert_eq!(row[k], ch[k])
            }
            assert_eq!(row["model"], model["model"]);
            assert_eq!(
                row["isDefault"].as_bool().unwrap_or_default(),
                model["isDefault"].as_bool().unwrap_or_default()
            );
        }
    }
    println!("COLD {} {}", std::process::id(), raw);
}

fn record(engine: &CoreEngine, dest: &Path, key: &str) {
    let root = &engine.config.data_home;
    let raw = fs::read(root.join("llm-providers.json")).unwrap();
    fs::write(dest.join(format!("{key}.json")), &raw).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "server::directory::tests::joint::joint_cold",
            "--nocapture",
        ])
        .current_dir(root)
        .output()
        .unwrap();
    let log = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "{log} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let row = log
        .lines()
        .find_map(|s| s.split_once("COLD ").map(|x| x.1))
        .unwrap();
    let (pid, doc) = row.split_once(' ').unwrap();
    assert_ne!(pid, std::process::id().to_string());
    assert_eq!(
        doc,
        serde_json::from_slice::<Value>(&raw).unwrap().to_string()
    );
    println!(
        "snapshot={key} cold_pid={pid} bytes={} store+rows+groups=matched",
        raw.len()
    );
}

async fn relay(
    engine: Arc<CoreEngine>,
    socket: UnixStream,
    name: &str,
    case: &str,
    control: Arc<Control>,
    dest: &Path,
) {
    let (server, proxy) = tokio::io::duplex(1024 * 1024);
    let (r, w) = tokio::io::split(server);
    let task = tokio::spawn(serve_connection(engine.clone(), r, w));
    let (r, mut to_server) = tokio::io::split(proxy);
    let (reader, mut to_nsh) = socket.into_split();
    let mut from_server = BufReader::new(r).lines();
    let mut from_nsh = BufReader::new(reader).lines();
    let mut calls = 0;
    let mut events = 0;
    let mut pending = None;
    let mut writes = 0;
    let mut responses = 0;
    let mut first = Value::Null;
    let mut log = String::new();
    let mut reads = 0;
    let mut selections = 0;
    let mut selecting = None;
    let mut selected = 0;

    loop {
        tokio::select! {
            req=from_nsh.next_line()=>{
                let Some(line)=req.unwrap() else {break};
                let v:Value=serde_json::from_str(&line).unwrap();
                log.push_str(&format!("> {line}\n"));
                if v["method"]==READ_DIRECTORY {
                    // The test relay uses a private duplex connection. Supply
                    // only the result of bundle negotiation to the first client.
                    if case=="configured" && name=="A" && reads==0 {
                        let mut clients = engine.hub.clients.lock().unwrap();
                        let slot=clients.iter_mut().min_by_key(|(id,_)| **id).unwrap().1;
                        assert!(slot.initialized);
                        slot.receipt_query=true;
                        slot.scoped_input=true;
                    }
                    reads+=1;
                    if reads==2 {
                        if case=="noClosing"{engine.draining.store(true,Ordering::SeqCst);}
                        if case=="noDisconnect"{break;}
                        if case=="noUnauthorized" || case=="noMethod" {
                            let error=if case=="noUnauthorized"{crate::RpcError::unauthorized("Local Desktop host required").to_error_object()}else{crate::RpcError::method_not_found(READ_DIRECTORY).to_error_object()};
                            let stub=json!({"jsonrpc":"2.0","id":v["id"],"error":error});
                            log.push_str(&format!("! {stub}\n"));
                            to_nsh.write_all(format!("{stub}\n").as_bytes()).await.unwrap();
                            continue;
                        }
                        if case=="noIsolation"{engine.directory.freeze();}
                        if case=="noAuthority"{control.revoked.store(true,Ordering::SeqCst);}
                    }
                }
                if v["method"]==peer_contract::registry::PROVIDER_DIRECTORY_READ{selections+=1;}
                if v["method"]==READ_DIRECTORY && case.starts_with("old") {
                    if case=="oldTimeout" { continue; }
                    if case=="oldDisconnect" {break;}
                    let code = if case=="oldMissing" {-32601}else{-32603};
                    let stub=json!({"jsonrpc":"2.0","id":v["id"],"error":{"code":code,"message":"controlled legacy"}}).to_string();
                    log.push_str(&format!("! {stub}\n"));
                    to_nsh.write_all(format!("{stub}\n").as_bytes()).await.unwrap();
                    continue;
                }
                if case=="editsDefault" && v["method"]==peer_contract::registry::PROVIDER_SELECT {
                    let path=engine.config.data_home.join("llm-providers.json");
                    assert!(selecting.replace((v["id"].clone(),fs::read(&path).unwrap(),cold(&engine))).is_none());
                }
                if v["method"]==MUTATE_DIRECTORY{
                    calls+=1;
                    if case=="revoke"{control.revoked.store(true,Ordering::SeqCst);}
                    let p=&v["params"];
                    assert_eq!(p["operation"],calls);
                    assert_eq!(p["scope"],first["scope"]);
                    println!("client={name} op={calls} action={} initial_name_ref={} input={}", p["change"]["action"],p["target"]==first["groups"][0]["conditions"]["rename"],p["change"]);
                    assert!(pending.replace((v["id"].clone(),cold(&engine))).is_none());
                }
                to_server.write_all(format!("{line}\n").as_bytes()).await.unwrap();
            }
            reply=from_server.next_line()=>{
                let Some(line)=reply.unwrap() else{break};
                log.push_str(&format!("< {line}\n"));
                let v:Value=serde_json::from_str(&line).unwrap();
                if v["method"]==LLM_PROVIDERS_CHANGED {events+=1;}
                if v["result"]["access"].is_string() && first.is_null(){
                    first=v["result"].clone();
                    println!("client={name} access={}",first["access"]);
                }
                if v["result"]["access"]=="conditional" && reads==2 && matches!(case,"noReference"|"noAction"){
                    let mut altered=v.clone();
                    if case=="noReference"{altered["result"]["groups"][0]["conditions"]["rename"]=Value::Null;}
                    else{altered["result"]["actions"]=json!(["address"]);}
                    let accepted=peer_protocol::directory::matches_reply(READ_DIRECTORY,&json!({"version":"v1"}),&altered["result"]);
                    println!("synthetic {case} protocol_valid={accepted}");
                    assert_eq!(accepted,case=="noAction");
                    log.push_str(&format!("! {altered}\n"));
                    to_nsh.write_all(format!("{altered}\n").as_bytes()).await.unwrap();
                    continue;
                }
                if selecting.as_ref().is_some_and(|(id,_,_)|id==&v["id"]) {
                    let (_,bytes,snapshot)=selecting.take().unwrap();
                    selected+=1;
                    let path=engine.config.data_home.join("llm-providers.json");
                    let after=cold(&engine);
                    let raw=fs::read(path).unwrap();
                    if selected==1{
                        assert!(v.get("error").is_some(),"{v}");
                        assert_eq!(bytes,raw);
                        assert_eq!(snapshot,after);
                        assert_eq!(fs::read(dest.join("B-2.json")).unwrap(),raw);
                    }else{
                        assert_eq!(selected,2);
                        assert!(v["result"].is_array());
                        assert_ne!(bytes,raw);
                    }
                    println!("select={selected} error={} changed={}",v["error"]["code"],bytes!=raw);
                    record(&engine,dest,&format!("select-{selected}"));
                }
                if pending.as_ref().is_some_and(|(id,_)|id==&v["id"]){
                    let (_,before)=pending.take().unwrap();
                    let after=cold(&engine);
                    let outcome=&v["result"]["outcome"];
                    let changed=before!=after;
                    assert_eq!(changed,outcome["status"]=="committed");
                    if changed {writes+=1;}
                    responses+=1;
                    println!("client={name} reply={} reason={} defaults={} changed={changed}",outcome["status"],outcome["reason"],outcome["effects"]["defaults"]);
                    record(&engine,dest,&format!("{name}-{calls}"));
                    if case=="lost" {continue}
                    if case=="duplicateReply"||case=="largeReply"{
                        let altered=if case=="duplicateReply" {line.replacen('{',"{\"jsonrpc\":\"2.0\",",1)} else {format!("{}{line}"," ".repeat(4*1024*1024))};
                        log.push_str(&format!("! {case} len={}\n",altered.len()));
                        to_nsh.write_all(format!("{altered}\n").as_bytes()).await.unwrap();
                        continue;
                    }
                    if case=="late" {tokio::time::sleep(Duration::from_millis(250)).await;}
                }
                if to_nsh.write_all(format!("{line}\n").as_bytes()).await.is_err(){break}
            }
        }
    }
    fs::write(dest.join(format!("{name}.wire")), &log).unwrap();
    println!(
        "client={name} requests={calls} replies={responses} writes={writes} notifications={events}"
    );
    assert_eq!(responses, calls);
    println!("client={name} readDirectory={reads} readForEdit={selections}");
    if case.starts_with("edits") {
        let expected = match (case, name) {
            ("editsDefault", "A") => (0, 0, 2, 3),
            ("editsDefault", "B") => (2, 2, 0, 3),
            ("editsFive", "A") => (6, 5, 0, 6),
            ("editsFive", "B") => (1, 1, 0, 6),
            ("editsPending", "A") => (1, 1, 0, 1),
            ("editsPending", "B") => (0, 0, 0, 1),
            _ => panic!(),
        };
        assert_eq!((calls, writes, selected, events), expected);
        if case == "editsFive" && name == "A" {
            assert_eq!(
                fs::read(dest.join("B-1.json")).unwrap(),
                fs::read(dest.join("A-6.json")).unwrap()
            );
        }
    }
    if case.starts_with("no") && name == "A" {
        assert_eq!(
            (reads, selections),
            (
                2,
                if matches!(
                    case,
                    "noAuthority" | "noReference" | "noUnauthorized" | "noClosing" | "noDisconnect"
                ) {
                    1
                } else {
                    2
                }
            )
        );
        assert_eq!((calls, writes, events), (0, 0, 0));
    }
    if case.starts_with("old") && name == "A" {
        assert_eq!(
            log.matches("classic.llm.providers.readDirectory").count(),
            1
        );
        assert_eq!(
            log.matches("classic.llm.providers.readForEdit").count(),
            usize::from(case == "oldMissing")
        );
        assert_eq!(calls, 0);
    }
    if case == "default" {
        assert_eq!((calls, writes, events), (0, 0, 0));
    }
    if name == "A" && matches!(case, "largeReply" | "duplicateReply" | "lost" | "late") {
        assert_eq!((calls, writes, events), (1, 1, 1));
    }

    drop(to_server);
    task.abort();
}

#[tokio::test]
#[ignore = "requires a matching NSH lib test executable and a fresh private artifact directory"]
async fn joint_host() {
    let mut case = std::env::var("JOINT_CASE").unwrap();
    let unavailable = case == "configuredUnavailable";
    if unavailable {
        case = "configured".into();
    }
    let dest = std::path::PathBuf::from(std::env::var_os("JOINT_OUT").unwrap());
    fs::create_dir(&dest).unwrap();
    let mut doc = fixture();
    doc["channels"][0]["name"] = json!("Original");
    doc["channels"][1]["name"] = json!("Destination");
    if case != "noHeaders" {
        doc["channels"][0]
            .as_object_mut()
            .unwrap()
            .remove("customHeaders");
    }
    doc["channels"][1]["authMethod"] = json!("api_key");
    doc["channels"][1]["provider"] = json!("openai");
    doc["models"][1]["enabled"] = json!(false);
    if matches!(case.as_str(), "last" | "successor" | "empty" | "first") {
        doc["models"].as_array_mut().unwrap().remove(1);
    }
    if case == "backfill" {
        doc["models"][0]["model"] = json!("gpt-5.4");
    }
    if case == "successor" {
        doc["models"][0]["isDefault"] = json!(true);
        doc["models"][1]["isDefault"] = json!(false);
    }
    if matches!(case.as_str(), "empty" | "first") {
        doc["models"].as_array_mut().unwrap().remove(0);
    }
    if case.starts_with("edits") {
        doc=super::super::isolated::models(case=="editsDefault");
    }
    #[cfg(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    ))]
    if case == "configured" {
        doc = super::existing::configured();
        // The first displayed group has two rows but the file stores
        // the subscription and other rows with the same model name first.
        doc["channels"].as_array_mut().unwrap().rotate_right(1);
    }
    let (owner, control) = owner(&doc);
    let root = owner.access.home().to_owned();
    #[cfg(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    ))]
    if case == "configured" && !unavailable {
        super::existing::seed_joint_subscriptions(&root).await;
    }
    let config = CoreServerConfig::new("test", root.clone());
    let engine = CoreEngine::new(config, CancellationToken::new(), None).unwrap();
    let mut guard = Some(owner);
    if case != "default" && case != "configured" {
        *engine.directory.0.lock().unwrap() = guard.take();
    }
    let socket = tempfile::tempdir().unwrap();
    let listener = UnixListener::bind(socket.path().join("rpc")).unwrap();
    record(&engine, &dest, "before");
    let mut child = tokio::process::Command::new(std::env::var_os("JOINT_NSH").unwrap())
        .args([
            "--ignored",
            "--exact",
            "ui::conversation_tests::joint::joint_desktop",
            "--nocapture",
        ])
        .current_dir(socket.path())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    println!(
        "case={case} host={} NSH={:?}",
        std::process::id(),
        child.id()
    );
    let accept = || async {
        tokio::time::timeout(Duration::from_secs(10), listener.accept())
            .await
            .unwrap()
            .unwrap()
            .0
    };
    let serve = |name| {
        let (engine, control, dest, case) =
            (engine.clone(), control.clone(), dest.clone(), case.clone());
        let incoming = accept();
        async move { relay(engine, incoming.await, name, &case, control, &dest).await }
    };
    let ((), (), status) = tokio::time::timeout(Duration::from_secs(40), async {
        tokio::join!(biased;serve("A"),serve("B"),child.wait())
    })
    .await
    .unwrap();
    record(&engine, &dest, "after");
    let after = cold(&engine).1;
    println!(
        "after={} rows={} maintenance={} pending_oauth={:?} vault_occupied={}",
        after["channels"][0]["name"],
        after["models"].as_array().unwrap().len(),
        engine.llm.maintenance_attempts(),
        engine.llm.pending_oauth(),
        control.occupied.load(Ordering::SeqCst)
    );
    if case == "configured" {
        assert_eq!(after["channels"][0]["name"], "Renamed");
        assert_eq!(after["channels"][0]["groupId"], "group-6");
        assert_eq!(after["models"][9]["id"], "entry-6-1");
        assert_eq!(after["models"][9]["isDefault"], true);
        assert_eq!(after["models"][10]["groupId"], "group-6");
        assert_eq!(after["models"][10]["model"], "extra");
        assert_eq!(after["models"][0], doc["models"][0]);
        assert_eq!(after["channels"][1], doc["channels"][1]);
        assert_eq!(after["channels"][0]["spendBudget"]["monthlyLimitUsd"], "51");
    }
    if case == "editsPending" {
        assert_eq!(after["channels"][0]["name"], "B");
    }
    if case == "editsFive" {
        assert_eq!(after["channels"][0]["name"], "Another");
        assert_eq!(after["channels"][0]["baseUrl"], "https://a.invalid/v1");
    }
    if case == "editsDefault" {
        let defaults: Vec<_> = after["models"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["isDefault"] == true)
            .collect();
        assert_eq!(defaults.len(), 1);
        assert_eq!(defaults[0]["groupId"], "X");
        assert_eq!(defaults[0]["model"], "y");
        assert_ne!(defaults[0]["id"], "X");
    }
    if case.starts_with("copy") {
        assert_eq!(
            after["models"].as_array().unwrap().len(),
            if case == "copy" { 4 } else { 3 }
        );
        assert_eq!(after["models"][2]["isDefault"], true);
        if case == "copy" {
            assert_eq!(after["models"][3]["groupId"], "h");
            assert_eq!(after["models"][3]["model"], "one");
        }
    }
    if case == "budget" {
        assert_eq!(after["channels"][0]["spendBudget"]["monthlyLimitUsd"], "40");
    }
    if case == "select" {
        assert_eq!(after["models"][0]["isDefault"], true);
        assert_eq!(after["models"][2]["isDefault"], false);
    }
    assert_eq!(engine.llm.maintenance_attempts(), 0);
    assert!(engine.llm.pending_oauth().is_null());
    if case.starts_with("no")
        || case.starts_with("old")
        || matches!(case.as_str(), "default" | "revoke" | "aba" | "abaDelete")
    {
        assert_eq!(doc.to_string(), after.to_string());
    }
    assert!(!control.occupied.load(Ordering::SeqCst));
    engine.shutdown_and_drain().await;
    assert!(status.unwrap().success());
}

#[tokio::test]
async fn joint_wave1a_denial_including_legacy_add_and_direct_backfill() {
    use peer_runtime::model_config::models_catalog;
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    let file = home.join("llm-providers.json");
    let cancel = CancellationToken::new();
    for existing in [false, true] {
        if existing {
            fs::write(&file, fixture().to_string()).unwrap()
        }
        let state = || {
            let mut files = fs::read_dir(home)
                .unwrap()
                .map(|p| {
                    let p = p.unwrap().path();
                    (
                        p.clone(),
                        fs::read(&p).unwrap(),
                        fs::metadata(&p).unwrap().modified().unwrap(),
                    )
                })
                .collect::<Vec<_>>();
            files.sort();
            files
        };
        let before = state();
        for input in [
            json!({"name":"DeepSeek Direct","channelId":"deepseek","authMethod":"api_key","model":"deepseek-chat","apiKey":"synthetic"}),
            json!({"name":"OpenAI Direct","channelId":"openai","authMethod":"api_key","baseUrl":"https://api.openai.com/v1","model":"gpt-5.4","apiKey":"synthetic"}),
            json!({"name":"Custom Gateway","channelId":"openai-compatible","authMethod":"api_key","baseUrl":"http://127.0.0.1:9999/v1","model":"demo-model","apiKey":"synthetic"}),
        ] {
            assert_eq!(
                crud::add_provider(home, &input, &cancel).await.unwrap_err(),
                "DIRECTORY_ISOLATION_REQUIRED"
            );
            assert_eq!(state(), before);
        }
        assert_eq!(
            models_catalog::backfill_missing_pricing(home, &cancel)
                .await
                .unwrap_err(),
            "DIRECTORY_ISOLATION_REQUIRED"
        );
        assert_eq!(state(), before);
        for denied in [
            crud::add_model(home, "g", &json!({"model":"deepseek-reasoner"}), &cancel).await,
            crud::set_default(home, "g", &cancel).await,
            crud::duplicate_provider(home, "g", &cancel).await,
            crud::remove_group(home, "g", &cancel).await,
        ] {
            assert_eq!(denied.unwrap_err(), "CONDITIONAL_EDIT_REQUIRED");
            assert_eq!(state(), before);
        }
        println!(
            "existing={existing} add=3 backfill=1 dependent=4 all denied before filesystem changes"
        );
    }
}

#[tokio::test]
async fn joint_wave1a_usage_existing_gateway() {
    use peer_runtime::model_config::account_usage;
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    let doc = json!({"version":2,"channels":[{"id":"g","groupId":"g","name":"Custom Gateway","channelId":"openai-compatible","authMethod":"api_key","baseUrl":"http://127.0.0.1:9999/v1"}],"models":[{"id":"m","groupId":"g","model":"demo-model","isDefault":true,"enabled":true}]});
    let file = home.join("llm-providers.json");
    fs::write(&file, doc.to_string()).unwrap();
    fs::create_dir(home.join("usage")).unwrap();
    let row = json!({"at":"2026-12-18T10:00:00Z","modelProviderId":"m","groupId":"g","inputTokens":1200,"outputTokens":300,"cacheReadTokens":100,"cacheWriteTokens":0,"estimatedCostUsd":0.015,"providerRequestCount":2});
    fs::write(home.join("usage/requests.jsonl"), format!("{row}\n")).unwrap();
    let usage =
        account_usage::fetch_account_usage(home, "m", false, &CancellationToken::new()).await;
    assert_eq!(usage["status"], "unsupported");
    assert_eq!(usage["localUsage"]["requests"], 2);
    assert_eq!(usage["localUsage"]["inputTokens"], 1200);
    assert_eq!(usage["localUsage"]["outputTokens"], 300);
    assert_eq!(usage["localUsage"]["estimatedCostUsd"], 0.015);
    assert_eq!(usage["unavailable"].as_array().unwrap().len(), 3);
    assert_eq!(fs::read_to_string(file).unwrap(), doc.to_string());
}

#[tokio::test]
async fn joint_wave1a_backfill_existing_openai_and_domestic() {
    let doc = json!({"version":2,"channels":[
        {"id":"g","groupId":"g","name":"OpenAI Direct","channelId":"openai","authMethod":"api_key","baseUrl":"https://api.openai.com/v1"},
        {"id":"d","groupId":"d","name":"DeepSeek Direct","channelId":"deepseek","authMethod":"api_key"}],
        "models":[{"id":"m","groupId":"g","model":"gpt-5.4","isDefault":true,"enabled":true},
                  {"id":"cny","groupId":"d","model":"deepseek-chat","currency":"CNY","inputPrice":2,"outputPrice":8,"pricingSource":"manual","metadataSource":"manual"}]});
    let (engine, mut a, mut b) = start(&doc).await;
    let method = "classic.llm.pricing.backfill";
    let before = cold(&engine);
    let first = a.request(method, json!({})).await;
    let (rev, after) = cold(&engine);
    println!(
        "first={first} rates={} {} domestic={}",
        after["models"][0]["inputPrice"],
        after["models"][0]["outputPrice"],
        after["models"][1]["currency"]
    );
    assert_eq!(first["result"]["updated"], 1);
    assert_ne!(rev, before.0);
    for key in ["inputPrice", "outputPrice"] {
        assert!(after["models"][0][key].is_number());
    }
    assert_eq!(after["models"][1], doc["models"][1]);
    assert_eq!(after["channels"], doc["channels"]);
    let second = a.request(method, json!({})).await;
    assert_eq!(second["result"]["updated"], 0);
    assert_eq!((rev, after), cold(&engine));
    a.read().await;
    b.read().await;
    assert_eq!((a.events, b.events), (1, 1));
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn joint_wave1a_credential_free_groups() {
    let doc = json!({"version":2,"channels":[],"models":[]});
    let (engine, mut a, mut b) = start(&doc).await;
    let first = a.read().await;
    let result=a.edit(&first,&first["create"],json!({"action":"create","name":"Direct","channelId":"openai-compatible","baseUrl":"https://isolated.invalid/v1","model":"deepseek-chat"})).await;
    assert_eq!(result["status"], "committed", "{result}");
    let gid = &result["effects"]["groupId"];
    let original = &result["effects"]["added"][0];
    assert_eq!(result["effects"]["defaults"], json!([original]));
    let raw = cold(&engine).1;
    assert!(raw["channels"][0].get("apiKey").is_none());
    assert_eq!(raw["channels"][0]["apiKeyConfigured"], false);
    let v = a.read().await;
    let add = a
        .edit(
            &v,
            &v["groups"][0]["conditions"]["complete"],
            json!({"action":"addModel","model":"deepseek-reasoner"}),
        )
        .await;
    assert_eq!(add["status"], "committed");
    let id = add["effects"]["added"][0].as_str().unwrap();
    let view = a
        .request("classic.llm.providers.readForEdit", json!({}))
        .await;
    let reply = a
        .request(
            "classic.llm.providers.select",
            json!({"id":id,"groupId":gid,"expected":view["result"]["conditions"][id]["complete"]}),
        )
        .await;
    assert_eq!(reply["result"][1]["isDefault"], true);
    let groups = crud::list_groups(&engine.config.data_home).unwrap();
    assert_eq!(groups.len(), 2);
    assert!(groups.iter().all(|g| g["groupId"] == *gid));
    let v = a.read().await;
    let dup = a
        .edit(
            &v,
            &v["groups"][0]["rows"][0]["conditions"]["complete"],
            json!({"action":"copyNew","name":"Copy"}),
        )
        .await;
    assert_eq!(dup["status"], "committed");
    assert_eq!(dup["effects"]["defaults"], json!([id]));
    assert_eq!(cold(&engine).1["models"].as_array().unwrap().len(), 3);
    let v = a.read().await;
    let rm = a
        .edit(
            &v,
            &v["groups"][0]["conditions"]["complete"],
            json!({"action":"removeGroup"}),
        )
        .await;
    assert_eq!(rm["status"], "committed");
    assert_eq!(rm["effects"]["defaults"], dup["effects"]["added"]);
    let raw = cold(&engine).1;
    assert_eq!(raw["models"].as_array().unwrap().len(), 1);
    assert_eq!(raw["models"][0]["groupId"], dup["effects"]["groupId"]);
    a.read().await;
    b.read().await;
    assert_eq!((a.events, b.events), (5, 5));
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn joint_bad_mutation_frames_never_consume_the_operation() {
    let (engine, mut a, mut b) = start(&fixture()).await;
    let before = cold(&engine);
    let view = a.read().await;
    let target = &view["groups"][0]["conditions"]["complete"];
    for fault in ["duplicate", "oversized"] {
        let req=json!({"jsonrpc":"2.0","id":a.id+1,"method":MUTATE_DIRECTORY,"params":{"version":"v1","scope":view["scope"],"operation":1,"target":target,"change":{"action":"removeGroup"}}}).to_string();
        let wire = if fault == "duplicate" {
            req.replacen("\"operation\":1", r#""operation":1,"oper\u0061tion":1"#, 1)
        } else {
            format!("{}{req}", " ".repeat(16384))
        };
        assert_ne!(wire, req);
        let reply = a.send(wire).await;
        assert_eq!(reply["error"]["code"], -32602);
        assert_eq!(before, cold(&engine));
        assert_eq!(a.read().await["nextOperation"], 1);
        b.read().await;
        assert_eq!((a.events, b.events), (0, 0));
        println!("bad request {fault} rejected before operation consumption");
    }
    assert_eq!(
        a.edit(&view, target, json!({"action":"removeGroup"})).await["status"],
        "committed"
    );
    engine.shutdown_and_drain().await;
}
