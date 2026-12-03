//! The facts passed from a Project Bot's direct turn to a delegated Worker.
//! The rc.50 writer appended them to otherwise visible task inputs.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

const HEADER: &str = "Host handoff facts from the direct turn. ";
const LEGACY_NOTICE: &str =
    "Uncommitted changes in the direct checkout are absent from an isolated checkout. ";
const INSTRUCTION: &str = "Reference these settled effects and execute only the remaining work. ";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct DelegationHandoff {
    pub git: Value,
    pub settled: Vec<Value>,
}

/// Match the complete legacy suffix, including the host's JSON shape. Its
/// callers must first establish that the text is a host-authored task input.
pub fn split_legacy_handoff(text: &str) -> Option<(&str, DelegationHandoff)> {
    let (task, suffix) = text.rsplit_once(&format!("\n\n{HEADER}"))?;
    let json = suffix
        .strip_prefix(LEGACY_NOTICE)
        .unwrap_or(suffix)
        .strip_prefix(INSTRUCTION)?;
    if task.trim().is_empty() || !json.starts_with("{\"git\":") {
        return None;
    }
    let envelope: Value = serde_json::from_str(json).ok()?;
    if envelope.as_object()?.len() != 2 {
        return None;
    }
    let facts: DelegationHandoff = serde_json::from_value(envelope).ok()?;
    let git = &facts.git;
    if git != &json!({"repository": false})
        && !(git["consistent"] == true
            && git.get("head").is_some()
            && git.get("branch").is_some()
            && git["paths"].is_array())
    {
        return None;
    }
    if facts.settled.is_empty()
        || !facts.settled.iter().all(|row| {
            row.as_object().is_some_and(|fields| fields.len() == 4)
                && row["tool"].is_string()
                && row["status"].is_string()
                && row
                    .get("path")
                    .is_some_and(|path| path.is_null() || path.is_string())
                && row["evidenceRef"].as_str().is_some_and(|reference| {
                    reference
                        .strip_prefix("tool-result://")
                        .is_some_and(|id| !id.is_empty())
                })
        })
    {
        return None;
    }
    Some((task, facts))
}

pub(crate) fn legacy_preview_id<'a>(conversation: &str, preview: &'a Value) -> Option<&'a str> {
    let id = preview["messageId"].as_str()?;
    let excerpt = preview["excerpt"].as_str()?;
    (excerpt.contains("Host handoff")
        && (id.strip_prefix("brief-") == Some(conversation)
            || (id.starts_with("message-") && excerpt.starts_with("Delegated Task: "))))
    .then_some(id)
}

/// Preserve row identity, position and attachments. Legacy envelopes always
/// followed a nonempty brief or follow-up, so no public row needs to disappear.
fn project_mailbox_message(conversation: &str, row: &mut Value) -> bool {
    // The parent's audit receipt has its own structured kind. Its payload
    // belongs to execution records, outside the public conversation window.
    if row["kind"] == "direct_tool_step" && row["role"] == "assistant" {
        return row
            .as_object_mut()
            .and_then(|fields| fields.remove("directHandoff"))
            .is_some();
    }
    if row["role"] != "user" {
        return false;
    }
    let id = row["id"].as_str().unwrap_or_default();
    let kind = &row["kind"];
    let brief = kind.is_null() && id.strip_prefix("brief-") == Some(conversation);
    let follow_up = kind == "user_followup"
        && row["followUpEpoch"]
            .as_u64()
            .is_some_and(|epoch| id == format!("worker-followup-{conversation}-{epoch}"));
    let steer = kind == "user_correction"
        && row["steerSeq"]
            .as_u64()
            .is_some_and(|seq| id == format!("worker-input-{conversation}-{seq}"));
    let mut changed = false;
    if steer && let Some(fields) = row.as_object_mut() {
        changed = fields.remove("directHandoff").is_some();
    }
    if (brief || follow_up || steer)
        && let Some((task, _)) = row["content"].as_str().and_then(split_legacy_handoff)
    {
        row["content"] = json!(task);
        return true;
    }
    changed
}

/// Tasks switch from the mailbox to a separate chat transcript once a Worker
/// starts. Older Workers persisted a copy of the augmented brief there too.
pub(crate) struct PublicHandoffProjection<'a> {
    conversation: &'a str,
    data_home: &'a Path,
    worker_plan: Option<Option<Value>>,
}

impl<'a> PublicHandoffProjection<'a> {
    pub(crate) fn new(conversation: &'a str, data_home: &'a Path) -> Self {
        Self {
            conversation,
            data_home,
            worker_plan: None,
        }
    }

    pub(crate) fn project(&mut self, row: &mut Value) -> bool {
        if project_mailbox_message(self.conversation, row) {
            return true;
        }
        let Some(text) = row["content"]
            .as_str()
            .filter(|text| row["role"] == "user" && text.contains(HEADER))
        else {
            return false;
        };
        let opening = row["kind"].is_null()
            && row["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("message-"))
            && text.starts_with("Delegated Task: ");
        let steer = row["kind"] == "user_correction" && row["steerSeq"].is_u64();
        if !opening && !steer {
            return false;
        }
        let plan = self.worker_plan.get_or_insert_with(|| {
            let goals = crate::GoalStore::new(self.data_home);
            // Only a legacy-shaped row needs the persisted Worker identity.
            // A normal chat can contain the same quotation without this link.
            std::fs::read_dir(self.data_home.join("goal-plans"))
                .ok()?
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name();
                    let id = name.to_str()?.strip_suffix(".json")?;
                    if !id.starts_with("plan-") {
                        return None;
                    }
                    goals.read_plan_snapshot(id).ok().flatten()
                })
                .find(|plan| plan["delegationOrigin"]["workerConversationId"] == self.conversation)
        });
        let Some(plan) = plan.as_ref() else {
            return false;
        };
        if opening
            && let (Some(title), Some(goal)) = (plan["title"].as_str(), plan["goal"].as_str())
            && let Some((brief, _)) = split_legacy_handoff(goal)
            && let Some(rest) =
                text.strip_prefix(&format!("Delegated Task: {title}\n\nObjective:\n{goal}\n"))
            && rest.starts_with("\nSuccess Criteria:\n")
        {
            row["content"] = json!(format!(
                "Delegated Task: {title}\n\nObjective:\n{brief}\n{rest}"
            ));
            return true;
        }
        steer
            && plan["conversationId"]
                .as_str()
                .is_some_and(|mailbox| project_mailbox_message(mailbox, row))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ConversationStore, NewConversation, NewProjectConversation, TranscriptLimits,
        TranscriptReader,
    };
    use peer_protocol::TranscriptRow;

    const AT: &str = "2026-12-01T00:00:00Z";
    const FACTS: &str = r#"{"git":{"repository":false},"settled":[{"tool":"list_files","status":"success","path":".","evidenceRef":"tool-result://tc-123"}]}"#;

    #[test]
    fn old_disk_rows_keep_task_prose_ids_and_count_across_public_readers() {
        let home = tempfile::tempdir().unwrap();
        let store = ConversationStore::new(home.path());
        let conversation = store
            .create_project_conversation(
                &NewProjectConversation {
                    id: None,
                    title: "Task",
                    workspace_id: "workspace-test",
                    workspace_path: None,
                    role: "work_session",
                    parent_conversation_id: None,
                    mode: "goal",
                    created_at: AT,
                },
                None,
                None,
            )
            .unwrap();
        let id = conversation["id"].as_str().unwrap();
        let legacy = format!("Check files.\n\n{HEADER}{LEGACY_NOTICE}{INSTRUCTION}{FACTS}");
        let brief =
            json!({"id": format!("brief-{id}"), "role":"user", "content":legacy,"createdAt":AT});
        store
            .append_message_idempotent(id, &brief, AT, None)
            .unwrap();
        let first = store
            .read_public_conversation_window(id, Some(1), None, false)
            .unwrap()
            .unwrap();
        assert_eq!(first["meta"]["preview"]["excerpt"], "Check files.");
        let ordinary = json!({"id":"user-1","role":"user","content":legacy,"createdAt":AT});
        let reply = json!({"id":"assistant-1","role":"assistant","content":legacy,"createdAt":AT});
        let followup = json!({"id":format!("worker-followup-{id}-1"),"role":"user",
            "kind":"user_followup","followUpEpoch":1,"content":legacy,"createdAt":AT});
        let steer = json!({"id":format!("worker-input-{id}-1"),"role":"user",
            "kind":"user_correction","steerSeq":1,"content":"Keep working.",
            "directHandoff":serde_json::from_str::<Value>(FACTS).unwrap(),"createdAt":AT});
        for row in [&ordinary, &reply, &followup, &steer] {
            store.append_message_idempotent(id, row, AT, None).unwrap();
        }
        let full = store
            .read_public_conversation_window(id, None, None, true)
            .unwrap()
            .unwrap();
        assert_eq!(full["meta"]["messageCount"], 5);
        let rows = full["window"].as_array().unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0]["content"], "Check files.");
        assert_eq!(rows[0]["id"], brief["id"]);
        assert_eq!(rows[1], ordinary);
        assert_eq!(rows[2], reply);
        assert_eq!(rows[3]["content"], "Check files.");
        assert_eq!(rows[4]["content"], "Keep working.");
        assert!(rows[4].get("directHandoff").is_none());

        let tail = store
            .read_public_conversation_window(id, Some(2), None, false)
            .unwrap()
            .unwrap();
        assert_eq!(tail["window"], json!(rows[3..]));
        let earlier = store
            .read_public_conversation_window(id, Some(3), tail["cursor"].as_str(), false)
            .unwrap()
            .unwrap();
        assert_eq!(earlier["window"], json!(rows[..3]));
        let native = TranscriptReader::new(home.path())
            .read_page(id, None, TranscriptLimits::default(), None)
            .unwrap();
        let native_rows: Vec<_> = native
            .rows
            .iter()
            .filter_map(|row| match row {
                TranscriptRow::Message { raw, .. } => Some(raw.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(&native_rows, rows);
        let raw = store
            .read_conversation_window(id, None, None, true)
            .unwrap()
            .unwrap();
        assert_eq!(raw["window"][0], brief);
        assert_eq!(raw["window"][4], steer);
    }

    #[test]
    fn matching_requires_the_full_legacy_template_and_settled_evidence_shape() {
        let exact = format!("Work\n\n{HEADER}{INSTRUCTION}{FACTS}");
        assert_eq!(split_legacy_handoff(&exact).unwrap().0, "Work");
        for text in [
            format!("{exact}\nAnother paragraph"),
            format!(
                "Work\n\n{HEADER}{INSTRUCTION}{{\"git\":{{\"repository\":false}},\"settled\":[]}}"
            ),
            exact.replace("tool-result://", "quoted-example://"),
            exact.replace(HEADER, "I pasted host handoff facts from the direct turn. "),
            exact.replace("Work\n\n", ""),
        ] {
            assert!(split_legacy_handoff(&text).is_none(), "{text}");
        }
    }

    #[test]
    fn started_legacy_worker_uses_its_plan_as_provenance_for_the_opening_copy() {
        let home = tempfile::tempdir().unwrap();
        let store = ConversationStore::new(home.path());
        let new_chat = || {
            store
                .create_with_model(
                    &NewConversation {
                        title: "Task",
                        workspace_path: None,
                        mode: "chat",
                        created_at: AT,
                    },
                    None,
                    None,
                )
                .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let worker = new_chat();
        let regular_chat = new_chat();
        let brief = format!("Check files.\n\n{HEADER}{LEGACY_NOTICE}{INSTRUCTION}{FACTS}");
        let wrap = |goal: &str| {
            format!(
                "Delegated Task: Task\n\nObjective:\n{goal}\n\nSuccess Criteria:\n- [file-exists] File exists\n\nTurn budget: 5 turns.\n"
            )
        };
        let opening =
            json!({"id":"message-opening","role":"user","content":wrap(&brief),"createdAt":AT});
        let plan = json!({"planId":"plan-task","conversationId":"mailbox","title":"Task",
            "goal":brief,"delegationOrigin":{"workerConversationId":worker}});
        let plans = home.path().join("goal-plans");
        std::fs::create_dir(&plans).unwrap();
        std::fs::write(plans.join("plan-task.json"), plan.to_string()).unwrap();
        for id in [&worker, &regular_chat] {
            store
                .append_message_idempotent(id, &opening, AT, None)
                .unwrap();
        }

        let public = store
            .read_public_conversation_window(&worker, Some(1), None, false)
            .unwrap()
            .unwrap();
        assert_eq!(public["window"][0]["content"], wrap("Check files."));
        assert_eq!(public["meta"]["messageCount"], 1);
        let native = TranscriptReader::new(home.path())
            .read_page(&worker, None, TranscriptLimits::default(), None)
            .unwrap();
        assert!(
            matches!(&native.rows[0], TranscriptRow::Message { raw, .. } if *raw == public["window"][0])
        );
        let ordinary = store
            .read_public_conversation_window(&regular_chat, None, None, true)
            .unwrap()
            .unwrap();
        assert_eq!(ordinary["window"][0], opening);
    }
}
