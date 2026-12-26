//! Only the local Control adapter can call the owner command. A projected
//! MatterAsk carries host-bound identity and cannot select the answer branch.
use super::*;
use peer_protocol::orchestration::{MAX_INPUT_BYTES, MAX_SAFE, failure, valid_operation};
use peer_store::matter::{MatterEventDraft, MatterStoreResult, decision_gates::GateDraft};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Question {
    question_id: String,
    prompt: String,
    options: Vec<Choice>,
    #[serde(default = "yes")]
    allow_free_text: bool,
}
fn yes() -> bool {
    true
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    id: String,
    label: String,
    #[serde(default)]
    recommended: bool,
}

fn credential_free(s: &str) -> bool {
    crate::memory_secret_reason(s).is_none()
        && peer_store::memory_markdown::redact_credential_text(s) == s
}

fn safe_single_line(s: &str) -> bool {
    !s.chars().any(char::is_control) && credential_free(s)
}

fn safe_multiline(s: &str) -> bool {
    !s.chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        && credential_free(s)
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.trim() == s && safe_single_line(s)
}
fn questions(p: &Value) -> MatterStoreResult<Value> {
    validate_questions(p, 4)
}
pub(crate) fn validate_questions(p: &Value, max_options: usize) -> MatterStoreResult<Value> {
    let mut list: Vec<Question> =
        serde_json::from_value(p["questions"].clone()).map_err(|_| MatterStoreError::Invalid)?;
    let mut keys = HashSet::new();
    if !(1..=8).contains(&list.len())
        || !p["contextMd"]
            .as_str()
            .is_some_and(|s| s.len() <= 4096 && safe_multiline(s))
    {
        return Err(MatterStoreError::Invalid);
    }
    for q in &mut list {
        if !valid_id(&q.question_id)
            || !keys.insert(q.question_id.clone())
            || !safe_single_line(&q.prompt)
            || !(1..=140).contains(&q.prompt.trim().chars().count())
            || !(2..=max_options).contains(&q.options.len())
            || q.options.iter().filter(|o| o.recommended).count() != 1
        {
            return Err(MatterStoreError::Invalid);
        }
        q.prompt = q.prompt.trim().to_owned();
        let mut ids = HashSet::new();
        let mut labels = HashSet::new();
        for o in &mut q.options {
            if o.label.len() > 2048
                || !valid_id(&o.id)
                || !ids.insert(o.id.clone())
                || !safe_single_line(&o.label)
                || o.label.trim().is_empty()
                || !labels.insert(
                    o.label
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .to_lowercase(),
                )
            {
                return Err(MatterStoreError::Invalid);
            }
            o.label = o.label.trim().to_owned();
        }
    }
    Ok(json!(list))
}

pub(crate) fn answer_summary(gate: &Value, answers: &Value) -> MatterStoreResult<String> {
    let bad = MatterStoreError::Invalid;
    let list = answers.as_array().ok_or(bad)?;
    let questions: Vec<Question> = serde_json::from_value(gate["questions"].clone())?;
    if questions.len() != list.len() {
        return Err(MatterStoreError::Invalid);
    }
    let mut summary = Vec::new();
    for q in questions {
        let a = list
            .iter()
            .find(|a| a["questionId"] == q.question_id)
            .ok_or(MatterStoreError::Invalid)?;
        if a.as_object().is_none_or(|obj| obj.len() != 2) {
            return Err(MatterStoreError::Invalid);
        }
        let text = match (a.get("optionId"), a.get("text")) {
            (Some(Value::String(id)), None) => q
                .options
                .iter()
                .find(|o| o.id == *id)
                .map(|o| o.label.as_str())
                .ok_or(MatterStoreError::Invalid)?,
            (None, Some(Value::String(s)))
                if q.allow_free_text
                    && s.len() <= 2048
                    && !s.trim().is_empty()
                    && safe_multiline(s) =>
            {
                s.trim()
            }
            _ => return Err(MatterStoreError::Invalid),
        };
        summary.push(format!("{} {}", q.prompt, text));
    }
    Ok(summary.join("\n"))
}

fn fact(
    tx: &MatterWrite<'_>,
    id: &str,
    gate: &str,
    kind: &str,
    body: &str,
    run: Option<&str>,
) -> MatterStoreResult<u64> {
    let ask = kind == "needs_you";
    let author = match kind {
        "owner_reply" => "owner",
        "needs_you" if run.is_some() => "parent_bot",
        "needs_you" => "owner",
        _ => "host",
    };
    let event = tx.append_matter_event(
        id,
        MatterEventDraft {
            event_id: if ask {
                gate.to_owned()
            } else {
                Uuid::new_v4().to_string()
            },
            kind: kind.into(),
            author_role: author.into(),
            author_id: author.into(),
            run_id: run.map(str::to_owned),
            reply_to_event_id: (!ask).then(|| gate.to_owned()),
            blocking: ask,
            body: body.into(),
            payload_json: json!({"gateId":gate}).to_string(),
            artifact_path: None,
            artifact_sha256: None,
            created_at: now(),
        },
    )?;
    Ok(event.seq as u64)
}

fn retire(tx: &MatterWrite<'_>, id: &str, gate: &str, status: &str) -> MatterStoreResult<()> {
    tx.finish_gate(id, gate, status, None, &now())?;
    fact(tx, id, gate, "resolution", status, None)?;
    Ok(())
}

pub(super) fn clear_marker(doc: &mut Value) {
    if doc["openGateId"].is_string() {
        doc["needsYou"] = json!(doc["otherHumanGate"] == true || doc["needsYouBeforeGate"] == true);
        doc["openGateId"] = Value::Null;
        doc["needsYouBeforeGate"] = Value::Null;
    }
}

pub(super) fn brief_changed(
    tx: &MatterWrite<'_>,
    id: &str,
    doc: &mut Value,
) -> MatterStoreResult<()> {
    if let Some(gate) = doc["openGateId"].as_str() {
        retire(tx, id, gate, "superseded")?;
        clear_marker(doc);
    }
    Ok(())
}

pub(crate) fn before_terminal(
    tx: &MatterWrite<'_>,
    id: &str,
    doc: &Value,
) -> MatterStoreResult<()> {
    if doc["status"] == "delivered" && tx.open_gate(id)?.is_some() {
        return Err(MatterStoreError::Invalid);
    }
    Ok(())
}

pub(crate) fn after_revision(tx: &MatterWrite<'_>, id: &str, doc: &Value) -> MatterStoreResult<()> {
    if let Some(g) = tx.open_gate(id)? {
        if doc["status"] == "cancelled" || doc["cancelSettling"] == true {
            retire(
                tx,
                id,
                g["gateId"].as_str().ok_or(MatterStoreError::Invalid)?,
                "cancelled",
            )?;
        } else if unresolved_decision(doc) {
            return Err(MatterStoreError::Invalid);
        } else {
            tx.sync_gate_revision(
                id,
                doc["revision"].as_u64().ok_or(MatterStoreError::Invalid)?,
                &now(),
            )?;
        }
    }
    orphan::on_revision(tx, id, doc)
}

pub(crate) fn project(
    read: &MatterRead<'_>,
    id: &str,
    doc: &mut Value,
    detail: bool,
) -> MatterStoreResult<()> {
    if let Some(g) = read.open_gate(id)? {
        doc["openGate"] = g;
        doc["needsYou"] = true.into();
        if detail
            && !matches!(doc["status"].as_str(), Some("delivered" | "cancelled"))
            && doc["cancelSettling"] != true
            && doc["actions"].is_object()
        {
            doc["actions"]["answer"] = true.into();
        }
    } else if detail && let Some(last) = read.latest_gate_id(id)? {
        doc["lastGate"] = json!(read.gate(id, Some(&last))?);
        if doc["lastGate"]["status"] == "answered" {
            let activity =
                crate::sha256_json(&json!([doc["workspaceId"], id, "decision_answered", last]));
            if let Some(body) = read.cited_gate_reply(id, &last, &activity)? {
                doc["lastGate"]["ownerReplySummary"] = body.into();
            }
        }
    }
    Ok(())
}

#[derive(Debug)]
struct Rejection(Value);
impl From<MatterStoreError> for Rejection {
    fn from(e: MatterStoreError) -> Self {
        Self(failure(match e {
            MatterStoreError::Schema { .. } => "UNSUPPORTED_VERSION",
            MatterStoreError::Invalid => "INVALID_INPUT",
            MatterStoreError::NotFound => "NOT_FOUND",
            MatterStoreError::OperationConflict => "IDEMPOTENCY_CONFLICT",
            _ => "SOURCE_UNAVAILABLE",
        }))
    }
}

fn conflict(doc: &Value, gate: &Value) -> Rejection {
    let mut err = failure("VERSION_CONFLICT");
    err["details"] = json!({"matterId":doc["matterId"],"currentMatterVersion":doc["revision"],"gateId":gate["gateId"],
       "currentVersion":gate["version"],"status":gate["status"],"requestId":doc["needsYouDecision"]["requestId"]});
    if let Some(id) = gate["gateId"].as_str() {
        err["details"]["handle"] = json!(format!("gate:{id}"));
    } else if let Some(id) = doc["needsYouDecision"]["requestId"].as_str() {
        err["details"]["handle"] = json!(format!("decision:{id}"));
    } else {
        err["details"]["currentVersion"] = doc["revision"].clone();
        err["details"]["status"] = doc["status"].clone();
    }
    Rejection(err)
}

impl MatterService {
    pub fn owner_gate(&self, method: &str, p: &Value) -> std::result::Result<Value, Value> {
        self.gate_command(method, p, None)
    }

    pub(crate) fn gate_command(
        &self,
        method: &str,
        p: &Value,
        run: Option<&str>,
    ) -> std::result::Result<Value, Value> {
        self.commit_gate(method, p, run, None)
    }
    pub(crate) fn cite_owner_gate(
        &self,
        p: &Value,
        reply: &crate::vnext::context::OwnerReply,
    ) -> std::result::Result<Value, Value> {
        if reply.gates.iter().any(|g| {
            g["gateId"] == p["gateId"] && g["legacy"] == true && g["matterId"] == p["matterId"]
        }) {
            let bad = || failure("PERMISSION_DENIED");
            let answer = Answer {
                request_id: p["gateId"].as_str().ok_or_else(bad)?.into(),
                decision_revision: Some(p["expectedVersion"].as_u64().ok_or_else(bad)?),
                option_id: p["answers"][0]["optionId"].as_str().map(str::to_owned),
                text: p["answers"][0]["text"].as_str().map(str::to_owned),
            };
            let commit = self
                .answer_bound_decision(
                    &reply.workspace,
                    p["operationId"].as_str().ok_or_else(bad)?,
                    p["matterId"].as_str().ok_or_else(bad)?,
                    Some(MatterVersions {
                        revision: p["expectedMatterVersion"].as_u64().ok_or_else(bad)?,
                        brief_revision: None,
                    }),
                    answer,
                    Some(reply),
                )
                .map_err(|_| bad())?;
            let mut result = commit.receipt;
            result["replayed"] = commit.replay.into();
            return Ok(result);
        }
        self.commit_gate("project.matter.answer_gate", p, None, Some(reply))
    }
    fn commit_gate(
        &self,
        method: &str,
        p: &Value,
        run: Option<&str>,
        reply: Option<&crate::vnext::context::OwnerReply>,
    ) -> std::result::Result<Value, Value> {
        let ask = match method {
            "project.matter.ask_gate" => true,
            "project.matter.answer_gate" if run.is_none() => false,
            _ => return Err(failure("PERMISSION_DENIED")),
        };
        let bad = || failure("INVALID_INPUT");
        let ws = p["workspaceId"]
            .as_str()
            .filter(|s| is_valid_workspace_id(s))
            .ok_or_else(bad)?;
        let id = p["matterId"]
            .as_str()
            .filter(|s| valid_id(s))
            .ok_or_else(bad)?;
        let op = p["operationId"]
            .as_str()
            .filter(|s| valid_operation(s))
            .ok_or_else(bad)?;
        if p["version"] != 1 || p.to_string().len() > MAX_INPUT_BYTES {
            return Err(bad());
        }
        let required = if ask {
            &["revision"][..]
        } else {
            &["expectedVersion", "expectedMatterVersion"][..]
        };
        if required
            .iter()
            .any(|&key| !p[key].as_u64().is_some_and(|v| (1..=MAX_SAFE).contains(&v)))
        {
            return Err(bad());
        }
        let principal = if run.is_some() { "lead" } else { "owner" };
        let fingerprint = if let Some(r) = reply {
            json!(["owner_chat", method, p, r.logical, r.input, r.text])
        } else {
            json!([principal, method, p])
        };
        let key = if run.is_some() {
            format!("lead:{op}")
        } else {
            op.to_owned()
        };
        let commit = self
            .store
            .mutate(ws, &key, &fingerprint, |tx| {
                apply_gate(tx, ws, id, op, p, ask, run, reply)
            })
            .map_err(|e| e.0)?;
        let mut result = commit.receipt;
        result["replayed"] = commit.replay.into();
        Ok(result)
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_gate(
    tx: &MatterWrite<'_>,
    ws: &str,
    id: &str,
    op: &str,
    p: &Value,
    ask: bool,
    run: Option<&str>,
    reply: Option<&crate::vnext::context::OwnerReply>,
) -> std::result::Result<Value, Rejection> {
    let mut doc = tx.get(id)?;
    let versions = current_versions(&doc);
    let r = versions.revision;
    if r >= MAX_SAFE {
        return Err(MatterStoreError::Invalid.into());
    }
    let (gate, body, kind) = if ask {
        if p["revision"].as_u64() != Some(r) {
            return Err(conflict(&doc, &Value::Null));
        }
        if require_active(&doc).is_err() {
            return Err(Rejection(failure("ALREADY_TERMINAL")));
        }
        if unresolved_decision(&doc) {
            return Err(conflict(&doc, &Value::Null));
        }
        let qs = questions(p)?;
        if let Some(old) = tx.open_gate(id)? {
            retire(
                tx,
                id,
                old["gateId"].as_str().ok_or(MatterStoreError::Invalid)?,
                "superseded",
            )?;
        } else {
            doc["needsYouBeforeGate"] =
                json!(doc["needsYou"] == true && doc["otherHumanGate"] != true);
        }
        let gate = Uuid::new_v4().to_string();
        tx.create_gate(
            id,
            GateDraft {
                gate: &gate,
                expected: r + 1,
                context: p["contextMd"].as_str().ok_or(MatterStoreError::Invalid)?,
                questions: &qs,
                // The lead tool principal is a foreground turn, never a Worker run.
                run: None,
                at: &now(),
            },
        )?;
        doc["needsYou"] = true.into();
        doc["openGateId"] = json!(gate);
        (
            gate,
            qs[0]["prompt"]
                .as_str()
                .ok_or(MatterStoreError::Invalid)?
                .to_owned(),
            "decision_asked",
        )
    } else {
        let gate = p["gateId"]
            .as_str()
            .filter(|s| valid_id(s))
            .ok_or(MatterStoreError::Invalid)?;
        let g = tx.gate(id, Some(gate))?.ok_or(MatterStoreError::NotFound)?;
        if g["version"] != p["expectedVersion"] || p["expectedMatterVersion"] != r {
            return Err(conflict(&doc, &g));
        }
        if require_active(&doc).is_err() {
            return Err(Rejection(failure("ALREADY_TERMINAL")));
        }
        if g["status"] != "open" || g["expectedMatterVersion"] != r {
            return Err(conflict(&doc, &g));
        }
        let withdraw = reply.is_some() && p["answers"].is_null();
        let mut body = if withdraw {
            String::new()
        } else {
            answer_summary(&g, &p["answers"])?
        };
        if let Some(r) = reply {
            if g["linkedCoordinationRequestId"].is_string()
                || doc["otherHumanGate"] == true
                || doc["number"]
                    != r.gates
                        .iter()
                        .find(|f| f["gateId"] == gate)
                        .ok_or(MatterStoreError::Invalid)?["number"]
            {
                return Err(MatterStoreError::Invalid.into());
            }
            body = format!("主人在对话中回复：{}", r.text);
        }
        if withdraw {
            tx.finish_gate(id, gate, "cancelled", None, &now())?;
            body = "主人在对话中撤销了这个问题".into();
        } else {
            tx.answer_owner_gate(
                gate,
                g["version"].as_i64().ok_or(MatterStoreError::Invalid)?,
                &p["answers"],
            )?;
        }
        clear_marker(&mut doc);
        (
            gate.to_owned(),
            body,
            if withdraw {
                "status_changed"
            } else {
                "decision_answered"
            },
        )
    };
    doc["latestSeq"] = json!(fact(
        tx,
        id,
        &gate,
        if ask {
            "needs_you"
        } else if kind == "status_changed" {
            "resolution"
        } else {
            "owner_reply"
        },
        &body,
        run
    )?);
    let mut activity = Activity {
        activity_id: crate::sha256_json(&json!([ws, id, kind, gate])),
        seq: 0,
        kind: kind.into(),
        actor_kind: if run.is_some() { "main_bot" } else { "user" }.into(),
        operation_id: op.into(),
        created_at: now(),
        body: body.clone(),
        payload: json!({"gateId":gate}),
    };
    let run_ref = tx.runs(id, 0, 1, false)?.first().map(|r| {
        json!({
            "sessionId": r["sessionId"], "followUpEpoch": r["followUpEpoch"],
            "resultRevision": r["resultRevision"]
        })
    });
    if let Some(r) = reply {
        activity.payload["ownerInputId"] = r.input.clone().into();
        activity.payload["withdrawn"] = p["answers"].is_null().into();
        activity.payload["logicalConversationId"] = r.logical.clone().into();
    }
    activity.payload["priorRun"] = json!(run_ref);
    tx.activity(id, &mut activity)?;
    if ask {
        tx.publish_card(
            id,
            &activity.activity_id,
            "decision_gate",
            &json!({"gateId":gate,"createdAt":activity.created_at}),
        )?;
    }
    bump(&mut doc, true);
    tx.replace(id, versions, &doc)?;
    let mut result = receipt(&doc, &activity);
    result["gate"] = json!(tx.gate(id, Some(&gate))?);
    result["operationId"] = op.into();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    const ASK: &str = "project.matter.ask_gate";
    const ANSWER: &str = "project.matter.answer_gate";
    fn ask(id: &str) -> Value {
        json!({"version":1,"workspaceId":"ws","operationId":"ask","matterId":id,"revision":1,
        "contextMd":"**Release**","questions":[{"questionId":"q","prompt":" Which version? ",
        "options":[{"id":"a","label":"Stable","recommended":true},{"id":"b","label":"Preview"}]}]})
    }
    fn answer(id: &str, g: &Value) -> Value {
        json!({"version":1,"workspaceId":"ws","operationId":"answer","matterId":id,
        "gateId":g["gateId"],"expectedVersion":g["version"],"expectedMatterVersion":g["expectedMatterVersion"],
        "answers":[{"questionId":"q","optionId":"a"}]})
    }
    fn orphan_notices(home: &std::path::Path, ws: &str) -> usize {
        let k = peer_store::matter::v10::MatterKernelV10::open_live(home).unwrap();
        let bot = crate::BotProfileStore::new(home)
            .read(ws)
            .unwrap()
            .registration_id
            .unwrap();
        let l = k.logical_for_bot(ws, &bot).unwrap().unwrap();
        let snap = k
            .read_bot_projection_snapshot(ws, &bot, &l, None, 32)
            .unwrap();
        assert!(snap.mailbox.is_empty());
        snap.timeline
            .iter()
            .filter(|t| {
                t.entity_kind == "activity"
                    && t.purpose == "notice"
                    && serde_json::from_str::<Value>(&t.payload_json).unwrap()["notice"]["reason"]
                        == "matter_orphaned_in_progress"
            })
            .count()
    }
    fn fixture() -> (tempfile::TempDir, MatterService, String) {
        let home = tempfile::tempdir().unwrap();
        let s = MatterService::fixture(home.path(), "ws");
        let created = s
            .create_user(
                "ws",
                "create",
                parse(json!({"title":"Release","goal":"Publish","doneMeans":"Tests pass"}))
                    .unwrap(),
            )
            .unwrap();
        (
            home,
            s,
            created.receipt["matterId"].as_str().unwrap().to_owned(),
        )
    }
    fn change(s: &MatterService, id: &str, patch: Value) {
        change_in(s, "ws", id, patch)
    }
    fn change_in(s: &MatterService, ws: &str, id: &str, patch: Value) {
        s.store
            .write(ws, |tx| {
                let mut doc = tx.get(id)?;
                let v = current_versions(&doc);
                doc.as_object_mut()
                    .unwrap()
                    .extend(patch.as_object().unwrap().clone());
                bump(&mut doc, false);
                tx.replace(id, v, &doc)
            })
            .unwrap()
    }

    #[test]
    fn adr160_gate_validation() {
        let mut p = ask("m");
        let q = questions(&p).unwrap();
        assert_eq!(q[0]["allowFreeText"], true);
        assert_eq!(q[0]["prompt"], "Which version?");
        p["contextMd"] = json!("**Release**\n\n- Stable\r\n\t- Preview");
        assert_eq!(questions(&p).unwrap(), q);
        p["questions"] = q;
        let text = "Start with a pilot.\nReview tomorrow.";
        assert_eq!(
            answer_summary(&p, &json!([{"questionId":"q","text":text}])).unwrap(),
            format!("Which version? {text}")
        );
        for invalid in [
            "a\u{0001}b",
            "a\u{001b}[31mb",
            "a\u{0000}b",
            "Notes\nAuthorization: Bearer abcdefghijklmnopqrstuvwxyz",
        ] {
            let mut bad = p.clone();
            bad["contextMd"] = json!(invalid);
            assert!(questions(&bad).is_err());
            assert!(answer_summary(&p, &json!([{"questionId":"q","text":invalid}])).is_err());
        }
        for (path, v) in [
            ("/questions", json!([])),
            ("/questions", json!([p["questions"][0], p["questions"][0]])),
            ("/questions/0/questionId", json!("q\n1")),
            ("/questions/0/prompt", json!("Which\nversion?")),
            ("/questions/0/options/0/id", json!("a\n1")),
            ("/questions/0/options/0/label", json!("Stable\nrelease")),
            ("/questions/0/prompt", json!("界".repeat(141))),
            ("/questions/0/prompt", json!(" ")),
            ("/questions/0/options/1/id", json!("a")),
            ("/questions/0/options/1/label", json!(" stable ")),
            ("/questions/0/options/0/recommended", json!(false)),
            ("/contextMd", json!("x".repeat(4097))),
            (
                "/contextMd",
                json!("Authorization: Bearer abcdefghijklmnopqrstuvwxyz"),
            ),
        ] {
            let mut bad = p.clone();
            *bad.pointer_mut(path).unwrap() = v;
            assert!(questions(&bad).is_err(), "{path}");
        }
        for a in [
            json!([]),
            json!([{"questionId":"q","text":" "}]),
            json!([{"questionId":"q","optionId":"a","text":"x"}]),
            json!([{"questionId":"q","optionId":"missing"}]),
            json!([{"questionId":"q","text":"文".repeat(683)}]),
        ] {
            assert!(answer_summary(&p, &a).is_err());
        }
        p["questions"][0]["allowFreeText"] = false.into();
        assert!(answer_summary(&p, &json!([{"questionId":"q","text":"other"}])).is_err());
    }

    #[test]
    fn owner_withdrawal_closes_gate_without_recording_an_answer() {
        let (home, s, id) = fixture();
        let mut ask = ask(&id);
        ask["questions"][0]["prompt"] = "报告使用哪种语言？".into();
        ask["questions"][0]["options"][0]["label"] = "中文".into();
        ask["questions"][0]["options"][1]["label"] = "英文".into();
        let gate = s.owner_gate(ASK, &ask).unwrap()["gate"].clone();
        let k = peer_store::matter::v10::MatterKernelV10::open_live(home.path()).unwrap();
        let bot = crate::BotProfileStore::new(home.path())
            .read("ws")
            .unwrap()
            .registration_id
            .unwrap();
        let logical = k.logical_for_bot("ws", &bot).unwrap().unwrap();
        let input=serde_json::from_value(json!({"workspaceId":"ws","inputId":"i1","text":"撤销拍板","surface":"desktop","createdAt":"2099-01-01T00:00:00Z"})).unwrap();
        let reply = crate::vnext::context::OwnerReply::read(&k, "ws", &bot, &logical, &input, None)
            .unwrap();
        assert_eq!(reply.gates[0]["gateId"], gate["gateId"]);
        let mut p = answer(&id, &gate);
        p["answers"] = Value::Null;
        let result = s.cite_owner_gate(&p, &reply).unwrap();
        assert_eq!(result["gate"]["status"], "cancelled");
        assert!(result["gate"]["answers"].is_null());
        assert_eq!(s.cite_owner_gate(&p, &reply).unwrap()["replayed"], true);
        assert!(
            crate::vnext::context::OwnerReply::read(&k, "ws", &bot, &logical, &input, None)
                .is_none()
        );
    }
    #[test]
    fn cited_reply_uses_exact_gate_activity_and_replays_once() {
        let (home, s, id) = fixture();
        let mut ask = ask(&id);
        ask["questions"][0]["prompt"] = "报告使用哪种语言？".into();
        ask["questions"][0]["options"][0]["label"] = "中文".into();
        ask["questions"][0]["options"][1]["label"] = "英文".into();
        let gate = s.owner_gate(ASK, &ask).unwrap()["gate"].clone();
        let k = peer_store::matter::v10::MatterKernelV10::open_live(home.path()).unwrap();
        let bot = crate::BotProfileStore::new(home.path())
            .read("ws")
            .unwrap()
            .registration_id
            .unwrap();
        let logical = k.logical_for_bot("ws", &bot).unwrap().unwrap();
        let input=serde_json::from_value(json!({"workspaceId":"ws","inputId":"i1","text":"#1 选中文","surface":"desktop","createdAt":"2099-01-01T00:00:00Z"})).unwrap();
        let reply = crate::vnext::context::OwnerReply::read(&k, "ws", &bot, &logical, &input, None)
            .unwrap();
        assert_eq!(reply.gates[0]["gateId"], gate["gateId"]);
        let p = answer(&id, &gate);
        let result = s.cite_owner_gate(&p, &reply).unwrap();
        assert_eq!(result["replayed"], false);
        assert_eq!(s.cite_owner_gate(&p, &reply).unwrap()["replayed"], true);
        assert!(
            crate::vnext::context::OwnerReply::read(&k, "ws", &bot, &logical, &input, None)
                .is_none()
        );
        assert_eq!(
            s.store
                .require(
                    "ws",
                    peer_store::matter::MatterQuery::cited_gate_reply(
                        &id,
                        gate["gateId"].as_str().unwrap(),
                        result["activityId"].as_str().unwrap()
                    )
                )
                .unwrap()
                .as_deref(),
            Some("主人在对话中回复：#1 选中文")
        );
    }
    #[test]
    fn adr160_gate_atomic_answers_and_replay() {
        let (home, s, id) = fixture();
        let g = s.owner_gate(ASK, &ask(&id)).unwrap()["gate"].clone();
        assert_eq!(g["version"], 1);
        assert_eq!(g["expectedMatterVersion"], 2);
        let a = answer(&id, &g);
        assert_eq!(
            s.gate_command(ANSWER, &a, Some("lead")).unwrap_err()["code"],
            "PERMISSION_DENIED"
        );
        let barrier = std::sync::Barrier::new(3);
        let results = std::thread::scope(|scope| {
            let workers = (0..3)
                .map(|n| {
                    let svc = MatterService::new(home.path());
                    let mut req = a.clone();
                    req["operationId"] = json!(format!("window-{n}"));
                    if n == 2 {
                        req["answers"][0] = json!({"questionId":"q","text":"Later"})
                    }
                    let start = &barrier;
                    scope.spawn(move || {
                        start.wait();
                        (svc.owner_gate(ANSWER, &req), req)
                    })
                })
                .collect::<Vec<_>>();
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            results.iter().filter(|(r, _)| r.is_ok()).count(),
            1,
            "{results:?}"
        );
        for (r, mut req) in results {
            if let Err(err) = r {
                assert_eq!(err["details"]["status"], "answered");
                assert_eq!(err["code"], "VERSION_CONFLICT");
            } else {
                assert_eq!(s.owner_gate(ANSWER, &req).unwrap()["replayed"], true);
                req["answers"][0] = json!({"questionId":"q","text":"Changed"});
                assert_eq!(
                    s.owner_gate(ANSWER, &req).unwrap_err()["code"],
                    "IDEMPOTENCY_CONFLICT"
                );
            }
        }
        let kernel = peer_store::matter::v10::MatterKernelV10::open_live(home.path()).unwrap();
        let bot = crate::BotProfileStore::new(home.path())
            .read("ws")
            .unwrap()
            .registration_id
            .unwrap();
        let l = kernel.logical_for_bot("ws", &bot).unwrap().unwrap();
        let snapshot = kernel
            .read_bot_projection_snapshot("ws", &bot, &l, None, 32)
            .unwrap();
        assert_eq!(
            snapshot
                .timeline
                .iter()
                .filter(|t| t.entity_kind == "gate" && t.purpose.starts_with("answered/"))
                .count(),
            1
        );
        assert!(snapshot.mailbox.is_empty());
        assert!(snapshot.runs.is_empty());
        let detail = s.get("ws", &id, &DetailPage::default()).unwrap();
        assert_eq!(detail["matter"]["lastGate"]["status"], "answered");
        assert_eq!(
            detail["activities"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|a| a["kind"] == "decision_answered")
                .count(),
            1
        );
    }
    #[test]
    fn adr160_gate_revision_supersession_and_cancel() {
        let (_h, s, id) = fixture();
        let mut p = ask(&id);
        let g = s.owner_gate(ASK, &p).unwrap()["gate"].clone();
        assert_eq!(
            s.list("ws", &ListPage::default()).unwrap()["needsYou"][0]["openGate"],
            g
        );
        s.comment_user("ws", "comment", &id, "new context").unwrap();
        let err = s.owner_gate(ANSWER, &answer(&id, &g)).unwrap_err();
        assert_eq!(err["details"]["currentVersion"], 2);
        assert_eq!(err["details"]["currentMatterVersion"], 3);
        p["revision"] = 3.into();
        p["operationId"] = "replace".into();
        let next = s.owner_gate(ASK, &p).unwrap()["gate"].clone();
        assert_eq!(
            s.owner_gate(ANSWER, &answer(&id, &g)).unwrap_err()["details"]["status"],
            "superseded"
        );
        s.cancel(
            "ws",
            "cancel",
            &id,
            MatterVersions {
                revision: 4,
                brief_revision: None,
            },
            "cancel",
        )
        .unwrap();
        assert_eq!(
            s.owner_gate(ANSWER, &answer(&id, &next)).unwrap_err()["details"]["status"],
            "cancelled"
        );
        assert!(matches!(
            s.reopen(
                "ws",
                "open",
                &id,
                MatterVersions {
                    revision: 5,
                    brief_revision: None
                },
                "retry"
            ),
            Err(MatterError::Rejected("MATTER_NOT_DELIVERED"))
        ));
        assert!(s.get("ws", &id, &DetailPage::default()).unwrap()["matter"]["openGate"].is_null());
    }

    #[test]
    fn adr160_gate_watchdog_clock_restart_and_takeover() {
        use orphan::Inspection::*;
        let (home, s, id) = fixture();
        let supervisor = crate::SessionSupervisor::new(home.path(), None);
        let base = crate::parse_iso_ms(&now()).unwrap() + 1000;
        let check = |ms, lease| {
            MatterService::new(home.path())
                .inspect_orphan(
                    &supervisor,
                    "ws",
                    &id,
                    || base + ms,
                    45000,
                    || if lease { Some(true) } else { None },
                )
                .unwrap()
        };
        assert!(matches!(check(0, true), Dormant));
        change(&s, &id, json!({"status":"in_progress","needsYou":true}));
        assert!(matches!(check(0, true), Dormant));
        change(
            &s,
            &id,
            json!({"needsYou":false,"candidateReview":{"phase":"awaiting_confirmation"}}),
        );
        assert!(matches!(check(0, true), Dormant));
        change(
            &s,
            &id,
            json!({"candidateReview":null,"unknownOutcome":true}),
        );
        assert!(matches!(check(0, true), Dormant));
        change(&s, &id, json!({"unknownOutcome":false}));
        assert!(matches!(
            s.inspect_orphan(&supervisor, "ws", &id, || base, 45000, || Some(false))
                .unwrap(),
            Deferred
        ));
        assert_eq!(
            s.get("ws", &id, &DetailPage::default()).unwrap()["matter"]["attention"]["reason"],
            "paused"
        );
        assert!(matches!(check(0, true), Due(_)));
        assert!(matches!(check(44999, true), Due(_)));
        assert!(matches!(check(45000, false), Dormant));
        assert_eq!(orphan_notices(home.path(), "ws"), 0);
        assert!(matches!(check(45000, true), Fired(_)));
        change(&s, &id, json!({"note":"NO_REPLY"}));
        assert!(matches!(check(99000, true), Dormant));
        assert_eq!(orphan_notices(home.path(), "ws"), 1);
        assert_eq!(
            s.get("ws", &id, &DetailPage::default()).unwrap()["matter"]["attention"]["reason"],
            "orphan_unhandled"
        );
        change(&s, &id, json!({"status":"pending"}));
        change(&s, &id, json!({"status":"in_progress"}));
        assert!(matches!(check(100000, true), Due(_)));
        assert!(matches!(check(145000, true), Fired(_)));
        assert_eq!(orphan_notices(home.path(), "ws"), 2);
    }

    #[test]
    fn adr160_gate_card_keeps_only_scoped_reference() {
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(dir.path(), Some("Release")).unwrap();
        let scope = &entry.workspace_id;
        host.ensure_lease(scope).unwrap();
        let bot = profile.registration_id.as_deref().unwrap();
        let s = MatterService::new(home.path());
        let created = s
            .create_user(
                scope,
                "create",
                parse(json!({"title":"Release","goal":"Publish","doneMeans":"Tests pass"}))
                    .unwrap(),
            )
            .unwrap();
        let id = created.receipt["matterId"].as_str().unwrap();
        let mut p = ask(id);
        p["workspaceId"] = json!(scope);
        let g = s.gate_command(ASK, &p, Some("turn")).unwrap()["gate"].clone();
        assert!(g["createdByRunId"].is_null());
        use peer_store::matter::v10::{Fence, MatterKernelV10};
        let mut k = MatterKernelV10::open_live(home.path()).unwrap();
        let main = k.logical_for_bot(scope, bot).unwrap().unwrap();
        let writer = k.workspace_writer_state(scope).unwrap().unwrap();
        let f = Fence {
            workspace: scope,
            owner: host.host_id(),
            generation: writer.generation,
            now: crate::parse_iso_ms(&now()).unwrap(),
        };
        for _ in 0..2 {
            k.commit_next_timeline_item(f, &main).unwrap();
        }
        let page = crate::vnext::conversation::window(
            &k,
            crate::vnext::projection::Main {
                workspace: scope,
                bot,
                logical: &main,
            },
            &Default::default(),
            &mut Default::default(),
        );
        let rows = page["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["card"] == "decision_gate")
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0]["cards"][0]["actions"][0]["payload"],
            json!({"matterId":id,"workspaceId":scope,"gateId":g["gateId"]})
        );
        assert!(!rows[0].to_string().contains("Stable"));
    }

    #[test]
    fn adr160_gate_legacy_exclusion_close_and_reopen() {
        let (home, s, id) = fixture();
        let supervisor = crate::SessionSupervisor::new(home.path(), None);
        let version = |revision| MatterVersions {
            revision,
            brief_revision: Some(1),
        };
        let legacy = || {
            parse(json!({"decision":{"context":"Release","question":"Which build?",
            "options":(1..=5).map(|n|json!({"id":n.to_string(),"label":format!("Build {n}")})).collect::<Vec<_>>()}})).unwrap()
        };
        let g = s.owner_gate(ASK, &ask(&id)).unwrap()["gate"].clone();
        assert!(matches!(
            s.update_user(&supervisor, "ws", "old", &id, version(2), legacy()),
            Err(MatterError::Rejected("DECISION_PENDING"))
        ));
        let deliver = || {
            s.store.write("ws", |tx| {
                let mut doc = tx.get(&id)?;
                let v = current_versions(&doc);
                doc["status"] = "delivered".into();
                doc["delivery"] = json!({"summary":"Finished"});
                bump(&mut doc, true);
                tx.replace(&id, v, &doc)
            })
        };
        assert!(deliver().is_err());
        s.owner_gate(ANSWER, &answer(&id, &g)).unwrap();
        deliver().unwrap();
        s.reopen("ws", "reopen", &id, version(4), "retry").unwrap();
        assert!(s.get("ws", &id, &DetailPage::default()).unwrap()["matter"]["openGate"].is_null());
        s.update_user(&supervisor, "ws", "old", &id, version(5), legacy())
            .unwrap();
        let mut ask = ask(&id);
        ask["revision"] = 6.into();
        ask["operationId"] = "new".into();
        let err = s.owner_gate(ASK, &ask).unwrap_err();
        assert_eq!(err["code"], "VERSION_CONFLICT");
        assert!(err["details"]["requestId"].is_string());
    }

    #[test]
    fn adr160_gate_run_wait_gate_and_delivery_guards() {
        use orphan::Inspection::*;
        let (home, s, id) = fixture();
        let supervisor = crate::SessionSupervisor::new(home.path(), None);
        let base = crate::parse_iso_ms(&now()).unwrap() + 1000;
        let check = |ms| {
            s.inspect_orphan(&supervisor, "ws", &id, || base + ms, 45000, || Some(true))
                .unwrap()
        };
        change(&s, &id, json!({"status":"in_progress"}));
        let mut p = ask(&id);
        p["revision"] = 2.into();
        let g = s.owner_gate(ASK, &p).unwrap()["gate"].clone();
        assert!(matches!(check(0), Dormant));
        s.owner_gate(ANSWER, &answer(&id, &g)).unwrap();
        // An unbound answer only notifies L. No phantom orchestration owns the task.
        assert!(matches!(check(0), Due(_)));
        assert!(matches!(check(45000), Fired(_)));
        assert_eq!(orphan_notices(home.path(), "ws"), 1);
        assert!(matches!(check(200000), Dormant));
        for state in ["running", "waiting", "running", "unknown"] {
            s.store.write("ws",|tx|tx.link_run(&id,"s",0,&json!({
            "role":"worker","executionMode":"write","deliveryContract":"code_patch","isolation":"worktree","state":state,"sessionId":"s","followUpEpoch":0
          }))).unwrap();
            assert!(matches!(check(201000), Dormant));
        }
        assert_eq!(orphan_notices(home.path(), "ws"), 1);
        assert_eq!(
            s.get("ws", &id, &DetailPage::default()).unwrap()["matter"]["attention"]["reason"],
            "unknown_stop"
        );
    }

    #[test]
    fn adr160_gate_orphan_rechecks_real_wait_and_unreconciled_fence() {
        use crate::orchestration::services::event_waits::control;
        use orphan::Inspection::*;
        use peer_store::matter::worktree_fences::{Stop, WorkerKey};
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "gate-wait", Some(1)).unwrap();
        let ws = host
            .bind_workspace(repo.path(), Some("Gate wait"))
            .unwrap()
            .0
            .workspace_id;
        host.ensure_lease(&ws).unwrap();
        let s = MatterService::new(home.path());
        let created = s
            .create_user(
                &ws,
                "create",
                parse(json!({"title":"Release","goal":"Publish","doneMeans":"Tests pass"}))
                    .unwrap(),
            )
            .unwrap();
        let id = created.receipt["matterId"].as_str().unwrap().to_owned();
        let supervisor = host.supervisor();
        let base = crate::parse_iso_ms(&now()).unwrap() + 1000;
        let check = |ms| {
            s.inspect_orphan(supervisor, &ws, &id, || base + ms, 45_000, || Some(true))
                .unwrap()
        };
        change_in(&s, &ws, &id, json!({"status":"in_progress"}));
        assert!(matches!(check(0), Due(_)));
        let created = control(
            home.path(),
            &ws,
            "owner",
            "project.wait.create",
            &json!({
                "kind":"timer_once","deadlineAt":"2099-01-01T00:00:00Z","operationId":"arm",
                "matterId":id,"revision":2
            }),
        )
        .unwrap();
        assert_eq!(
            s.get(&ws, &id, &DetailPage::default()).unwrap()["matter"]["waitLinks"][0]["state"],
            "armed"
        );
        assert!(matches!(check(45_000), Dormant));
        control(
            home.path(),
            &ws,
            "owner",
            "project.wait.cancel",
            &json!({
                "waitId":created["wait"]["waitId"],"expectedVersion":1,"operationId":"withdraw"
            }),
        )
        .unwrap();
        let key = WorkerKey {
            session_id: "session".into(),
            follow_up_epoch: 0,
            attempt_id: "attempt".into(),
            run_id: id.clone(),
            generation: "g1".into(),
            worktree_id: None,
        };
        s.store
            .write(&ws, |tx| {
                tx.transition_worker(&key, 1, Stop::Abandon("unknown stop"))
            })
            .unwrap();
        assert!(matches!(check(90_000), Dormant));
        assert_eq!(
            s.get(&ws, &id, &DetailPage::default()).unwrap()["matter"]["attention"]["reason"],
            "worker_fenced"
        );
        assert_eq!(orphan_notices(home.path(), &ws), 0);
        s.store
            .write(&ws, |tx| {
                tx.transition_worker(&key, 2, Stop::Reconciled("host-proof"))
            })
            .unwrap();
        assert!(matches!(check(91_000), Due(_)));
        assert!(matches!(check(135_999), Due(_)));
        assert!(matches!(check(136_000), Fired(_)));
        assert_eq!(orphan_notices(home.path(), &ws), 1);
        host.close();
    }

    #[test]
    fn adr160_gate_rejections_do_not_consume_operation_ids() {
        let (home, s, id) = fixture();
        let mut p = ask(&id);
        let mut invalid = p.clone();
        invalid["questions"] = json!([]);
        assert_eq!(
            s.owner_gate(ASK, &invalid).unwrap_err()["code"],
            "INVALID_INPUT"
        );
        let gate = s.owner_gate(ASK, &p).unwrap()["gate"].clone();
        let mut a = answer(&id, &gate);
        assert_eq!(
            s.gate_command(ANSWER, &a, Some("attempt")).unwrap_err()["code"],
            "PERMISSION_DENIED"
        );
        s.cancel(
            "ws",
            "cancel",
            &id,
            MatterVersions {
                revision: 2,
                brief_revision: None,
            },
            "stop",
        )
        .unwrap();
        p["operationId"] = "stale".into();
        assert_eq!(
            s.owner_gate(ASK, &p).unwrap_err()["code"],
            "VERSION_CONFLICT"
        );
        assert_eq!(
            s.owner_gate(ANSWER, &a).unwrap_err()["code"],
            "VERSION_CONFLICT"
        );
        p["revision"] = 3.into();
        a["expectedMatterVersion"] = 3.into();
        a["expectedVersion"] = 2.into();
        assert_eq!(
            s.owner_gate(ASK, &p).unwrap_err()["code"],
            "ALREADY_TERMINAL"
        );
        assert_eq!(
            s.owner_gate(ANSWER, &a).unwrap_err()["code"],
            "ALREADY_TERMINAL"
        );
        let db = rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
            .unwrap();
        for table in ["control_operations", "matter_idempotency"] {
            let sql =
                format!("SELECT count(*) FROM {table} WHERE operation_id IN ('answer','stale')");
            assert_eq!(
                db.query_row(&sql, [], |r| r.get::<_, i64>(0)).unwrap(),
                0,
                "{table}"
            );
        }
    }
}
