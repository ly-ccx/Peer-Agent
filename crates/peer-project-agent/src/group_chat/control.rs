//! The creation lock serializes Bot charges across groups. No callback into
//! the daemon or approval bridge is made while a group journal is locked.
use super::projection::{index, public};
use super::*;
use peer_protocol::LocalAccessLevel;
use std::sync::Arc;
// Queue same-process Bot writers before competing for the durable creation
// lock. Otherwise a burst of retries spends the lock timeout probing the same
// owner on disk. Never retain this gate while awaiting approval or notifying.
fn writer_gate(home: &Path) -> Arc<Mutex<()>> {
    use std::sync::{LazyLock, Weak};
    type Gates = HashMap<PathBuf, Weak<Mutex<()>>>;
    static GATES: LazyLock<Mutex<Gates>> = LazyLock::new(Mutex::default);
    let mut gates = GATES.lock().unwrap_or_else(|e| e.into_inner());
    gates.retain(|_, gate| gate.strong_count() > 0);
    if let Some(gate) = gates.get(home).and_then(Weak::upgrade) {
        return gate;
    }
    let gate = Arc::new(Mutex::new(()));
    gates.insert(home.to_owned(), Arc::downgrade(&gate));
    gate
}

pub type GroupListener = Arc<dyn Fn(String, bool) + Send + Sync>;
#[derive(Clone)]
pub(crate) struct GroupAccess {
    actor: String,
    registration: String,
    principal: String,
    input: String,
    listener: Arc<Mutex<Option<GroupListener>>>,
    policy: (LocalAccessLevel, u64),
}
impl std::fmt::Debug for GroupAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GroupAccess")
    }
}
fn deny() -> ProjectError {
    ProjectError::code("PERMISSION_DENIED")
}
fn missing() -> ProjectError {
    ProjectError::code("NOT_FOUND")
}
fn invalid() -> ProjectError {
    ProjectError::code("INVALID_INPUT")
}
impl GroupAccess {
    pub(crate) fn bind(
        home: &Path,
        actor: &str,
        input: &str,
        listener: Arc<Mutex<Option<GroupListener>>>,
    ) -> Option<Self> {
        let profile = GroupChatOrchestrator::new(home).profile(actor)?;
        if input.is_empty() {
            return None;
        }
        let principal = sha256_json(&json!([actor, profile.agent_conversation_id.as_ref()?]));
        Some(Self {
            actor: actor.into(),
            registration: profile.registration_id?,
            input: sha256_json(&json!([principal, input])),
            principal,
            listener,
            policy: crate::verifier::delegated_access(home, actor)
                .ok()?
                .snapshot()
                .ok()?,
        })
    }
    pub(crate) fn writes(&self) -> bool {
        self.policy.0 != LocalAccessLevel::RestrictedLocal
            && self.listener.lock().is_ok_and(|port| port.is_some())
    }
    fn profile(&self, service: &GroupChatOrchestrator) -> Result<BotProfile> {
        let p = service.profile(&self.actor).ok_or_else(deny)?;
        if p.registration_id.as_ref() != Some(&self.registration)
            || sha256_json(&json!([self.actor, p.agent_conversation_id])) != self.principal
            || peer_runtime::conversation_host::ConversationAccess::for_bot(
                &service.home,
                &self.actor,
            )?
            .snapshot()?
                != self.policy
        {
            return Err(deny());
        }
        Ok(p)
    }
}
pub(super) fn registrations(profiles: &[BotProfile]) -> Value {
    Value::Object(
        profiles
            .iter()
            .map(|p| (p.workspace_id.clone(), json!(p.registration_id)))
            .collect(),
    )
}
pub fn hop_limit() -> usize {
    std::env::var("PEER_MAX_GROUP_AUTONOMOUS_HOPS")
        .ok()
        .and_then(|x| x.parse().ok())
        .unwrap_or(6usize)
        .min(8)
}
fn normalized(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub(crate) struct Request {
    pub access: GroupAccess,
    method: &'static str,
    args: Value,
    op: Operation,
    pub review: Option<Value>,
    pub replay: bool,
}
impl Request {
    fn create(&self) -> bool {
        self.method == "group_create"
    }
    fn write(&self) -> bool {
        matches!(self.method, "group_send" | "group_create")
    }
    fn target(&self) -> &str {
        self.args["group_id"].as_str().unwrap_or("local")
    }
    fn directed(&self) -> bool {
        self.args["reply_to_bot_id"].is_string()
    }
    pub fn ask(&self) -> bool {
        self.review.is_some() && self.access.policy.0 == LocalAccessLevel::AskBeforeLocal
    }
    pub fn new(
        home: &Path,
        access: GroupAccess,
        method: &'static str,
        mut args: Value,
    ) -> Result<Self> {
        let svc = GroupChatOrchestrator::new(home);
        let actor = access.profile(&svc)?;
        if method == "group_create" {
            let mut ids = vec![access.actor.clone()];
            for id in args["member_bot_ids"].as_array().ok_or_else(invalid)? {
                let id = id.as_str().ok_or_else(invalid)?.to_owned();
                if !ids.contains(&id) {
                    ids.push(id)
                }
            }
            if !(2..=6).contains(&ids.len()) {
                return Err(invalid());
            }
            args["member_bot_ids"] = json!(ids);
            args["title"] = json!(args["title"].as_str().ok_or_else(invalid)?.trim());
        }
        let target = args["group_id"].as_str().unwrap_or("local");
        let op = Operation {
            key: sha256_json(&json!([
                "group.bot.v1",
                access.principal,
                method,
                target,
                args["operation_id"]
            ])),
            fingerprint: sha256_json(&json!([
                args["title"],
                args["member_bot_ids"],
                args["text"],
                args["reply_to_bot_id"],
                args["expected_revision"]
            ])),
        };
        let mut req = Self {
            access,
            method,
            args,
            op,
            review: None,
            replay: false,
        };
        if req.write() {
            if !req.access.writes() {
                return Err(deny());
            }
            if ["title", "text"]
                .iter()
                .any(|k| req.args[*k].as_str().is_some_and(|s| !public(s)))
            {
                return Err(deny());
            }
            // Serialize discovery with creation. A group directory may exist
            // before the creator holds the first event lock.
            let gate = writer_gate(home);
            let _writer = gate.lock().map_err(|_| deny())?;
            let previous = if req.create() {
                svc.store.with_creation_lock(|| req.lookup(&svc, &actor))
            } else {
                req.lookup(&svc, &actor)
            };
            req.replay = match previous {
                Ok(value) => value.is_some(),
                Err(e) if e.code == "OUTCOME_UNKNOWN" => true,
                Err(e) => return Err(e),
            };
            if !req.replay {
                let meta = if req.create() {
                    None
                } else {
                    Some(svc.get(req.target())?.meta)
                };
                req.review = Some(req.snapshot(&svc, meta.as_ref())?.0);
            }
        }
        Ok(req)
    }
    fn snapshot(
        &self,
        svc: &GroupChatOrchestrator,
        meta: Option<&GroupChatMeta>,
    ) -> Result<(Value, Vec<BotProfile>)> {
        let (title, ids, rev) = if let Some(m) = meta {
            if m.archived || !m.member_bot_ids.contains(&self.access.actor) {
                return Err(missing());
            }
            if self.args["expected_revision"] != m.revision {
                return Err(ProjectError::code("REVISION_CONFLICT"));
            }
            (m.title.clone(), m.member_bot_ids.clone(), m.revision)
        } else {
            (
                self.args["title"].as_str().ok_or_else(invalid)?.into(),
                serde_json::from_value(self.args["member_bot_ids"].clone())
                    .map_err(|_| invalid())?,
                1,
            )
        };
        let profiles = svc.members(&ids).map_err(|_| missing())?;
        if profiles
            .iter()
            .any(|p| p.registration_id.is_none() || !public(&p.display_name))
            || !public(&title)
        {
            return Err(deny());
        }
        let reply = self.args["reply_to_bot_id"].as_str();
        if reply.is_some_and(|id| id == self.access.actor || !ids.iter().any(|x| x == id)) {
            return Err(missing());
        }
        if reply.is_some() && hop_limit() == 0 {
            return Err(deny());
        }
        let members = profiles
            .iter()
            .map(|p| json!({"botId":p.workspace_id,"name":p.display_name}))
            .collect::<Vec<_>>();
        let mut plan = json!({"version":1,"action":self.method,"actorBotId":self.access.actor,"members":members,"title":title,"revision":rev,
            "text":self.args["text"],"replyToBotId":reply,"groupChatId":self.args["group_id"]});
        plan["digest"] = json!(sha256_json(&json!([
            plan,
            self.op,
            registrations(&profiles),
            self.access.input,
            self.access.policy.1
        ])));
        Ok((plan, profiles))
    }
    fn lookup(&self, svc: &GroupChatOrchestrator, actor: &BotProfile) -> Result<Option<Value>> {
        let ids = if self.create() {
            svc.store.ids()?
        } else {
            vec![self.target().into()]
        };
        for id in ids {
            let hit = svc.store.transact(&id, false, |j| -> Result<_> {
                if self.create()
                    && j.event(1)?
                        .is_none_or(|e| e.payload["operation"]["key"] != self.op.key)
                {
                    return Ok(None);
                }
                let s = j
                    .snapshot()
                    .filter(|s| {
                        !s.meta.archived && s.meta.member_bot_ids.contains(&actor.workspace_id)
                    })
                    .ok_or_else(missing)?;
                let idx = index(j)?;
                idx.floor(actor)?;
                let Some((fingerprint, receipt)) = idx.receipts.get(&self.op.key) else {
                    return Ok(None);
                };
                if *fingerprint != self.op.fingerprint {
                    return Err(ProjectError::code("OPERATION_ID_CONFLICT"));
                }
                if receipt["ok"] == true {
                    return Ok(Some(receipt.clone()));
                }
                let child = sha256_json(&json!([self.op.key, "opening"]));
                if let Some((_, value)) = idx.receipts.get(&child) {
                    return Ok(Some(value.clone()));
                }
                Err(self.partial(&s.meta.id))
            })?;
            if hit.is_some() {
                return Ok(hit);
            }
        }
        Ok(None)
    }
    fn partial(&self, id: &str) -> ProjectError {
        ProjectError::new("OUTCOME_UNKNOWN", json!({"operationId":self.args["operation_id"],"groupChatId":id,"created":true,"openingStatus":"pending_reconcile"}).to_string())
    }
    fn budget(&self, svc: &GroupChatOrchestrator, now: i64) -> Result<()> {
        let mut counts = [0u32; 3];
        let mut wait = 0;
        for id in svc.store.ids()? {
            svc.store.transact(&id, false, |j| -> Result<()> {
                let Some(s) = j.snapshot() else { return Ok(()) };
                let idx = index(j)?;
                if self.create()
                    && !s.meta.archived
                    && normalized(&s.meta.title)
                        == normalized(self.args["title"].as_str().unwrap_or_default())
                    && s.meta.member_bot_ids.len()
                        == self.args["member_bot_ids"].as_array().unwrap().len()
                    && s.meta.member_bot_ids.iter().all(|id| {
                        self.args["member_bot_ids"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|v| v == id)
                    })
                    && idx
                        .floor(&svc.profile(&self.access.actor).ok_or_else(deny)?)
                        .is_ok()
                {
                    return Err(ProjectError::new(
                        "GROUP_ALREADY_EXISTS",
                        json!({"groupChatId":id}).to_string(),
                    ));
                }
                for fact in &idx.charges {
                    let created = fact["created"] == true;
                    let directed = fact["directed"] == true;
                    if fact["input"] == self.access.input {
                        counts[0] += u32::from(created);
                        counts[1] += u32::from(directed);
                        counts[2] += u32::from(!created);
                    }
                    if created && self.create() && fact["principal"] == self.access.principal
                        || directed && self.directed() && id == self.target()
                    {
                        let at = fact["at"].as_i64().ok_or_else(deny)?;
                        wait = wait.max(at.saturating_add(60000).saturating_sub(now));
                    }
                }
                Ok(())
            })?;
        }
        if wait > 0
            || self.create() && counts[0] > 0
            || self.directed() && counts[1] > 0
            || self.args["text"].is_string() && counts[2] >= 3
        {
            return Err(ProjectError::new(
                "RATE_LIMITED",
                json!({"retryAfterMs":wait}).to_string(),
            ));
        }
        Ok(())
    }
    pub fn run(&self, home: &Path, guard: impl Fn(&[BotProfile]) -> Result<()>) -> Result<Value> {
        let svc = GroupChatOrchestrator::new(home);
        let actor = self.access.profile(&svc)?;
        guard(&[])?;
        match self.method {
            "group_list" => return svc.list_for(&actor, &self.args),
            "group_read" => return svc.read_for(&actor, &self.args),
            "group_create" | "group_send" => (),
            _ => return Err(deny()),
        }
        let listener = self
            .access
            .listener
            .lock()
            .ok()
            .and_then(|s| s.clone())
            .ok_or_else(|| ProjectError::code("DAEMON_REQUIRED"))?;
        let mut changed = None;
        let gate = writer_gate(home);
        let writer = gate.lock().map_err(|_| deny())?;
        let actor = self.access.profile(&svc)?;
        guard(&[])?;
        let result = svc.store.with_creation_lock(|| {
            if let Some(hit) = self.lookup(&svc, &actor)? {
                return Ok(hit);
            }
            if self.replay {
                return Err(deny());
            }
            let now = crate::bot_bus::now();
            self.budget(&svc, now)?;
            let id = if self.create() { Uuid::new_v4().to_string() } else { self.target().to_owned() };
            svc.store.transact(&id, self.create(), |j| {
                let meta = j.snapshot().map(|s| &s.meta);
                let (plan, profiles) = self.snapshot(&svc, meta)?;
                if self.review.as_ref() != Some(&plan) {
                    return Err(ProjectError::code("REVISION_CONFLICT"));
                }
                if meta.is_some() {
                    let idx = index(j)?;
                    for p in &profiles {
                        idx.floor(p)?;
                    }
                    if idx.activity.busy() {
                        return Err(ProjectError::code("GROUP_TURN_IN_FLIGHT"));
                    }
                }
                let actor = self.access.profile(&svc)?;
                let hops = hop_limit();
                if self.directed() && hops == 0 {
                    return Err(deny());
                }
                guard(&profiles)?;
                let charge = |created: bool| json!({"principal":self.access.principal,"input":self.access.input,"created":created,"at":now,"directed":!created&&self.directed(),"hops":hops});
                let mut receipt = json!({"ok":true,"operationId":self.args["operation_id"],"groupChatId":id,"revision":plan["revision"]});
                let mut op = &self.op;
                let child;
                if self.create() {
                    let at = now_iso();
                    let meta = GroupChatMeta {
                        id: id.clone(),
                        title: plan["title"].as_str().unwrap().into(),
                        description: String::new(),
                        member_bot_ids: profiles.iter().map(|p| p.workspace_id.clone()).collect(),
                        coordinator_bot_id: choose_coordinator(&profiles, None)?,
                        created_by_bot_id: Some(actor.workspace_id.clone()),
                        created_by_name: Some(actor.display_name.clone()),
                        archived: false,
                        pinned_page_ids: vec![],
                        created_at: at.clone(),
                        updated_at: at.clone(),
                        revision: 1,
                    };
                    receipt["createdBy"] = json!({"botId":actor.workspace_id,"name":actor.display_name});
                    receipt["memberBotIds"] = json!(meta.member_bot_ids);
                    receipt["coordinatorBotId"] = json!(meta.coordinator_bot_id);
                    receipt["status"] = json!("created");
                    receipt["opening"] = Value::Null;
                    let opening = self.args["text"].is_string();
                    child = Operation {
                        key: sha256_json(&json!([self.op.key, "opening"])),
                        fingerprint: self.op.fingerprint.clone(),
                    };
                    let payload = json!({"meta":meta,"members":roster(&profiles),"archivedMembers":[],"registrations":registrations(&profiles),
                        "operation":self.op,"triggerRef":charge(true),"openingKey":opening.then_some(&child.key),"receipt":(!opening).then_some(&receipt)});
                    if let Err(err) = j.append(GroupEventDraft::system(at, GroupEventKind::MemberChanged, payload)) {
                        if matches!(err, StoreError::CommitUncertain) {
                            changed = Some((id.clone(), false));
                            return Err(ProjectError::code("OUTCOME_UNKNOWN"));
                        }
                        return Err(err.into());
                    }
                    changed = Some((id.clone(), false));
                    if !opening {
                        return Ok(receipt);
                    }
                    op = &child;
                }
                let seq = j.snapshot().ok_or_else(missing)?.latest_seq + 1;
                let message = Uuid::new_v4().to_string();
                let turn = self.directed().then(|| Uuid::new_v4().to_string());
                let status = if self.directed() { "accepted" } else { "posted" };
                let route = self.args["reply_to_bot_id"].as_str().into_iter().collect::<Vec<_>>();
                let post = json!({"authorBotId":actor.workspace_id,"messageId":message,"seq":seq,"turnId":turn,"status":status,"replyToBotId":self.args["reply_to_bot_id"]});
                if self.create() {
                    receipt["opening"] = post
                } else {
                    receipt.as_object_mut().unwrap().extend(post.as_object().unwrap().clone())
                }
                let payload = json!({"text":self.args["text"],"authorName":actor.display_name,"state":status,"route":route,
                    "triggerRef":charge(false),"operation":op,"receipt":receipt,"registrations":registrations(&profiles)});
                let result = j.append(GroupEventDraft {
                    turn_id: turn,
                    author_kind: GroupAuthorKind::Bot,
                    author_bot_id: Some(actor.workspace_id),
                    message_id: Some(message),
                    at: now_iso(),
                    kind: GroupEventKind::BotMessage,
                    payload,
                });
                if result.is_ok() || matches!(result, Err(StoreError::CommitUncertain)) {
                    changed = Some((id.clone(), self.directed()));
                }
                match result {
                    Ok(_) => Ok(receipt),
                    Err(_) if self.create() => Err(self.partial(&id)),
                    Err(StoreError::CommitUncertain) => Err(ProjectError::code("OUTCOME_UNKNOWN")),
                    Err(e) => Err(e.into()),
                }
            })
        });
        drop(writer);
        if let Some((id, wake)) = changed {
            listener(id, wake)
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::{TempDir, tempdir};

    struct Fixture {
        root: TempDir,
        _workspaces: Vec<TempDir>,
        members: Vec<String>,
        access: GroupAccess,
        signals: Arc<AtomicUsize>,
    }
    impl Fixture {
        fn new() -> Self {
            let root = tempdir().unwrap();
            let host = crate::NativeProjectHost::new(root.path(), "0.1.0-test", None).unwrap();
            let workspaces = (0..3).map(|_| tempdir().unwrap()).collect::<Vec<_>>();
            let members = workspaces
                .iter()
                .zip(["Alpha", "Beta", "Gamma"])
                .map(|(w, name)| {
                    host.bind_workspace(w.path(), Some(name))
                        .unwrap()
                        .0
                        .workspace_id
                })
                .collect::<Vec<_>>();
            let signals = Arc::new(AtomicUsize::new(0));
            let count = signals.clone();
            let listener: GroupListener = Arc::new(move |_, _| {
                count.fetch_add(1, Ordering::SeqCst);
            });
            let access = GroupAccess::bind(
                root.path(),
                &members[0],
                "input",
                Arc::new(Mutex::new(Some(listener))),
            )
            .unwrap();
            Self {
                root,
                _workspaces: workspaces,
                members,
                access,
                signals,
            }
        }
        fn call(&self, method: &'static str, args: Value) -> Result<Value> {
            Request::new(self.root.path(), self.access.clone(), method, args)?
                .run(self.root.path(), |_| Ok(()))
        }
        fn create(&self) -> Value {
            json!({"title":"Review","member_bot_ids":[self.members[1]],"operation_id":"first","text":"Hi"})
        }
    }
    #[test]
    fn r40_parallel_opening_replay_conflict_and_budgets() {
        let f = Fixture::new();
        let results = std::thread::scope(|scope| {
            let handles = (0..32)
                .map(|_| scope.spawn(|| f.call("group_create", f.create())))
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .map(|t| t.join().unwrap().unwrap())
                .collect::<Vec<_>>()
        });
        let first = &results[0];
        assert!(results.iter().all(|row| row == first));
        assert_eq!(first["opening"]["status"], "posted");
        assert_eq!(f.signals.load(Ordering::SeqCst), 1);
        let mut conflict = f.create();
        conflict["text"] = "changed".into();
        assert_eq!(
            f.call("group_create", conflict).unwrap_err().code,
            "OPERATION_ID_CONFLICT"
        );
        let mut duplicate = f.create();
        duplicate["operation_id"] = "duplicate".into();
        duplicate["title"] = " REVIEW ".into();
        assert_eq!(
            f.call("group_create", duplicate.clone()).unwrap_err().code,
            "GROUP_ALREADY_EXISTS"
        );
        duplicate["title"] = "Other".into();
        assert_eq!(
            f.call("group_create", duplicate).unwrap_err().code,
            "RATE_LIMITED"
        );
        for i in 1..=3 {
            let response = f.call("group_send", json!({"operation_id":format!("post-{i}"),"expected_revision":1,"text":"More","group_id":first["groupChatId"]}));
            if i == 3 {
                assert_eq!(response.unwrap_err().code, "RATE_LIMITED")
            } else {
                assert_eq!(response.unwrap()["status"], "posted")
            }
        }
    }
    #[test]
    fn r40_public_history_pages_membership_and_busy() {
        let mut f = Fixture::new();
        let id = f.call("group_create", f.create()).unwrap()["groupChatId"].clone();
        for i in 0..12 {
            f.access.input = format!("test-{i}");
            f.call("group_send", json!({"operation_id":format!("send-{i}"),"group_id":id,"expected_revision":1,"text":"结论".repeat(500)})).unwrap();
        }
        let mut seq = 0;
        let mut count = 0;
        loop {
            let out = f
                .call(
                    "group_read",
                    json!({"group_id":id,"after_seq":seq,"limit":30}),
                )
                .unwrap();
            assert!(out.to_string().len() <= 16384 && !out.to_string().contains("triggerRef"));
            for msg in out["messages"].as_array().unwrap() {
                assert!(msg["text"].as_str().unwrap().len() <= 2048);
                assert!(msg["seq"].as_u64().unwrap() > seq);
                seq = msg["seq"].as_u64().unwrap();
                count += 1;
            }
            if out["nextAfterSeq"].is_null() {
                break;
            }
            assert_eq!(out["nextAfterSeq"], seq);
        }
        assert_eq!(count, 13);
        let list = f.call("group_list", json!({})).unwrap();
        assert!(list.to_string().len() <= 12288);
        let mut directed = json!({"operation_id":"direct","group_id":id,"expected_revision":1,"text":"Review","reply_to_bot_id":f.members[0]});
        assert!(f.call("group_send", directed.clone()).is_err());
        directed["reply_to_bot_id"] = json!(f.members[1]);
        assert_eq!(
            f.call("group_send", directed.clone()).unwrap()["status"],
            "accepted"
        );
        directed["operation_id"] = "again".into();
        assert_eq!(
            f.call("group_send", directed.clone()).unwrap_err().code,
            "RATE_LIMITED"
        );
        directed.as_object_mut().unwrap().remove("reply_to_bot_id");
        assert_eq!(
            f.call("group_send", directed).unwrap_err().code,
            "GROUP_TURN_IN_FLIGHT"
        );
        f.access = GroupAccess::bind(
            f.root.path(),
            &f.members[2],
            "outsider",
            f.access.listener.clone(),
        )
        .unwrap();
        assert_eq!(f.call("group_list", json!({})).unwrap()["items"], json!([]));
        assert_eq!(
            f.call("group_read", json!({"group_id":id}))
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );
    }
    #[test]
    fn r40_first_frame_without_opening_is_reconcilable_not_recreated() {
        let f = Fixture::new();
        let first = f.call("group_create", f.create()).unwrap();
        let id = first["groupChatId"].as_str().unwrap();
        let path = f
            .root
            .path()
            .join("group-chats")
            .join(id)
            .join("events.jsonl");
        let bytes = std::fs::read(&path).unwrap();
        let boundary = bytes.iter().position(|b| *b == b'\n').unwrap() + 1;
        std::fs::write(&path, &bytes[..boundary]).unwrap();
        let err = f.call("group_create", f.create()).unwrap_err();
        assert_eq!(err.code, "OUTCOME_UNKNOWN");
        assert_eq!(
            serde_json::from_str::<Value>(&err.detail).unwrap()["groupChatId"],
            id
        );
        assert_eq!(f.signals.load(Ordering::SeqCst), 1);
        assert_eq!(std::fs::read(&path).unwrap().len(), boundary);
    }
}

#[cfg(test)]
mod policy_observation {
    use super::*;

    #[test]
    fn eligibility_and_bound_group_recheck_never_register() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path();
        let host = crate::NativeProjectHost::new(path, "0.1.0-test", Some(1)).unwrap();
        let ws = "ws-observer";
        let profiles = BotProfileStore::new(path);
        profiles
            .create(&crate::CreateBotProfile {
                workspace_id: ws,
                display_name: "observer",
                managed: false,
                agent_conversation_id: "conversation",
                avatar_salt: "salt",
            })
            .unwrap();
        let db = path.join("project-runtime/bot-access.sqlite");
        let wake = || host.allows_autonomous_wake(ws);
        let store = peer_store::PolicyStore::new(path);
        assert!(!wake());
        assert!(!db.exists());
        let service = GroupChatOrchestrator::new(path);
        let bound = GroupAccess::bind(path, ws, "input", Arc::new(Mutex::new(None))).unwrap();
        assert!(bound.profile(&service).is_ok());
        let conn = rusqlite::Connection::open(&db).unwrap();
        let count = || {
            conn.query_row(
                "SELECT count(*) FROM access_policy WHERE workspaceId=?1",
                [ws],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
        };
        assert_eq!(count(), 1);
        assert!(wake());
        // Hold the only writer slot. Both positive reads must still succeed.
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(wake());
        assert!(bound.profile(&service).is_ok());
        conn.execute_batch("ROLLBACK").unwrap();
        let profile = profiles.profile_file(ws);
        let mut raw: Value = serde_json::from_slice(&std::fs::read(&profile).unwrap()).unwrap();
        raw["agentConversationId"] = json!("different");
        std::fs::write(&profile, serde_json::to_vec(&raw).unwrap()).unwrap();
        assert!(!wake());
        assert!(bound.profile(&service).is_err());
        assert_eq!(count(), 1);
        raw["agentConversationId"] = json!("conversation");
        std::fs::write(&profile, serde_json::to_vec(&raw).unwrap()).unwrap();
        store
            .update_existing(ws, 1, LocalAccessLevel::RestrictedLocal, &crate::now_iso())
            .unwrap();
        assert!(!wake());
        assert!(bound.profile(&service).is_err());
        conn.execute("DELETE FROM access_policy WHERE workspaceId=?1", [ws])
            .unwrap();
        assert!(!wake());
        assert!(bound.profile(&service).is_err());
        assert_eq!(count(), 0);
        assert_eq!(
            store.read_existing(ws).unwrap_err(),
            peer_store::StoreError::PolicyUnavailable
        );
        std::fs::rename(&profile, path.join("saved-profile")).unwrap();
        assert_eq!(
            store.read_existing(ws).unwrap_err(),
            peer_store::StoreError::NotFound
        );
        assert!(!wake());
        assert_eq!(count(), 0);
        host.close();
    }
}
