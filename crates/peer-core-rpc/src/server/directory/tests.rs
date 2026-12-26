use super::*;
use crate::server::{CoreEngine, CoreServerConfig, serve_connection};
use peer_contract::registry::{LLM_PROVIDERS_CHANGED, MUTATE_DIRECTORY, READ_DIRECTORY};
use serde_json::json;
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

#[derive(Default)]
struct Control {
    revoked: AtomicBool,
    occupied: AtomicBool,
    epoch: AtomicU64,
}
struct PrivateRoot {
    root: tempfile::TempDir,
    control: Arc<Control>,
}
impl Isolation for PrivateRoot {
    fn home(&self) -> &Path {
        self.root.path()
    }
    fn authority(&self, _: Uuid) -> Result<u64, Reason> {
        if self.control.revoked.load(Ordering::SeqCst) {
            Err(Reason::Denied)
        } else {
            Ok(self.control.epoch.load(Ordering::SeqCst))
        }
    }
    fn empty_vault(&self) -> bool {
        !self.control.occupied.load(Ordering::SeqCst)
    }
}
fn fixture() -> Value {
    json!({"version":2,"future":{"untouched":[null,true,3]},"channels":[
        {"id":"g","groupId":"g","name":"N","channelId":"openai-compatible","provider":"openai","authMethod":"api_key","baseUrl":"https://a.invalid/v1","spendBudget":{"monthlyLimitUsd":"20"},"extra":{"a":1,"b":2},"z":0.0,"customHeaders":{"X-Probe":"a","x-probe":"b","X-Number":0.0}},
        {"id":"h","name":"H","channelId":"openai-compatible","baseUrl":"https://h.invalid/v1"}],
        "models":[{"id":"g","groupId":"g","model":"one","isDefault":false},{"id":"n","groupId":"g","model":"two","enabled":true},{"id":"z","groupId":"h","model":"three","isDefault":true}]})
}
fn owner(doc: &Value) -> (Owner, Arc<Control>) {
    let root = tempfile::tempdir().unwrap();
    let control = Arc::new(Control::default());
    fs::write(root.path().join("llm-providers.json"), doc.to_string()).unwrap();
    let revision = ModelConfigStore::new(root.path())
        .read_existing()
        .unwrap()
        .source_revision;
    (
        Owner {
            revision,
            isolation: Box::new(PrivateRoot {
                root,
                control: control.clone(),
            }),
            sessions: HashMap::new(),
            frozen: false,
        },
        control,
    )
}
struct Client {
    id: u64,
    events: usize,
    writes: usize,
    reader: BufReader<ReadHalf<DuplexStream>>,
    writer: WriteHalf<DuplexStream>,
}
impl Client {
    async fn new(engine: &Arc<CoreEngine>) -> Self {
        let (srv, cli) = tokio::io::duplex(65536);
        let (r, w) = tokio::io::split(srv);
        tokio::spawn(serve_connection(engine.clone(), r, w));
        let (reader, writer) = tokio::io::split(cli);
        let mut c = Self {
            id: 0,
            events: 0,
            writes: 0,
            reader: BufReader::new(reader),
            writer,
        };
        let init = c
            .request(
                "core.initialize",
                json!({"protocolVersion":1,"client":{"name":"isolated","version":"1"}}),
            )
            .await;
        assert!(init.get("result").is_some(), "{init}");
        c
    }
    async fn request(&mut self, method: &str, params: Value) -> Value {
        if method == MUTATE_DIRECTORY {
            self.writes += 1;
        }
        let wire = json!({"jsonrpc":"2.0","method":method,"id":self.id+1,"params":params});
        self.send(wire.to_string()).await
    }
    async fn send(&mut self, mut wire: String) -> Value {
        self.id += 1;
        wire.push('\n');
        self.writer.write_all(wire.as_bytes()).await.unwrap();
        loop {
            let mut line = String::new();
            let count =
                tokio::time::timeout(Duration::from_secs(5), self.reader.read_line(&mut line))
                    .await
                    .unwrap()
                    .unwrap();
            assert_ne!(count, 0);
            let msg: Value = serde_json::from_str(&line).unwrap();
            if msg["method"] == LLM_PROVIDERS_CHANGED {
                self.events += 1;
                continue;
            }
            if msg.get("method").is_some() {
                continue;
            }
            assert_eq!(msg["id"], self.id, "{msg}");
            return msg;
        }
    }
    async fn read(&mut self) -> Value {
        let msg = self.request(READ_DIRECTORY, json!({"version":"v1"})).await;
        assert!(msg.get("result").is_some(), "{msg}");
        msg["result"].clone()
    }
    async fn edit(&mut self, view: &Value, target: &Value, change: Value) -> Value {
        assert!(target.is_string(), "{view}");
        let req = json!({"version":"v1","scope":view["scope"],"operation":view["nextOperation"],"target":target,"change":change});
        let msg = self.request(MUTATE_DIRECTORY, req.clone()).await;
        assert!(
            peer_protocol::directory::matches_reply(MUTATE_DIRECTORY, &req, &msg["result"]),
            "{msg}"
        );
        msg["result"]["outcome"].clone()
    }
}
async fn start(doc: &Value) -> (Arc<CoreEngine>, Client, Client) {
    let (owner, _) = owner(doc);
    let config = CoreServerConfig::new("test", owner.isolation.home().to_owned());
    let engine = CoreEngine::new(config, CancellationToken::new(), None).unwrap();
    *engine.directory.0.lock().unwrap() = Some(owner);
    let a = Client::new(&engine).await;
    let b = Client::new(&engine).await;
    (engine, a, b)
}
fn cold(engine: &CoreEngine) -> (String, Value) {
    let snap = ModelConfigStore::new(&engine.config.data_home)
        .read_existing()
        .unwrap();
    (snap.source_revision, snap.value)
}
#[tokio::test]
async fn directory_old_deletions_and_positive_controls() {
    for case in [
        "sealchange",
        "rowRemove",
        "sealdelete",
        "sealrecreate",
        "sealnormal",
        "rowNormal",
    ] {
        let mut doc = fixture();
        doc["models"].as_array_mut().unwrap().remove(1);
        let (engine, mut a, mut b) = start(&doc).await;
        let v = a.read().await;
        let w = b.read().await;
        let group = &w["groups"][0];
        let replaced = matches!(case, "sealchange" | "rowRemove");
        let deleted = matches!(case, "sealdelete" | "sealrecreate");
        if replaced {
            let r = b
                .edit(
                    &w,
                    &group["rows"][0]["conditions"]["complete"],
                    json!({"action":"changeModel","model":"replacement"}),
                )
                .await;
            assert_eq!(r["status"], "committed", "{r}");
        }
        if deleted {
            let r = b
                .edit(
                    &w,
                    &group["conditions"]["complete"],
                    json!({"action":"removeGroup"}),
                )
                .await;
            assert_eq!(r["status"], "committed");
            if case == "sealrecreate" {
                let nw = b.read().await;
                let r=b.edit(&nw,&nw["create"],json!({"action":"create","name":"N","channelId":"openai-compatible","model":"one","baseUrl":"https://a.invalid/v1"})).await;
                assert_eq!(r["status"], "committed", "{r}");
                assert_ne!(r["effects"]["groupId"], "g");
            }
        }
        a.read().await; // A newer view must not silently re-sign the old menu.
        let before = cold(&engine);
        let events = a.events;
        let (target, action) = if case.starts_with("row") {
            (
                &v["groups"][0]["rows"][0]["conditions"]["complete"],
                "removeRow",
            )
        } else {
            (&v["groups"][0]["conditions"]["complete"], "removeGroup")
        };
        let reply = a.edit(&v, target, json!({"action":action})).await;
        let mut c = Client::new(&engine).await;
        let seen = c.read().await;
        let after = cold(&engine);
        a.read().await;
        let accepted = !(deleted || replaced);
        assert_eq!(a.writes, 1);
        assert_eq!(a.events - events, usize::from(accepted));
        assert_eq!(before == after, !accepted);
        if accepted {
            assert_eq!(reply["status"], "committed");
            assert_eq!(reply["effects"]["removed"], json!(["g"]));
            assert_eq!(reply["effects"]["defaults"], json!(["z"]));
            if case == "rowNormal" {
                assert_eq!(seen["groups"][0]["rows"], json!([]));
                assert_eq!(after.1["channels"], doc["channels"]);
            } else {
                assert_eq!(seen["groups"].as_array().unwrap().len(), 1);
                assert!(reply["effects"]["group"].is_null());
            }
        } else {
            assert_eq!(reply, json!({"status":"rejected","reason":"stale"}));
            if replaced {
                assert_eq!(seen["groups"][0]["rows"][0]["model"], "replacement");
            }
            if case == "sealrecreate" {
                assert_eq!(seen["groups"][1]["name"], "N");
                assert_ne!(seen["groups"][1]["id"], "g");
            }
        }
        println!(
            "{case} requests={} events={} changed={} channels={} rows={} status={}",
            a.writes,
            a.events - events,
            before != after,
            after.1["channels"].as_array().unwrap().len(),
            after.1["models"].as_array().unwrap().len(),
            reply["status"]
        );
        engine.shutdown_and_drain().await;
    }
}
#[tokio::test]
async fn directory_first_last_reverse_and_independent_leaves() {
    for reverse in [false, true] {
        for i in [0, 1] {
            for first_name in [true, false] {
                let mut doc = fixture();
                if reverse {
                    doc["models"].as_array_mut().unwrap().swap(0, 1)
                }
                let (engine, mut a, mut b) = start(&doc).await;
                let va = a.read().await;
                let vb = b.read().await;
                let mut current = doc.clone();
                for (client, v, name) in [(&mut a, &va, first_name), (&mut b, &vb, !first_name)] {
                    let (kind, field, value) = if name {
                        ("rename", "name", "New")
                    } else {
                        ("address", "baseUrl", "https://b.invalid/v1")
                    };
                    let target = &v["groups"][0]["rows"][i]["conditions"][kind];
                    let out = client
                        .edit(v, target, json!({"action":kind,(field):value}))
                        .await;
                    assert_eq!(out["status"], "committed", "{out}");
                    let group = &out["effects"]["group"];
                    assert_eq!(group[field], value);
                    assert!(group["rows"][i]["conditions"][kind].is_string());
                    assert!(group["conditions"][if name { "address" } else { "rename" }].is_null());
                    current["channels"][0][field] = json!(value);
                    assert_eq!(cold(&engine).1.to_string(), current.to_string());
                    let views = crud::list_providers(&engine.config.data_home).unwrap();
                    assert!(
                        views
                            .iter()
                            .filter(|row| row["groupId"] == "g")
                            .all(|r| r[field] == value)
                    );
                    let mut c = Client::new(&engine).await;
                    assert_eq!(c.read().await["groups"][0][field], value);
                    println!("A03 reverse={reverse} row={i} {field} stored=reply=cold={value}");
                }
                a.read().await;
                b.read().await;
                assert_eq!((a.events, b.events, a.writes, b.writes), (2, 2, 1, 1));
                let before = cold(&engine);
                let mut stale = va.clone();
                stale["nextOperation"] = json!(2);
                let leaf = if first_name { "rename" } else { "address" };
                let change = if first_name {
                    json!({"action":"rename","name":"N"})
                } else {
                    json!({"action":"address","baseUrl":"https://a.invalid/v1"})
                };
                assert_eq!(
                    a.edit(&stale, &va["groups"][0]["conditions"][leaf], change)
                        .await["reason"],
                    "stale"
                );
                assert_eq!(before, cold(&engine));
                engine.shutdown_and_drain().await;
            }
        }
    }
}

#[tokio::test]
async fn directory_old_frames_and_shared_hosts_cannot_write_or_start_maintenance() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("llm-providers.json");
    let config = CoreServerConfig::new("test", root.path().to_owned());
    let engine = CoreEngine::new(config, CancellationToken::new(), None).unwrap();
    let mut a = Client::new(&engine).await;
    let error = a.request(READ_DIRECTORY, json!({"version":"v1"})).await;
    assert!(error.get("error").is_some());
    assert!(!file.exists());
    fs::write(&file, fixture().to_string()).unwrap();
    let before = cold(&engine);
    let v = a.read().await;
    assert_eq!(v["access"], "readOnly");
    assert_eq!(v["reason"], "isolationRequired");
    assert!(v["groups"][0]["conditions"]["complete"].is_null());
    for suffix in [
        "add",
        "add_model",
        "update",
        "duplicate",
        "duplicate_model",
        "remove",
        "remove_group",
        "set_default",
        "applyChanges",
    ] {
        let error = a
            .request(
                &format!("classic.llm.providers.{suffix}"),
                json!({"id":"g","groupId":"g","patch":{"model":"new"},"condition":"forged"}),
            )
            .await;
        assert_eq!(error["error"]["code"], -32600, "{suffix} {error}");
    }
    for suffix in ["list", "groups"] {
        let msg = a
            .request(&format!("classic.llm.providers.{suffix}"), json!({}))
            .await;
        assert!(msg["result"].is_array(), "{msg}");
    }
    let bad = a.request(READ_DIRECTORY, json!({"version":"v2"})).await;
    assert_eq!(bad["error"]["code"], -32602);
    let invalid = format!(
        r#"{{"jsonrpc":"2.0","id":{},"method":"{}","params":{{"version":"v1","ver\u0073ion":"v1"}}}}"#,
        a.id + 1,
        READ_DIRECTORY
    );
    assert_eq!(a.send(invalid).await["error"]["code"], -32602);
    let req = json!({"version":"v1","scope":"not-authority","target":"g","operation":1,"change":{"action":"removeGroup"}});
    let denied = a.request(MUTATE_DIRECTORY, req).await;
    assert_eq!(denied["result"]["outcome"]["reason"], "isolationRequired");
    assert_eq!(before, cold(&engine));
    assert_eq!(a.events, 0);
    engine.shutdown_and_drain().await;
}

fn caller<'a>(path: &'a Path, cancel: &'a CancellationToken) -> Caller<'a> {
    Caller {
        home: path,
        connection: Uuid::new_v4(),
        stop: cancel,
        deadline: Instant::now() + Duration::from_secs(20),
    }
}
fn request(
    view: &DirectoryView,
    change: Change,
    target: impl FnOnce(&DirectoryGroup) -> &Option<String>,
) -> DirectoryMutation {
    let DirectoryView::Conditional {
        groups,
        scope,
        next_operation,
        ..
    } = view
    else {
        panic!("read only")
    };
    DirectoryMutation {
        scope: scope.clone(),
        operation: *next_operation,
        version: Version::V1,
        target: target(&groups[0]).clone().unwrap(),
        change,
    }
}
#[test]
fn directory_scopes_replay_busy_cancel_revoke_and_unknown_sources() {
    for fault in [
        "cancel",
        "deadline",
        "revoke",
        "epoch",
        "vault",
        "same-bytes",
        "version",
        "header",
        "account",
        "hidden",
        "zero",
        "member",
        "busy",
        "cross",
        "gap",
        "disconnect",
        "takeover",
        "import",
    ] {
        let (o, control) = owner(&fixture());
        let root = o.isolation.home().to_owned();
        let file = root.join("llm-providers.json");
        let service = Directory(Mutex::new(Some(o)));
        let token = CancellationToken::new();
        let mut c = caller(&root, &token);
        let view = service.read(&c).unwrap();
        let mut req = request(
            &view,
            Change::Rename {
                name: "Changed".into(),
            },
            |g| &g.conditions.rename,
        );
        let mut held = None;
        match fault {
            "cancel" => token.cancel(),
            "deadline" => c.deadline = Instant::now(),
            "revoke" => control.revoked.store(true, Ordering::SeqCst),
            "epoch" => control.epoch.store(2, Ordering::SeqCst),
            "vault" => control.occupied.store(true, Ordering::SeqCst),
            "busy" => {
                held = Some(
                    ModelConfigStore::new(&root)
                        .begin(Duration::ZERO, None)
                        .unwrap(),
                )
            }
            "cross" => {
                c.connection = Uuid::new_v4();
                service.read(&c).unwrap();
            }
            "gap" => req.operation += 1,
            "disconnect" => service.disconnect(c.connection),
            "takeover" | "import" => service.freeze(),
            _ => {
                let mut doc = fixture();
                match fault {
                    "version" => doc["version"] = json!(12),
                    "account" => doc["channels"][0]["accountId"] = json!("other"),
                    "header" => {
                        doc["channels"][0]["customHeaders"] =
                            json!({"x-probe":"b","X-Probe":"a","X-Number":0.0})
                    }
                    "hidden" => doc["models"][1]["provider"] = json!("qoder"),
                    "zero" => doc["channels"][0]["z"] = json!(-0.0),
                    "member" => doc["models"][1]["id"] = json!("new"),
                    "same-bytes" => (),
                    _ => unreachable!(),
                }
                let replacement = root.join("replacement");
                fs::write(&replacement, doc.to_string()).unwrap();
                fs::rename(replacement, &file).unwrap();
            }
        }
        let original = fs::read(&file).unwrap();
        let out = service.mutate(&c, &req).outcome;
        assert!(matches!(out, Outcome::Rejected { .. }), "{fault} {out:?}");
        assert_eq!(original, fs::read(&file).unwrap());
        drop(held);
        assert!(matches!(
            service.mutate(&c, &req).outcome,
            Outcome::Rejected { .. }
        ));
        println!("fault={fault} {out:?} config unchanged");
    }
}

#[test]
fn directory_leaf_aba_noop_and_lost_reply() {
    let (o, _) = owner(&fixture());
    let home = o.isolation.home().to_owned();
    let s = Directory(Mutex::new(Some(o)));
    let cancel = CancellationToken::new();
    let a = caller(&home, &cancel);
    let b = caller(&home, &cancel);
    let av = s.read(&a).unwrap();
    let bv = s.read(&b).unwrap();
    let rename = |v, name: &str| {
        request(v, Change::Rename { name: name.into() }, |g| {
            &g.conditions.rename
        })
    };
    let start = ModelConfigStore::new(&home)
        .read_existing()
        .unwrap()
        .source_revision;
    let mut req = rename(&bv, "N");
    assert_eq!(s.mutate(&b, &req).outcome, Outcome::Unchanged {});
    assert_eq!(
        start,
        ModelConfigStore::new(&home)
            .read_existing()
            .unwrap()
            .source_revision
    );
    req.change = Change::Rename { name: "B".into() };
    assert_eq!(
        s.mutate(&b, &req).outcome,
        Outcome::Rejected {
            reason: Reason::Sequence
        }
    );
    req.operation += 1;
    let Outcome::Committed { effects } = s.mutate(&b, &req).outcome else {
        panic!()
    };
    assert_eq!(
        s.mutate(&b, &req).outcome,
        Outcome::Rejected {
            reason: Reason::Sequence
        }
    );
    req.operation += 1;
    req.target = effects.group.unwrap().conditions.rename.unwrap();
    req.change = Change::Rename { name: "N".into() };
    assert!(matches!(
        s.mutate(&b, &req).outcome,
        Outcome::Committed { .. }
    ));
    assert_eq!(
        s.mutate(&a, &rename(&av, "stale")).outcome,
        Outcome::Rejected {
            reason: Reason::Stale
        }
    );
    assert_eq!(
        ModelConfigStore::new(&home).read_existing().unwrap().value,
        fixture()
    );
}

#[test]
fn directory_empty_members_copy_defaults_and_unsupported_compensation() {
    let (o, _) = owner(&fixture());
    let home = o.isolation.home().to_owned();
    let s = Directory(Mutex::new(Some(o)));
    let token = CancellationToken::new();
    let a = caller(&home, &token);
    let v = s.read(&a).unwrap();
    let DirectoryView::Conditional { groups, .. } = &v else {
        panic!()
    };
    let copy = request(
        &v,
        Change::CopyRow {
            destination: groups[1].conditions.complete.clone().unwrap(),
        },
        |g| &g.rows[0].conditions.complete,
    );
    let Outcome::Committed { effects } = s.mutate(&a, &copy).outcome else {
        panic!()
    };
    assert_eq!(effects.group_id, "h");
    assert_eq!(effects.added.len(), 1);
    let v = s.read(&a).unwrap();
    let new = request(
        &v,
        Change::CopyNew {
            name: "clone".into(),
        },
        |g| &g.rows[0].conditions.complete,
    );
    let Outcome::Committed { effects } = s.mutate(&a, &new).outcome else {
        panic!()
    };
    assert_eq!(effects.defaults, ["z"]);
    assert!(effects.compensation.is_none());
    let read = || ModelConfigStore::new(&home).read_existing().unwrap().value;
    assert!(read()["channels"][2].get("spendBudget").is_none());
    let no = request(&s.read(&a).unwrap(), Change::Compensate {}, |g| {
        &g.conditions.complete
    });
    assert_eq!(
        s.mutate(&a, &no).outcome,
        Outcome::Rejected {
            reason: Reason::Unsupported
        }
    );
    for _ in 0..2 {
        let req = request(&s.read(&a).unwrap(), Change::RemoveRow {}, |g| {
            &g.rows[0].conditions.complete
        });
        assert!(matches!(
            s.mutate(&a, &req).outcome,
            Outcome::Committed { .. }
        ));
    }
    let v = s.read(&a).unwrap();
    let req = request(
        &v,
        Change::AddModel {
            model: "new".into(),
        },
        |g| {
            assert!(g.rows.is_empty());
            &g.conditions.complete
        },
    );
    let Outcome::Committed { effects } = s.mutate(&a, &req).outcome else {
        panic!()
    };
    assert_eq!(effects.group.unwrap().rows.len(), 1);
    let mut req = request(&s.read(&a).unwrap(), Change::RemoveGroup {}, |g| {
        &g.conditions.complete
    });
    let DirectoryView::Conditional { groups, .. } = s.read(&a).unwrap() else {
        panic!()
    };
    req.target = groups[1].conditions.complete.clone().unwrap();
    let Outcome::Committed { effects } = s.mutate(&a, &req).outcome else {
        panic!()
    };
    assert_eq!(
        effects.defaults,
        [read()["models"][0]["id"].as_str().unwrap().to_owned()]
    );
    assert_eq!(effects.removed.len(), 2);
}

#[tokio::test]
async fn j4_channel_storage_and_all_cold_projections() {
    for layout in ["mn", "nm", "disabled-tail"] {
        for pos in [0, 1] {
            for (kind, change) in [
                ("rename", json!({"action":"rename","name":"P"})),
                (
                    "address",
                    json!({"action":"address","baseUrl":"https://b.invalid/v1"}),
                ),
                (
                    "complete",
                    json!({"action":"editChannel","name":"P","baseUrl":"https://b.invalid/v1"}),
                ),
            ] {
                let mut doc = fixture();
                doc["models"][0]["id"] = json!("m");
                if layout == "nm" {
                    doc["models"].as_array_mut().unwrap().swap(0, 1)
                }
                if layout == "disabled-tail" {
                    doc["models"][1]["enabled"] = json!(false)
                }
                let (engine, mut a, mut b) = start(&doc).await;
                let v = a.read().await;
                let target = &v["groups"][0]["rows"][pos]["conditions"][kind];
                let mut expected = doc.clone();
                for field in ["name", "baseUrl"] {
                    if let Some(value) = change.get(field) {
                        expected["channels"][0][field] = value.clone();
                    }
                }
                let outcome = a.edit(&v, target, change).await;
                assert_eq!(outcome["status"], "committed", "{outcome}");
                let group = &outcome["effects"]["group"];
                let channel = &expected["channels"][0];
                let check = |g: &Value| {
                    assert_eq!(g["name"], channel["name"]);
                    assert_eq!(g["baseUrl"], channel["baseUrl"]);
                };
                check(group);
                assert_eq!(
                    outcome["effects"]["changed"],
                    json!([doc["models"][0]["id"], doc["models"][1]["id"]])
                );
                let home = &engine.config.data_home;
                let raw = cold(&engine).1;
                assert_eq!(raw.to_string(), expected.to_string());
                for items in [
                    crud::list_groups(home).unwrap(),
                    crud::list_providers(home).unwrap(),
                ] {
                    let rows: Vec<_> = items.iter().filter(|r| r["groupId"] == "g").collect();
                    assert_eq!(rows.len(), 2);
                    for (i, row) in rows.into_iter().enumerate() {
                        check(row);
                        assert_eq!(row["id"], doc["models"][i]["id"]);
                        assert_eq!(row["model"], doc["models"][i]["model"]);
                    }
                }
                let mut c = Client::new(&engine).await;
                let seen = c.read().await;
                check(&seen["groups"][0]);
                assert_eq!(seen["groups"][0]["rows"].as_array().unwrap().len(), 2);
                for method in ["groups", "list"] {
                    let response = b
                        .request(&format!("classic.llm.providers.{method}"), json!({}))
                        .await;
                    let rows = response["result"].as_array().unwrap();
                    assert_eq!(rows.len(), 3);
                    for row in &rows[..2] {
                        check(row);
                    }
                }
                a.read().await;
                assert_eq!((a.writes, a.events, b.events, c.events), (1, 1, 1, 0));
                println!(
                    "J4 layout={layout} pos={pos} action={kind} RPC=channel=groups=list=cold events=1"
                );
                engine.shutdown_and_drain().await;
            }
        }
    }
}

#[tokio::test]
async fn j4_reject_changed_effective_headers_and_unexplained_byte_changes() {
    for fault in [
        "headers",
        "number",
        "ordinary",
        "ordinary-zero",
        "array",
        "null",
    ] {
        let mut doc = fixture();
        let (engine, mut a, mut b) = start(&doc).await;
        let va = a.read().await;
        let vb = b.read().await;
        let legacy = a
            .request("classic.llm.providers.readForEdit", json!({}))
            .await;
        let stamp = &legacy["result"]["conditions"]["g"]["rename"];
        assert!(stamp.is_string(), "{legacy}");
        match fault {
            "headers" => {
                doc["channels"][0]["customHeaders"] =
                    json!({"x-probe":"b","X-Probe":"a","X-Number":0.0})
            }
            "number" => doc["channels"][0]["customHeaders"]["X-Number"] = json!(-0.0),
            "ordinary" => doc["channels"][0]["extra"] = json!({"b":2,"a":1}),
            "ordinary-zero" => doc["channels"][0]["z"] = json!(-0.0),
            "array" => doc["future"]["untouched"].as_array_mut().unwrap().reverse(),
            "null" => doc["channels"][0]["newField"] = Value::Null,
            _ => unreachable!(),
        }
        let path = engine.config.data_home.join("llm-providers.json");
        fs::write(&path, doc.to_string()).unwrap();
        let before = cold(&engine);
        let err = a
            .request(
                "classic.llm.providers.applyChanges",
                json!({"selection":{"id":"g","groupId":"g","expected":stamp},"patch":{"name":"P"}}),
            )
            .await;
        assert_eq!(err["error"]["code"], -32600);
        for (client, v, key, change) in [
            (&mut a, va, "rename", json!({"action":"rename","name":"P"})),
            (
                &mut b,
                vb,
                "address",
                json!({"action":"address","baseUrl":"https://b.invalid/v1"}),
            ),
        ] {
            let out = client
                .edit(&v, &v["groups"][0]["conditions"][key], change)
                .await;
            assert_eq!(out["status"], "rejected");
            assert_eq!(client.read().await["access"], "readOnly");
            assert_eq!((client.events, client.writes), (0, 1));
            assert_eq!(before, cold(&engine));
            assert_eq!(fs::read_to_string(&path).unwrap(), doc.to_string());
            println!("J4 {fault}/{key} old adapter rejected, v1={out} byte changes=0 events=0");
        }
        engine.shutdown_and_drain().await;
    }
}

#[tokio::test]
async fn dedicated_default_and_budget_share_owner_and_invalidate_previous_conditions() {
    let (engine, mut a, mut b) = start(&fixture()).await;
    let original = b.read().await;
    for pass in 0..2 {
        let view = a
            .request("classic.llm.providers.readForEdit", json!({}))
            .await;
        let before = cold(&engine);
        let reply=a.request("classic.llm.providers.select",json!({"id":"n","groupId":"g","expected":view["result"]["conditions"]["n"]["complete"]})).await;
        assert_eq!(reply["result"][1]["isDefault"], true, "{reply}");
        let after = cold(&engine);
        assert_eq!(after.1["models"][1]["isDefault"], true);
        assert_eq!(after.1["models"][2]["isDefault"], false);
        assert_eq!(before == after, pass == 1);
        a.read().await;
        assert_eq!(a.events, 1);
    }
    assert_eq!(
        b.edit(
            &original,
            &original["groups"][0]["conditions"]["rename"],
            json!({"action":"rename","name":"stale"})
        )
        .await["status"],
        "rejected"
    );
    let v = b.read().await;
    let before = cold(&engine);
    let req = json!({"groupId":"g","revision":before.0,"config":{"monthlyLimitUsd":"40","resetTimezone":"UTC"}});
    let method = "classic.usage.saveChannelBudget";
    let saved = a.request(method, req.clone()).await;
    let after = cold(&engine);
    assert_eq!(saved["result"]["revision"], after.0, "{saved}");
    assert_eq!(after.1["channels"][0]["spendBudget"], req["config"]);
    assert!(a.request(method, req).await.get("error").is_some());
    assert_eq!(
        b.edit(
            &v,
            &v["groups"][0]["conditions"]["complete"],
            json!({"action":"removeGroup"})
        )
        .await["status"],
        "rejected"
    );
    assert_eq!(after, cold(&engine));
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn directory_compatibility_reads_and_well_formed_legacy_writes() {
    use peer_contract::{RpcEndpoint, registry::*};
    fn params<E: RpcEndpoint>(v: Value) -> (&'static str, Value) {
        let _: E::Request = serde_json::from_value(v.clone()).expect("valid legacy request");
        (E::METHOD, v)
    }
    let (engine, mut a, mut b) = start(&fixture()).await;
    let path = engine.config.data_home.join("llm-providers.json");
    let evidence = || {
        let owner = engine.directory.0.lock().unwrap();
        let owner = owner.as_ref().unwrap();
        (
            fs::read(&path).unwrap(),
            fs::metadata(&path).unwrap().modified().unwrap(),
            cold(&engine).0,
            owner.revision.clone(),
            owner.count(),
            owner.isolation.empty_vault(),
            owner.frozen,
            engine.llm.maintenance_attempts(),
            engine.llm.pending_oauth(),
        )
    };
    let v = a.read().await;
    let baseline = evidence();
    for method in [CLASSIC_LLM_PROVIDERS_LIST, CLASSIC_LLM_PROVIDERS_GROUPS] {
        let result = a.request(method, json!({})).await;
        assert_eq!(result["result"].as_array().unwrap().len(), 3);
        assert_eq!(baseline, evidence());
        assert_eq!(a.events, 0);
        println!("{method} bytes+mtime+revision+authorizations unchanged; maintenance=0 events=0");
    }
    let edit = a.request(PROVIDER_DIRECTORY_READ, json!({})).await;
    let expected = &edit["result"]["conditions"]["g"]["rename"];
    assert!(expected.is_string());
    for (method, p) in [
        params::<ClassicLlmProvidersAdd>(
            json!({"name":"new","channelId":"openai-compatible","provider":"openai","baseUrl":"https://a.invalid/v1","authMethod":"api_key","model":"x"}),
        ),
        params::<ClassicLlmProvidersAddModel>(json!({"groupId":"g","patch":{"model":"x"}})),
        params::<ClassicLlmProvidersUpdate>(
            json!({"id":"g","patch":{"name":"New","baseUrl":"https://b.invalid/v1"}}),
        ),
        params::<ProviderApply>(
            json!({"selection":{"id":"g","groupId":"g","expected":expected},"name":"New"}),
        ),
        params::<ClassicLlmProvidersRemove>(json!({"id":"g"})),
        params::<ClassicLlmProvidersRemoveGroup>(json!({"groupId":"g"})),
        params::<ClassicLlmProvidersSetDefault>(json!({"id":"n"})),
        ("classic.llm.providers.duplicate", json!({"id":"g"})),
        ("classic.llm.providers.duplicate_model", json!({"id":"g"})),
    ] {
        let res = a.request(method, p).await;
        assert_eq!(res["error"]["code"], -32600, "{method} {res}");
        assert_eq!(res["error"]["message"], "CONDITIONAL_EDIT_REQUIRED");
        assert_eq!(baseline, evidence());
        assert_eq!(a.events, 0);
        println!("{method} requests=1 conditional edit required, file+mtime unchanged events=0");
    }
    b.request(CLASSIC_LLM_PROVIDERS_LIST, json!({})).await;
    assert_eq!(b.events, 0);
    assert_eq!(baseline, evidence());
    assert_eq!(
        a.edit(
            &v,
            &v["groups"][0]["conditions"]["rename"],
            json!({"action":"rename","name":"permitted"})
        )
        .await["status"],
        "committed"
    );
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn directory_connection_pinned_transport_commits_once_and_rejects_replay() {
    let (engine, mut b, _) = start(&fixture()).await;
    let (srv, cli) = tokio::io::duplex(65536);
    let (r, w) = tokio::io::split(srv);
    tokio::spawn(serve_connection(engine.clone(), r, w));
    let (r, w) = tokio::io::split(cli);
    let cfg =
        crate::LocalCoreClientConfig::new(&engine.config.data_home).with_heartbeat_interval(None);
    let client = crate::LocalCoreClient::connect_io(r, w, cfg).await.unwrap();
    let crate::ConnectionState::Connected { generation, .. } = client.state() else {
        panic!()
    };
    let view = client.read_directory(generation).await.unwrap();
    let req = request(&view, Change::Rename { name: "P".into() }, |g| {
        &g.conditions.rename
    });
    let send = |epoch| client.mutate_directory(epoch, &req, CancellationToken::new());
    assert!(send(generation + 1).await.is_err());
    assert_eq!(cold(&engine).1, fixture());
    let res = send(generation).await.unwrap();
    assert!(matches!(res.outcome, Outcome::Committed { .. }));
    let after = cold(&engine);
    assert_eq!(after.1["channels"][0]["name"], "P");
    assert_eq!(
        send(generation).await.unwrap().outcome,
        Outcome::Rejected {
            reason: Reason::Sequence
        }
    );
    b.read().await;
    assert_eq!(b.events, 1);
    assert_eq!(after, cold(&engine));
    let _ = client.shutdown(false).await;
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn directory_explicit_local_backfill_is_idempotent_and_invalidates_old_edits() {
    let mut doc = fixture();
    doc["models"][0]["model"] = json!("gpt-5.4");
    let (engine, mut a, mut b) = start(&doc).await;
    let v = b.read().await;
    let before = cold(&engine);
    let method = "classic.llm.pricing.backfill";
    let reply = a.request(method, json!({})).await;
    let after = cold(&engine);
    assert_eq!(reply["result"]["updated"], 1, "{reply}");
    assert_ne!(after.0, before.0);
    assert_eq!(after.1["channels"], doc["channels"]);
    assert_eq!(after.1["models"][1], doc["models"][1]);
    assert_eq!(a.request(method, json!({})).await["result"]["updated"], 0);
    let old = b
        .edit(
            &v,
            &v["groups"][0]["conditions"]["address"],
            json!({"action":"address","baseUrl":"https://b.invalid/v1"}),
        )
        .await;
    assert_eq!(old["reason"], "stale");
    assert_eq!(after, cold(&engine));
    a.read().await;
    assert_eq!((a.events, b.events), (1, 1));
    engine.shutdown_and_drain().await;
}

#[test]
fn directory_partial_snapshots_invalid_successor_and_wrong_origins() {
    for case in [
        "override",
        "disabled-default-successor",
        "duplicate-row",
        "duplicate-group",
        "orphan",
        "partial",
        "empty",
        "retired",
        "double-default",
        "oauth",
    ] {
        let mut doc = fixture();
        match case {
            "override" => doc["models"][0]["baseUrl"] = json!("https://other.invalid"),
            "disabled-default-successor" => doc["models"][0]["enabled"] = json!(false),
            "duplicate-row" => doc["models"][1]["id"] = json!("g"),
            "duplicate-group" => doc["channels"][1]["id"] = json!("g"),
            "orphan" => doc["models"][0]["groupId"] = json!("missing"),
            "partial" => {
                doc["channels"].as_array_mut().unwrap().pop();
            }
            "empty" => doc["models"][0]["model"] = json!(""),
            "retired" => doc["models"][1]["provider"] = json!("qoder"),
            "double-default" => doc["models"][1]["isDefault"] = json!(true),
            "oauth" => doc["channels"][0]["authMethod"] = json!("oauth_chatgpt"),
            _ => unreachable!(),
        }
        let (o, _) = owner(&doc);
        let home = o.isolation.home().to_owned();
        let file = home.join("llm-providers.json");
        let service = Directory(Mutex::new(Some(o)));
        let token = CancellationToken::new();
        let c = caller(&home, &token);
        match service.read(&c) {
            Ok(v @ DirectoryView::Conditional { .. }) => {
                assert_eq!(case, "disabled-default-successor");
                let DirectoryView::Conditional { groups, .. } = &v else {
                    unreachable!()
                };
                let mut req = request(&v, Change::RemoveGroup {}, |g| &g.conditions.complete);
                req.target = groups[1].conditions.complete.clone().unwrap();
                assert_eq!(
                    service.mutate(&c, &req).outcome,
                    Outcome::Rejected {
                        reason: Reason::Stale
                    }
                );
            }
            Ok(DirectoryView::ReadOnly { .. }) => assert_eq!(case, "oauth"),
            Err(_) => {}
        }
        assert_eq!(doc.to_string(), fs::read_to_string(file).unwrap());
    }
}

#[cfg(unix)]
mod joint;
