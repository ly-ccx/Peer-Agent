//! Local projections and drafts. Only Core decides outcomes.
use crate::session::{Session, call, id, rows, string};
use nsh_core::prelude::*;
use serde_json::{Value as V, json};

#[derive(Copy, Clone)]
pub struct Review {
    pub page: Signal<String>,
    pub confirm: Signal<String>,
    pub gate: Signal<V>,
    pub choices: Signal<Vec<String>>,
    pub notes: Signal<String>,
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
            choices: signal(vec![]),
            notes: signal(String::new()),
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
fn answers(g: &V, choices: &[String], notes: &str) -> Vec<V> {
    rows(&g["questions"])
        .iter()
        .zip(choices)
        .map(|(q, id)| {
            if q["allowFreeText"] != false && q["questionId"] == "notes" && !notes.trim().is_empty()
            {
                json!({"questionId":q["questionId"],"text":notes})
            } else {
                json!({"questionId":q["questionId"],"optionId":id})
            }
        })
        .collect()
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
        self.deciding.set(true);
        call("project.bot.actHandoffCard", p);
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
    pub fn answer(self, race: bool) {
        let r = self.review;
        let g = r.gate.get_untracked();
        if r.sending.get_untracked() || self.composing.get_untracked() || g.is_null() {
            return;
        }
        let notes = r.notes.get_untracked();
        let mut payload = json!({"version":1,"workspaceId":self.scope()["workspaceId"],"operationId":id(),"matterId":g["matterId"],"gateId":g["gateId"],"expectedVersion":g["version"],"expectedMatterVersion":g["expectedMatterVersion"],"answers":answers(&g,&r.choices.get_untracked(),&notes)});
        if race {
            payload["answers"][0]["optionId"] = json!("no");
        }
        r.sending.set(true);
        call("project.matter.answer_gate", payload);
    }
    pub fn decision_result(self, method: &str, q: &V, v: &V) {
        let r = self.review;
        if method == "project.matter.ask_gate" && v["ok"] == true {
            let mut g = v["gate"].clone();
            g["matterId"] = q["matterId"].clone();
            println!(
                "{}",
                json!({"questions":rows(&g["questions"]).len(),"version":g["version"]})
            );
            r.choices.set(
                rows(&g["questions"])
                    .iter()
                    .map(|q| string(&q["options"][0]["id"]))
                    .collect(),
            );
            r.gate.set(g);
            r.reply.set(String::new());
            r.notes.set(String::new());
            r.page.set("gate".into());
        } else {
            r.sending.set(false);
            println!(
                "{}",
                json!({"gateOutcome":v.get("code").cloned().unwrap_or(v["ok"].clone()),"draft":r.notes.get_untracked(),"answers":q["answers"]})
            );
            r.reply.set(if v["code"] == "VERSION_CONFLICT" {
                "VERSION_CONFLICT   该决定已更新，草稿已保留。".into()
            } else if v["ok"] == true {
                "决定已提交".into()
            } else {
                string(&v["code"])
            });
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_replaces_option() {
        let g =
            json!({"questions":[choice("scope","a","yes","no"),choice("notes","b","yes","no")]});
        let a = answers(&g, &["no".into(), "yes".into()], "first\nsecond");
        assert_eq!(
            V::Array(a),
            json!([{"questionId":"scope","optionId":"no"},{"questionId":"notes","text":"first\nsecond"}])
        );
    }
}
