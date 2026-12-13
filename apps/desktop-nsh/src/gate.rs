//! Drafts are presentation state. Round 28 accepts exactly optionId XOR text.
use crate::{
    companion_store as store,
    session::{Session, call, id, rows, string},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::collections::BTreeMap;

#[derive(Default, Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    pub option_ids: Vec<String>,
    pub multi: bool,
    pub text: String,
}
#[derive(Default, Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct Draft {
    pub questions: BTreeMap<String, Answer>,
    pub notes: String,
}
fn key(ws: &str, g: &V) -> String {
    json!([ws, g["matterId"], g["gateId"], g["version"]]).to_string()
}
fn encode(g: &V, d: &Draft) -> Result<Vec<V>, &'static str> {
    let questions = rows(&g["questions"]);
    let notes_at = questions.iter().rposition(|q| q["allowFreeText"] != false);
    let mut answers = vec![];
    for (i, q) in questions.iter().enumerate() {
        let qid = string(&q["questionId"]);
        let a = d.questions.get(&qid).ok_or("请逐题选择或填写回复")?;
        let mut labels = vec![];
        for id in &a.option_ids {
            let o = rows(&q["options"])
                .into_iter()
                .find(|o| o["id"] == *id)
                .ok_or("选项已变化，请刷新核对")?;
            labels.push(string(&o["label"]));
        }
        let notes = notes_at == Some(i) && !d.notes.trim().is_empty();
        if labels.is_empty() && a.text.trim().is_empty() {
            return Err("请逐题选择或填写回复");
        }
        if labels.len() == 1 && a.text.trim().is_empty() && !notes {
            answers.push(json!({"questionId":qid,"optionId":a.option_ids[0]}));
            continue;
        }
        if q["allowFreeText"] == false {
            return Err("此题仅支持单选");
        }
        let mut lines = vec![];
        if !labels.is_empty() {
            lines.push(format!("已选：{}", labels.join("、")))
        }
        if !a.text.trim().is_empty() {
            lines.push(a.text.clone())
        }
        if notes {
            lines.push(format!("补充说明：{}", d.notes))
        }
        let text = lines.join("\n");
        if text.len() > 2048 {
            return Err("单题回复含选项和说明最多 2048 字节，请精简");
        }
        answers.push(json!({"questionId":qid,"text":text}));
    }
    if answers.is_empty() || (!d.notes.is_empty() && notes_at.is_none()) {
        return Err("当前问题不支持此回复");
    }
    Ok(answers)
}
impl Session {
    pub fn gate_matches_store(self) -> bool {
        let gate = self.review.gate.get_untracked();
        let k = key(&self.bot_id(), &gate);
        store::get(|st| st.gate_drafts.get(&k) == Some(&self.review.draft.get_untracked()))
    }
    pub fn restore_gate(self, m: &V) {
        let r = self.review;
        let mut g = m["openGate"].clone();
        if !g["gateId"].is_string() || !g["version"].is_u64() {
            r.gate.set(V::Null);
            return;
        }
        g["matterId"] = m["matterId"].clone();
        let k = key(&self.bot_id(), &g);
        if g == r.gate.get_untracked() {
            return;
        }
        let draft = store::get(|st| st.gate_drafts.get(&k).cloned()).unwrap_or_default();
        println!(
            "{}",
            json!({"restoredGate":g["gateId"],"version":g["version"],"questions":rows(&g["questions"]).len(),"draftCount":draft.questions.len()})
        );
        r.draft.set(draft);
        r.reply.set(String::new());
        r.gate.set(g);
    }
    pub fn edit_gate(self, edit: impl FnOnce(&mut Draft)) {
        let r = self.review;
        let g = r.gate.get_untracked();
        if r.sending.get_untracked() || g.is_null() {
            return;
        }
        let key = key(&self.bot_id(), &g);
        r.draft.update(edit);
        if store::update(|st| {
            st.gate_drafts.insert(key, r.draft.get_untracked());
        })
        .is_err()
        {
            r.reply.set("草稿未写入磁盘，请保留此窗口".into())
        }
    }
    pub fn pick(self, q: &str, option: &str) {
        self.edit_gate(|d| {
            let a = d.questions.entry(q.into()).or_default();
            if let Some(i) = a.option_ids.iter().position(|v| v == option) {
                a.option_ids.remove(i);
            } else {
                if !a.multi {
                    a.option_ids.clear()
                }
                a.option_ids.push(option.into())
            }
        })
    }
    pub fn multi(self, q: &str) {
        self.edit_gate(|d| {
            let a = d.questions.entry(q.into()).or_default();
            a.multi = !a.multi;
            if !a.multi {
                a.option_ids.truncate(1)
            }
        })
    }
    pub fn answer(self, race: bool) {
        let r = self.review;
        let g = r.gate.get_untracked();
        if r.sending.get_untracked() || self.composing.get_untracked() || g.is_null() {
            return;
        }
        let answers = match encode(&g, &r.draft.get_untracked()) {
            Ok(a) => a,
            Err(reason) => {
                r.reply.set(reason.into());
                return;
            }
        };
        let mut payload = json!({"version":1,"workspaceId":self.scope()["workspaceId"],"operationId":id(),"matterId":g["matterId"],"gateId":g["gateId"],"expectedVersion":g["version"],"expectedMatterVersion":g["expectedMatterVersion"],"answers":answers});
        if race {
            payload["answers"][0] = json!({"questionId":g["questions"][0]["questionId"],"optionId":g["questions"][0]["options"][1]["id"]});
            payload["_flight"] = json!("lab-race")
        }
        r.sending.set(true);
        call("project.matter.answer_gate", payload)
    }
    pub fn decision_result(self, method: &str, q: &V, v: &V) {
        let r = self.review;
        if method == "project.matter.ask_gate" {
            if v["ok"] == true {
                let mut m = q.clone();
                m["openGate"] = v["gate"].clone();
                self.restore_gate(&m);
                for question in rows(&v["gate"]["questions"]) {
                    self.pick(
                        &string(&question["questionId"]),
                        &string(&question["options"][0]["id"]),
                    )
                }
                r.page.set("gate".into())
            }
            return;
        }
        r.sending.set(false);
        let g = r.gate.get_untracked();
        if q["gateId"] != g["gateId"] || q["expectedVersion"] != g["version"] {
            return;
        }
        println!(
            "{}",
            json!({"gateOutcome":v.get("code").cloned().unwrap_or(v["ok"].clone()),"gateId":g["gateId"]})
        );
        if std::env::args().any(|a| a == "--lab") {
            println!(
                "{}",
                json!({"gateOutcome":v["code"],"draft":r.draft.get_untracked().questions.values().find(|a|!a.text.is_empty()).map(|a|&a.text)})
            );
        }
        if q["_flight"] == "lab-race" {
            return;
        }
        if v["ok"] == true {
            let k = key(&self.bot_id(), &g);
            let removed = store::update(|st| {
                st.gate_drafts.remove(&k);
            });
            r.gate.set(V::Null);
            r.summary.set(
                if removed.is_ok() {
                    "决定已提交"
                } else {
                    "已提交，未能清理本地草稿"
                }
                .into(),
            );
            self.reload_matters();
        } else {
            r.reply.set(
                match v["code"].as_str() {
                    Some("VERSION_CONFLICT") => "对方已更新决定，草稿已保留。请刷新核对。",
                    Some("Timeout" | "OutcomeUnknown") => {
                        "提交结果待确认，草稿已保留。请刷新核对。"
                    }
                    _ => "未能提交，草稿已保留。请检查回复或刷新。",
                }
                .into(),
            );
        }
    }
}
#[test]
fn gate_identity_and_round28_wire() {
    let g = json!({"matterId":"a","gateId":"b","version":1,"questions":[{"questionId":"one","allowFreeText":false,"options":[{"id":"x","label":"X"}]},{"questionId":"many","options":[{"id":"x","label":"X"},{"id":"y","label":"Y"}]}]});
    let mut newer = g.clone();
    newer["version"] = json!(2);
    assert_ne!(key("ws", &g), key("ws", &newer));
    assert_ne!(key("ws", &g), key("other", &g));
    let mut d = Draft::default();
    assert!(encode(&g, &d).is_err());
    d.questions.insert(
        "one".into(),
        Answer {
            option_ids: vec!["x".into()],
            ..Default::default()
        },
    );
    d.questions.insert(
        "many".into(),
        Answer {
            option_ids: vec!["y".into(), "x".into()],
            multi: true,
            text: "备注".into(),
        },
    );
    d.notes = "全局".into();
    assert_eq!(
        encode(&g, &d).unwrap(),
        vec![
            json!({"questionId":"one","optionId":"x"}),
            json!({"questionId":"many","text":"已选：Y、X\n备注\n补充说明：全局"})
        ]
    );
    d.notes = "长".repeat(700);
    assert!(encode(&g, &d).is_err());
}
