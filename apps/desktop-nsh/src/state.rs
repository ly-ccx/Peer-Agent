//! Local projections and drafts. Only Core decides outcomes.
use crate::session::{Session, call, id, rows, string};
use nsh_core::prelude::*;
use serde_json::{Value as V, json};

#[derive(Copy, Clone)]
pub struct Review {
    pub page: Signal<String>,
    pub confirm: Signal<String>,
    pub gate: Signal<V>,
    pub draft: Signal<crate::gate::Draft>,
    pub tab: Signal<usize>,
    pub events: Signal<Vec<V>>,
    pub changes: Signal<V>,
    pub summary: Signal<String>,
    pub request: Signal<String>,
    pub work_trigger: ElementRef,
    pub back: ElementRef,
    pub list_request: Signal<String>,
    pub cursors: Signal<V>,
    pub sending: Signal<bool>,
    pub reply: Signal<String>,
    pub diff: ComponentRef<nsh_base::DiffView>,
    pub first: Signal<usize>,
    pub offset: Signal<f32>,
    pub saved: Signal<f32>,
    pub anchor: Signal<usize>,
    pub usage: Signal<bool>,
    pub trigger: ElementRef,
    pub manifests: Signal<Vec<V>>,
    pub web: ElementRef,
    pub editor: ElementRef,
}
impl Review {
    pub fn new() -> Self {
        Self {
            page: signal(String::new()),
            confirm: signal(String::new()),
            gate: signal(V::Null),
            draft: signal(Default::default()),
            tab: signal(0),
            events: signal(vec![]),
            changes: signal(V::Null),
            summary: signal(String::new()),
            request: signal(String::new()),
            work_trigger: element_ref(),
            back: element_ref(),
            list_request: signal(String::new()),
            cursors: signal(V::Null),
            sending: signal(false),
            reply: signal(String::new()),
            diff: component_ref(),
            first: signal(5000),
            offset: signal(0.),
            saved: signal(0.),
            anchor: signal(0),
            usage: signal(false),
            trigger: element_ref(),
            manifests: signal(vec![]),
            web: element_ref(),
            editor: element_ref(),
        }
    }
}
fn choice(q: &str, prompt: &str, a: &str, b: &str) -> V {
    json!({"questionId":q,"prompt":prompt,"options":[{"id":"yes","label":a,"recommended":true},{"id":"no","label":b}]})
}
impl Session {
    pub fn handoff(self, action: &str) {
        let c = self.card.get_untracked();
        if self.deciding.get_untracked()
            || c["resolvedState"] != "open"
            || !rows(&c["handoff"]["actions"]).iter().any(|v| v == action)
        {
            return;
        }
        let mut p = crate::core_rpc::handoff(&self.scope()["workspaceId"], &c, id());
        p["action"] = json!(action);
        if action == "discard_changes" {
            let card = string(&c["cardId"]);
            if card.is_empty() {
                return;
            }
            if self.review.confirm.get_untracked() != card {
                self.review.confirm.set(card);
                return;
            }
            p["confirmDiscard"] = json!(true);
        }
        self.review.confirm.set(String::new());
        self.submit_decision("project.bot.actHandoffCard", &c, p);
    }
    pub fn ask(self) {
        let Some(m) = self
            .matters
            .get_untracked()
            .into_iter()
            .find(|m| m["status"] == "pending")
        else {
            return;
        };
        call(
            "project.matter.ask_gate",
            json!({"version":1,"workspaceId":self.scope()["workspaceId"],"operationId":id(),"matterId":m["matterId"],"revision":m["revision"],"contextMd":"桌面原生实验已生成报告。请确认试点范围和交付条件。","questions":[choice("scope","发布范围","小范围试点","暂缓发布"),choice("paper","验收范围 · Paper","纳入","跳过"),choice("dark","验收范围 · Obsidian","纳入","跳过"),choice("notes","附加条件","按当前计划","另行讨论")]}),
        );
    }
}
