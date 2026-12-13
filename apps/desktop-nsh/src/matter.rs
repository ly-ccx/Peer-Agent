//! Scope each fetch to the current Bot, selection and refresh generation.
use crate::session::{Session, id, rows, string};
use serde_json::{Value as V, json};

impl Session {
    pub fn reload_matters(self) {
        if self.review.sending.get_untracked() || self.composing.get_untracked() {
            return;
        }
        self.review.cursors.set(V::Null);
        self.fetch_matters(json!({}))
    }
    pub fn more_matters(self) {
        let page = self.review.cursors.get_untracked();
        if page.is_object() {
            self.review.cursors.set(V::Null);
            self.fetch_matters(page)
        }
    }
    fn fetch_matters(self, page: V) {
        let token = id();
        self.review.list_request.set(token.clone());
        self.scoped(
            "project.matter.list",
            json!({"workspaceId":self.bot_id(),"_flight":token,"page":page}),
        );
    }
    pub fn open(self, m: V) {
        let r = self.review;
        if r.sending.get_untracked() || self.composing.get_untracked() {
            return;
        }
        let token = id();
        r.request.set(token.clone());
        r.changes.set(V::Null);
        r.events.set(vec![]);
        self.spec.set(String::new());
        self.report.set(String::new());
        if self.detail.get_untracked()["matterId"] != m["matterId"] {
            r.tab.set(0)
        }
        self.detail.set(m.clone());
        self.restore_gate(&m);
        let req = json!({"workspaceId":self.bot_id(),"matterId":m["matterId"],"_flight":token});
        self.scoped("project.matter.get", req.clone());
        self.scoped("project.matter.events", req);
    }
    pub fn matter_result(self, method: &str, q: &V, r: &V) {
        let review = self.review;
        let list = method == "project.matter.list";
        let flight = if list {
            review.list_request
        } else {
            review.request
        };
        if q["_flight"] != flight.get_untracked() {
            return;
        }
        if r["ok"] == false {
            review.summary.set("读取未完成，请刷新".into());
            return;
        }
        match method {
            "project.matter.list" => {
                let more = q["page"] != json!({});
                let mut items = if more {
                    self.matters.get_untracked()
                } else {
                    vec![]
                };
                let mut cursors = json!({});
                for group in ["needsYou", "active", "delivered", "cancelled"] {
                    let cursor = format!("{group}Cursor");
                    if more && !q["page"][&cursor].is_string() {
                        continue;
                    }
                    if r[&cursor].is_string() && r[&cursor] != q["page"][&cursor] {
                        cursors[&cursor] = r[&cursor].clone()
                    }
                    for m in rows(&r[group]) {
                        if !items.iter().any(|v: &V| v["matterId"] == m["matterId"]) {
                            items.push(m)
                        }
                    }
                }
                if cursors != json!({}) {
                    review.cursors.set(cursors)
                }
                if more {
                    self.matters.set(items);
                    return;
                }
                let current = self.detail.get_untracked();
                let selected = items
                    .iter()
                    .find(|m| m["matterId"] == current["matterId"])
                    .or_else(|| items.iter().find(|m| m["openGate"].is_object()))
                    .or_else(|| {
                        std::env::args()
                            .any(|a| a == "--lab")
                            .then(|| items.iter().find(|m| m["latestReportArtifact"].is_object()))
                            .flatten()
                    })
                    .cloned();
                self.matters.set(items);
                if let Some(m) = selected {
                    self.open(m)
                } else if !review.sending.get_untracked() {
                    self.detail.set(V::Null);
                    review.gate.set(V::Null)
                }
            }
            "project.matter.get" => {
                let m = &r["matter"];
                if m["matterId"] != q["matterId"] {
                    return;
                }
                if !review.sending.get_untracked() && !self.composing.get_untracked() {
                    self.detail.set(m.clone());
                    self.restore_gate(m);
                }
                for kind in ["specArtifact", "latestReportArtifact", "latestDiffArtifact"] {
                    if let Some(path) = m[kind]["relativePath"].as_str() {
                        let mut req = q.clone();
                        req["relativePath"] = json!(path);
                        req["maxBytes"] = json!(262144);
                        self.scoped("project.matter.read_artifact", req);
                    }
                }
            }
            "project.matter.events" => {
                let events = rows(&r["events"]);
                let last = events
                    .last()
                    .and_then(|v| v["seq"].as_u64())
                    .unwrap_or_default();
                review.events.update(|v| v.extend(events));
                if last > q["afterSeq"].as_u64().unwrap_or_default()
                    && Some(last) < r["latestSeq"].as_u64()
                {
                    let mut next = q.clone();
                    next["afterSeq"] = json!(last);
                    self.scoped("project.matter.events", next);
                }
            }
            "project.matter.read_artifact" => {
                let m = self.detail.get_untracked();
                let Some(kind) = ["specArtifact", "latestReportArtifact", "latestDiffArtifact"]
                    .into_iter()
                    .find(|key| m[*key]["relativePath"] == q["relativePath"])
                else {
                    return;
                };
                if r["truncated"] != false
                    || !r["text"].is_string()
                    || r["sha256"] != m[kind]["sha256"]
                {
                    review.summary.set("产物已变化或不完整，请刷新".into());
                    return;
                }
                let text = string(&r["text"]);
                println!(
                    "{}",
                    json!({"artifact":q["relativePath"],"bytes":text.len()})
                );
                match kind {
                    "specArtifact" => self.spec.set(text),
                    "latestReportArtifact" => self.report.set(text),
                    _ => match serde_json::from_str(&text) {
                        Ok(diff) => review.changes.set(diff),
                        Err(_) => review.summary.set("无法解析改动清单".into()),
                    },
                }
            }
            _ => {}
        }
    }
}
// Round 28 diff.json describes files, never hunks. Only render actual unified
// patches supplied in a fenced report block for this run.
pub fn patch(report: &str) -> Option<String> {
    let mut lines = report.lines();
    let mut blocks = vec![];
    while let Some(line) = lines.next() {
        if matches!(line.trim(), "```diff" | "```patch") {
            let mut block = String::new();
            for line in lines.by_ref() {
                if line.trim() == "```" {
                    if block.starts_with("diff --git ") && block.contains("\n@@ ") {
                        blocks.push(block)
                    }
                    break;
                }
                block.push_str(line);
                block.push('\n')
            }
        }
    }
    (!blocks.is_empty()).then(|| blocks.concat())
}
#[test]
fn never_synthesize_hunks() {
    assert!(patch("summary").is_none());
    assert!(patch("```diff\ndiff --git a/a b/a\n@@ -0 +1 @@\n+x").is_none());
    assert!(patch("```diff\ndiff --git a/a b/a\n@@ -0 +1 @@\n+x\n```").is_some());
}
