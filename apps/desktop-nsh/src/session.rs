use crate::core_rpc::{Core, Event, handoff};
use nsh_core::prelude::*;
use serde_json::{Value as V, json};
use std::{
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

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
    format!(
        "nsh-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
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
    pub engine: Signal<usize>,
    pub draft: Signal<String>,
    pub attached: Signal<bool>,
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
            engine: signal(0),
            draft: signal(String::new()),
            attached: signal(false),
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
            panel: signal(false),
            dark: signal(false),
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
        if self.waiting.get_untracked()
            || self.deciding.get_untracked()
            || self.review.sending.get_untracked()
        {
            return;
        }
        let changed = self.scope()["workspaceId"] != profile["workspaceId"];
        if changed {
            self.review.confirm.set(String::new());
            self.review.gate.set(V::Null);
            self.review.page.set(String::new());
            self.draft.set(String::new());
        }
        self.active.set(profile);
        self.attached.set(false);
        self.card.set(V::Null);
        self.messages.set(vec![]);
        self.matters.set(vec![]);
        self.detail.set(V::Null);
        self.status.set(String::new());
        self.history();
        let mut cards = self.scope();
        cards["view"] = json!("cards");
        call("project.bot.readConversation", cards);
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
    fn history(self) {
        let mut req = self.scope();
        req["latest"] = json!(true);
        call("project.bot.readConversation", req);
    }
    // A drop may select the single fixture admitted by the launcher. No arbitrary path reads.
    pub fn drop_files(self, uris: &[String]) {
        let allowed = format!(
            "file://{}/studio/sample.png",
            std::env::var("HOME").unwrap()
        );
        if uris == [allowed] && std::env::var_os("NSH_SAMPLE_PNG").is_some() {
            self.attached.set(true);
            self.status.set(String::new())
        } else {
            self.status.set("隔离演示仅接受工作区的 sample.png".into())
        }
    }
    pub fn send(self) {
        let draft = self.draft.get_untracked();
        if self.composing.get_untracked()
            || self.waiting.get_untracked()
            || draft.trim().is_empty()
            || !self.ready.get_untracked()
        {
            return;
        }
        if self.engine.get_untracked() != 0 {
            self.status
                .set("仅预览引擎清单，请选择 Peer Core 发送".into());
            return;
        }
        self.status.set(String::new());
        self.waiting.set(true);
        self.messages
            .update(|v| v.push(json!({"role":"user","content":draft,"pending":true})));
        let mut req = self.scope();
        if self.attached.get_untracked() {
            let data = std::env::var("NSH_SAMPLE_PNG").unwrap();
            req["attachments"] = json!([{"kind":"image","sourceKind":"user_upload","name":"sample.png","mimeType":"image/png","id":id(),"size":68,"dataUrl":format!("data:image/png;base64,{data}")}]);
        }
        req["text"] = json!(draft);
        req["inputId"] = json!(id());
        req["surface"] = json!("desktop");
        call("project.bot.submitInput", req);
    }
    pub fn decide(self, approve: bool) {
        if self.deciding.get_untracked() {
            return;
        }
        let c = self.card.get_untracked();
        let ws = self.scope()["workspaceId"].clone();
        if c["resolvedState"] != "open" {
            return;
        }
        if c["handoff"].is_object() {
            self.deciding.set(true);
            call("project.bot.actHandoffCard", handoff(&ws, &c, id()));
        } else if let Some(action) = rows(&c["actions"]).iter().find(|a| {
            a["id"] == if approve { "allow" } else { "reject" }
                && a["channel"] == "project-agent:decide-approval"
        }) {
            let mut p = action["payload"].clone();
            if p["approvalId"] != c["refs"]["approvalId"] || !p["approvalId"].is_string() {
                return;
            }
            p["workspaceId"] = ws;
            self.deciding.set(true);
            call("project.bot.decideApproval", p);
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
        if q["workspaceId"].is_string() && q["workspaceId"] != scope["workspaceId"] {
            return;
        }
        if matches!(
            method,
            "project.matter.ask_gate" | "project.matter.answer_gate"
        ) {
            self.decision_result(method, &q, &r);
            return;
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
                call("project.bot.readConversation", req);
                self.history();
                return;
            }
        }
        if q["matterId"].is_string() && q["matterId"] != self.detail.get_untracked()["matterId"] {
            return;
        }
        if matches!(
            method,
            "project.bot.actHandoffCard" | "project.bot.decideApproval"
        ) {
            self.deciding.set(false)
        }
        if r["ok"] == false {
            if method == "project.bot.submitInput" {
                self.waiting.set(false);
                self.messages.update(|v| v.retain(|m| m["pending"] != true));
                self.history()
            }
            self.status.set(format!(
                "{} · {}",
                method,
                r.get("reason").or(r.get("code")).unwrap_or(&r)
            ));
            return;
        }
        match method {
            "disconnected" => {
                self.ready.set(false);
                self.waiting.set(false);
                self.deciding.set(false);
                self.review.sending.set(false);
                self.review.confirm.set(String::new());
                self.status.set("连接中断，请核对未完成的操作".into());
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
                let labels: Vec<_> = [
                    "Peer Core",
                    "Codex CLI",
                    "Google Antigravity",
                    "Claude Code",
                ]
                .iter()
                .filter_map(|&s| {
                    all.iter()
                        .find(|v| v["displayName"] == s)
                        .map(|v| string(&v["displayName"]))
                })
                .collect();
                println!("{}", json!({"manifests":all.len(),"selector":labels}));
                if labels.first().map(String::as_str) == Some("Peer Core") {
                    self.engines.set(labels)
                }
            }
            "project.bot.hostConfigure" => call("project.bot.list", json!({})),
            "project.bot.list" => {
                let mut bots: Vec<_> = rows(&r["items"])
                    .into_iter()
                    .map(|v| v["profile"].clone())
                    .collect();
                bots.sort_by_key(|b| b["kind"] != "global");
                if let Some(p) = bots
                    .iter()
                    .find(|p| p["workspaceId"] == self.scope()["workspaceId"])
                    .or_else(|| bots.iter().find(|p| p["displayName"] == "Peer Desktop"))
                    .or(bots.first())
                {
                    self.select(p.clone())
                }
                self.bots.set(bots);
            }
            "project.bot.submitInput" => {
                self.attached.set(false);
                if self.draft.get_untracked() == q["text"] {
                    self.draft.set(String::new())
                }
                self.history()
            }
            "project.bot.readConversation" if q["view"] == "cards" => {
                if let Some(c) = rows(&r["cards"])
                    .into_iter()
                    .find(|c| c["resolvedState"] == "open" && c["handoff"].is_object())
                {
                    println!("{}", json!({"handoff":c["handoff"]}));
                    self.card.set(c)
                }
            }
            "project.bot.readConversation" => {
                let messages: Vec<_> = rows(&r["messages"])
                    .into_iter()
                    .filter(|m| matches!(m["kind"].as_str(), Some("agent_reply" | "user_input")))
                    .collect();
                println!("{}", json!({"history":messages.len()}));
                if self.waiting.get_untracked()
                    && self
                        .messages
                        .with_untracked(|v| v.last().is_some_and(|v| v["pending"] == true))
                    && messages.len() < self.messages.with_untracked(Vec::len)
                {
                    return;
                }
                self.messages.set(messages);
                self.ready.set(true);
                self.list.scroll_to_end(false);
            }
            "activity"
                if r["workspaceId"] == scope["workspaceId"]
                    && r["conversationId"] == scope["conversationId"] =>
            {
                match r["phase"].as_str() {
                    Some("responding") => {
                        let s = string(&r["replyText"]);
                        if self.stream.get_untracked() != s {
                            println!("{}", json!({"stream":s.chars().count()}));
                            self.stream.set(s)
                        }
                    }
                    Some("tool") => {
                        let mut req = scope;
                        req["streamId"] = r["turnId"].clone();
                        req["directTurn"] = json!(true);
                        self.turn.set(string(&r["turnId"]));
                        self.target
                            .set(string(&r["segments"][0]["trace"]["targetSummary"]));
                        call("project.bot.listApprovals", req);
                    }
                    Some("done" | "error" | "stopped") => {
                        self.stream.set(String::new());
                        self.turn.set(String::new());
                        self.waiting.set(false);
                        self.card.set(V::Null);
                        if r["phase"] != "done" {
                            self.status.set(format!("回合结束 · {}", r["phase"]))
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
                    self.card.set(card)
                } else if self.waiting.get_untracked() {
                    set_timeout(std::time::Duration::from_millis(250), move || {
                        if q["streamId"] == self.turn.get_untracked()
                            && self.card.get_untracked().is_null()
                        {
                            call("project.bot.listApprovals", q)
                        }
                    });
                }
            }
            "project.bot.decideApproval" | "project.bot.actHandoffCard" => self.card.set(V::Null),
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
