use crate::core_rpc::{Core, Event, handoff};
use nsh_core::prelude::*;
use serde_json::{Value as V, json};
use std::sync::Mutex;
static CORE: Mutex<Option<Core>> = Mutex::new(None);
// Per-generation host configuration is independent of view mounting. Never
// include a user operation in this list of repeatable bootstrap requests.
pub(crate) fn bootstrap() -> Vec<(&'static str, V)> {
    let mut calls = vec![("runtime.manifests.list", json!({}))];
    if std::env::var("PEER_CORE_DAEMON").as_deref() == Ok("1") {
        calls.push(("routine.list", json!({})));
    }
    calls.push(("project.bot.hostConfigure", json!({"enabled":true})));
    calls
}

pub fn start() {
    CORE.lock().unwrap().replace(Core::start());
}
pub fn stop() {
    let core = CORE.lock().unwrap().take();
    drop(core);
}
pub fn heartbeat() {
    call("core.ping", json!({}));
}
thread_local! { static UI: std::cell::Cell<Option<Session>> = const { std::cell::Cell::new(None) }; }
pub(crate) fn call(method: &'static str, params: V) {
    let result = CORE.lock().unwrap().as_ref().unwrap().call(method, params);
    if let Err(event) = result {
        UI.with(|s| s.get().expect("mounted session").apply(event))
    }
}
pub(crate) fn id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("secure operation id");
    format!("nsh-{:032x}", u128::from_le_bytes(bytes))
}
pub fn string(v: &V) -> String {
    v.as_str().unwrap_or_default().to_owned()
}
pub fn rows(v: &V) -> Vec<V> {
    v.as_array().cloned().unwrap_or_default()
}

#[derive(Clone, Copy)]
pub struct Session {
    pub review: crate::state::Review,
    pub bots: Signal<Vec<V>>,
    pub active: Signal<V>,
    pub engines: Signal<Vec<String>>,
    pub composer: crate::composer::Composer,
    pub timeline: crate::timeline::Timeline,
    pub draft: Signal<String>,

    pub composing: Signal<bool>,
    pub messages: Signal<Vec<V>>,
    pub stream: Signal<String>,
    pub card: Signal<V>,
    pub matters: Signal<Vec<V>>,
    pub detail: Signal<V>,
    pub spec: Signal<String>,
    pub report: Signal<String>,
    pub status: Signal<String>,
    pub waiting: Signal<bool>,
    pub list: ElementRef,
    // A late Core history restoration must never scroll the lab benchmark.
    pub lab_list: ElementRef,
    pub panel: Signal<bool>,
    pub dark: Signal<bool>,
    pub ready: Signal<bool>,
    pub stress: Signal<bool>,
    pub target: Signal<String>,
    pub turn: Signal<String>,
    pub deciding: Signal<bool>,
}
impl Session {
    pub fn new() -> Self {
        Self {
            review: crate::state::Review::new(),
            bots: signal(vec![]),
            active: signal(V::Null),
            engines: signal(vec![]),
            composer: crate::composer::Composer::new(),
            timeline: crate::timeline::Timeline::new(),
            draft: signal(String::new()),

            composing: signal(false),
            messages: signal(vec![]),
            stream: signal(String::new()),
            card: signal(V::Null),
            matters: signal(vec![]),
            detail: signal(V::Null),
            spec: signal(String::new()),
            report: signal(String::new()),
            status: signal(String::new()),
            waiting: signal(false),
            list: element_ref(),
            lab_list: element_ref(),
            panel: signal(false),
            dark: signal(crate::companion_store::get(|st| st.theme == "obsidian")),
            ready: signal(false),
            stress: signal(false),
            target: signal(String::new()),
            turn: signal(String::new()),
            deciding: signal(false),
        }
    }
    pub fn scope(self) -> V {
        let p = self.active.get_untracked();
        json!({"workspaceId":p["workspaceId"],"conversationId":p["agentConversationId"]})
    }
    pub fn inspect_task(self) {
        let c = self.card.get_untracked();
        if c["handoff"].is_object() {
            call(
                "project.bot.getSession",
                json!({"workspaceId":self.scope()["workspaceId"],"sessionId":c["refs"]["sessionId"],"detail":"report"}),
            );
        }
    }
    pub fn select(self, profile: V) {
        if self.composing.get_untracked()
            || !self.composer.inflight.get_untracked().is_empty()
            || self.deciding.get_untracked()
            || self.review.sending.get_untracked()
        {
            return;
        }
        if self.ready.get_untracked() {
            self.persist();
        }
        let changed = self.scope()["workspaceId"] != profile["workspaceId"];
        if changed {
            self.review.confirm.set(String::new());
            self.review.gate.set(V::Null);
            self.review.page.set(String::new());
            self.draft.set(String::new());
        }
        self.active.set(profile);
        self.ready.set(false);
        self.waiting.set(false);
        self.stream.set(String::new());
        self.turn.set(String::new());
        self.target.set(String::new());
        self.card.set(V::Null);
        self.messages.set(vec![]);
        self.matters.set(vec![]);
        self.detail.set(V::Null);
        self.status.set(String::new());
        self.restore_bot();
        self.history();
        self.check_pending();
        self.approvals();
        let mut cards = self.scope();
        cards["view"] = json!("cards");
        self.scoped("project.bot.readConversation", cards);
        call(
            "project.matter.list",
            json!({"workspaceId":self.scope()["workspaceId"]}),
        );
    }
    pub fn open(self, m: V) {
        self.spec.set(String::new());
        self.report.set(String::new());
        self.detail.set(m.clone());
        call(
            "project.matter.get",
            json!({"workspaceId":self.scope()["workspaceId"],"matterId":m["matterId"]}),
        );
    }
    pub fn approvals(self) {
        let mut req = self.scope();
        req["directTurn"] = json!(true);
        req["streamId"] = json!(self.turn.get_untracked());
        self.scoped("project.bot.listApprovals", req)
    }
    pub fn decide(self, decision: &str) {
        let c = self.composer.approval.get_untracked();
        if self.deciding.get_untracked() || c["resolvedState"] != "open" {
            return;
        }
        if let Some(p) = approval_request(&self.scope()["workspaceId"], &c, decision) {
            self.submit_decision("project.bot.decideApproval", &c, p);
        }
    }
    pub fn probe_stale(self) {
        let c = json!({"refs":{"sessionId":"11111111-1111-4111-8111-111111111111","questionId":"expired"},"cardId":"stale","handoff":{"targetBranch":"demo","targetTip":"0123456789012345678901234567890123456789"}});
        call(
            "project.bot.actHandoffCard",
            handoff(&self.scope()["workspaceId"], &c, id()),
        );
    }
    pub fn mount(self) {
        UI.with(|ui| ui.set(Some(self)))
    }
    pub fn receive(self, w: crate::core_rpc::Wake) {
        if let crate::core_rpc::Wake::Response(event) = w {
            self.apply(event);
        }
    }
    fn apply(
        self,
        Event {
            method,
            request: q,
            value: r,
        }: Event,
    ) {
        let scope = self.scope();
        if q["_selection"]
            .as_u64()
            .is_some_and(|e| e != self.timeline.epoch.get_untracked())
            || (q["workspaceId"].is_string() && q["workspaceId"] != scope["workspaceId"])
            || (q["conversationId"].is_string() && q["conversationId"] != scope["conversationId"])
        {
            return;
        }
        if matches!(
            method,
            "project.matter.ask_gate" | "project.matter.answer_gate"
        ) {
            self.decision_result(method, &q, &r);
            return;
        }
        if let Some(operation) = q["_decision"].as_str() {
            self.deciding.set(false);
            if matches!(r["code"].as_str(), Some("Timeout" | "OutcomeUnknown")) {
                self.status
                    .set("OutcomeUnknown · 卡片操作尚未确认，请核对最新状态。".into());
                return;
            }
            self.settle(operation, false);
        }
        if method == "project.bot.actHandoffCard" {
            self.deciding.set(false);
            println!(
                "{}",
                json!({"action":q["action"],"confirmDiscard":q["confirmDiscard"],"handled":r["handled"],"status":r["status"],"stoppedReason":r["stoppedReason"],"dirtySummary":r["dirtySummary"],"conflicts":r["conflictFiles"]})
            );
            if r["handled"] == true {
                self.card.set(V::Null);
                let mut req = scope;
                req["view"] = json!("cards");
                self.scoped("project.bot.readConversation", req);
                self.history();
                return;
            }
        }
        if q["matterId"].is_string() && q["matterId"] != self.detail.get_untracked()["matterId"] {
            return;
        }

        if r["ok"] == false {
            if method == "project.bot.submitInput" {
                self.waiting.set(false);
                self.composer.inflight.set(String::new());
                if matches!(
                    r["code"].as_str(),
                    Some("Timeout" | "OutcomeUnknown" | "INPUT_QUEUE_UNAVAILABLE")
                ) {
                    self.status
                        .set("OutcomeUnknown · 提交结果待核对，草稿已保留".into());
                    if r["code"] != "OutcomeUnknown" {
                        self.check_pending();
                        self.history()
                    }
                    return;
                }
                self.settle(&string(&q["inputId"]), false);
            }
            if method == "project.bot.readConversation" && q["view"].is_null() {
                self.timeline.loading.set(false);
            }
            self.status.set(
                match method {
                    "project.bot.actHandoffCard" => "合回未完成，请核对目标分支及工作区",
                    "project.bot.decideApproval" => "审批未生效，请核对当前授权范围",
                    "project.bot.submitInput" => "提交失败，已保留草稿。请核对模型与会话绑定",
                    "project.bot.stopResponse" => "未能确认停止，请核对回合状态",
                    _ => "无法读取最新状态，请稍后重试",
                }
                .into(),
            );
            return;
        }
        match method {
            "disconnected" => {
                self.ready.set(false);
                self.timeline.loading.set(false);
                self.waiting.set(false);
                self.deciding.set(false);
                self.composer.inflight.set(String::new());
                self.review.sending.set(false);
                self.review.confirm.set(String::new());
                self.status
                    .set("OutcomeUnknown · 连接中断，请核对未完成的操作".into());
            }
            "project.bot.getSession"
                if q["sessionId"] == self.card.get_untracked()["refs"]["sessionId"] =>
            {
                self.status.set(format!(
                    "任务详情    {}     {}",
                    string(&r["session"]["title"]),
                    string(&r["session"]["status"])
                ));
                self.panel.set(true)
            }
            "runtime.manifests.list" => {
                let all = rows(&r["manifests"]);
                self.review.manifests.set(all.clone());
                let mut labels: Vec<_> = all.iter().map(|v| string(&v["displayName"])).collect();
                labels.sort_by_key(|s| s != "Peer Core");
                println!("{}", json!({"manifests":all.len(),"selector":labels}));
                self.engines.set(labels);
                if !crate::core_rpc::mock_mode() {
                    call("runtime.instances.probe", json!({"all":true}))
                }
            }
            "runtime.instances.probe" => {
                let probes = rows(&r["probes"]);
                println!(
                    "{}",
                    json!({"probes":probes.len(),"models":probes.iter().map(crate::composer::models).collect::<Vec<_>>()})
                );
                self.composer.probes.set(probes)
            }
            "directory_changed" if self.ready.get_untracked() => {
                call("project.bot.list", json!({}))
            }
            "conversation_changed"
                if self.ready.get_untracked()
                    && r["workspaceId"] == scope["workspaceId"]
                    && (r["conversationId"].is_null()
                        || r["conversationId"] == scope["conversationId"]) =>
            {
                self.history();
                if !self.composer.queued.with_untracked(Vec::is_empty) {
                    self.check_pending()
                }
            }
            "project.bot.hostConfigure" => call("project.bot.list", json!({})),
            "project.bot.list" => {
                let mut bots: Vec<_> = rows(&r["items"])
                    .into_iter()
                    .map(|v| {
                        let mut p = v["profile"].clone();
                        p["state"] = v["state"].clone();
                        p["activeRuntimeBinding"] = v["activeRuntimeBinding"].clone();
                        p
                    })
                    .collect();
                bots.sort_by_key(|b| b["kind"] != "global");
                let saved = crate::companion_store::get(|st| st.last_active_bot_id.clone());
                if let Some(p) = bots
                    .iter()
                    .find(|p| p["workspaceId"] == saved)
                    .or_else(|| bots.iter().find(|p| p["kind"] != "global"))
                    .or(bots.first())
                {
                    if self.active.get_untracked().is_null()
                        || (!self.ready.get_untracked() && !self.timeline.loading.get_untracked())
                    {
                        self.select(p.clone())
                    } else if p["workspaceId"] == scope["workspaceId"] {
                        self.active.set(p.clone())
                    }
                }
                self.bots.set(bots);
            }
            "project.bot.submitInput" => {
                self.composer.inflight.set(String::new());
                if r["input"]["inputId"] == q["inputId"] || crate::core_rpc::mock_mode() {
                    self.settle(&string(&q["inputId"]), true);
                } else {
                    self.check_pending()
                }
                self.history()
            }
            "project.bot.readConversation" if q["view"] == "cards" => {
                let cards = rows(&r["cards"]);
                let mut handoffs = cards.iter().filter(|c| c["handoff"].is_object());
                if let Some(c) = handoffs
                    .clone()
                    .find(|c| c["resolvedState"] == "open")
                    .or_else(|| handoffs.next_back())
                {
                    println!("{}", json!({"handoff":c["handoff"]}));
                    self.card.set(c.clone());
                } else {
                    self.card.set(V::Null)
                }
            }
            "project.bot.readConversation" if q["view"] == "interactions" => self.reconcile(&r),
            "project.bot.readConversation" => self.page(&q, &r),
            "activity"
                if r["workspaceId"] == scope["workspaceId"]
                    && r["conversationId"] == scope["conversationId"] =>
            {
                if r["turnId"].is_string() {
                    self.turn.set(string(&r["turnId"]));
                }
                match r["phase"].as_str() {
                    Some("responding") => {
                        self.waiting.set(true);
                        let s = string(&r["replyText"]);
                        if self.stream.get_untracked() != s {
                            println!("{}", json!({"stream":s.chars().count()}));
                            self.stream.set(s);
                            self.arrived()
                        }
                    }
                    Some("tool") => {
                        self.waiting.set(true);
                        self.target
                            .set(string(&r["segments"][0]["trace"]["targetSummary"]));
                        self.approvals();
                    }
                    Some("done" | "error" | "stopped") => {
                        self.stream.set(String::new());
                        self.turn.set(String::new());
                        self.waiting.set(false);
                        self.composer.approval.set(V::Null);
                        if r["phase"] != "done" {
                            self.status.set(
                                if r["phase"] == "stopped" {
                                    "已停止回复"
                                } else {
                                    "回复中断，请核对会话状态"
                                }
                                .into(),
                            )
                        }
                        self.history()
                    }
                    _ => {}
                }
            }
            "project.bot.listApprovals" if q["streamId"] == self.turn.get_untracked() => {
                if let Some(card) = rows(&r["directCards"])
                    .into_iter()
                    .find(|c| c["resolvedState"] == "open")
                {
                    println!("{}", json!({"approval":card["content"]}));
                    self.composer.approval.set(card)
                } else if self.waiting.get_untracked() {
                    set_timeout(std::time::Duration::from_millis(250), move || {
                        if q["streamId"] == self.turn.get_untracked()
                            && self.composer.approval.get_untracked().is_null()
                        {
                            self.scoped("project.bot.listApprovals", q)
                        }
                    });
                }
            }
            "project.bot.decideApproval" => {
                self.composer.approval.set(V::Null);
                self.approvals()
            }
            "project.matter.list" => {
                let active = rows(&r["active"]);
                if let Some(m) = active
                    .iter()
                    .find(|v| v["latestReportArtifact"].is_object())
                    .or(active.first())
                {
                    self.open(m.clone())
                }
                self.matters.set(active)
            }
            "project.matter.get" => {
                let m = &r["matter"];
                self.detail.set(m.clone());
                for kind in ["specArtifact", "latestReportArtifact"] {
                    if let Some(path) = m[kind]["relativePath"].as_str() {
                        call(
                            "project.matter.read_artifact",
                            json!({"workspaceId":q["workspaceId"],"matterId":q["matterId"],"relativePath":path,"version":1}),
                        );
                    }
                }
            }
            "project.matter.read_artifact" => {
                let preview = string(&r["text"]);
                println!(
                    "{}",
                    json!({"artifact":q["relativePath"],"bytes":preview.len()})
                );
                if q["relativePath"] == "spec.md" {
                    self.spec.set(preview)
                } else {
                    self.report.set(preview)
                }
            }
            _ => {}
        }
    }
}

fn approval_request(ws: &V, c: &V, decision: &str) -> Option<V> {
    if !matches!(decision, "allow_once" | "allow_always" | "deny")
        || !c["refs"]["approvalId"].is_string()
    {
        return None;
    }
    if let Some(allowed) = c["allowedDecisions"].as_array() {
        if !allowed.iter().any(|v| v == decision) {
            return None;
        }
        if !c["policyRevision"].is_null() {
            return Some(
                json!({"workspaceId":ws,"operationId":id(),"approvalId":c["refs"]["approvalId"],"decision":decision,"expectedPolicyRevision":c["policyRevision"]}),
            );
        }
    }
    if decision == "allow_always" {
        return None;
    }
    let mut p = rows(&c["actions"]).iter().find(|a| {
        a["id"]
            == if decision == "deny" {
                "reject"
            } else {
                "allow"
            }
            && a["channel"] == "project-agent:decide-approval"
            && a["payload"]["approvalId"] == c["refs"]["approvalId"]
    })?["payload"]
        .clone();
    p["workspaceId"] = ws.clone();
    Some(p)
}
#[test]
fn approval_scope_is_core_owned() {
    let mut c = json!({"refs":{"approvalId":"a"},"allowedDecisions":["allow_once","deny"],"policyRevision":4});
    assert!(approval_request(&json!("w"), &c, "allow_always").is_none());
    c["allowedDecisions"] = json!(["allow_always"]);
    let p = approval_request(&json!("w"), &c, "allow_always").unwrap();
    assert_eq!(p["expectedPolicyRevision"], 4);
    assert!(p["duration"].is_null());
}
