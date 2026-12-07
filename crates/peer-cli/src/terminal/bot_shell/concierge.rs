//! Terminal presentation of the concierge's settled Core turn records.
use peer_project_agent::{NativeProjectHost, is_uuid_v4, runner::hydrate_agent_turn_record};
use peer_protocol::{BotDirectAction, BotDirectStatus, BotDirectStep};
use peer_tui::BotMessageView;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct ConciergeHistory {
    source: String,
    turns: HashMap<String, Vec<Receipt>>,
    recent_targets: Vec<String>,
}

struct Receipt {
    step: BotDirectStep,
    open_target: Option<String>,
    evidence: Option<String>,
}

fn receipt(record: &Value, decisions: &HashMap<String, String>) -> Option<Receipt> {
    let tool = record["name"].as_str()?;
    let capability = match tool {
        "list_project_bots" => "local.project.concierge.list",
        "inspect_project_bot" => "local.project.concierge.inspect",
        "create_project_bot" => "local.project.concierge.create",
        _ => return None,
    };
    if record["capabilityId"] != capability {
        return None;
    }
    let call_id = record["toolCallId"].as_str()?.to_owned();
    let result = record.get("result").filter(|result| result.is_object())?;
    let evidence = record["evidenceRef"]
        .as_str()
        .filter(|evidence| !evidence.is_empty());
    let already_bound = result["code"] == "ALREADY_BOUND";
    let status = match record["effectStatus"].as_str()? {
        "success" if result["ok"] == true || already_bound => BotDirectStatus::Succeeded,
        "denied" | "cancelled" => BotDirectStatus::Skipped,
        _ => BotDirectStatus::Failed,
    };
    let open_target = (tool == "create_project_bot"
        && (already_bound || status == BotDirectStatus::Succeeded && evidence.is_some()))
    .then(|| {
        result["workspaceId"]
            .as_str()
            .filter(|id| is_uuid_v4(id))
            .map(str::to_owned)
    })
    .flatten();
    let summary = if already_bound {
        "ALREADY_BOUND"
    } else if status == BotDirectStatus::Succeeded {
        "ok"
    } else if let Some(decision) = decisions.get(&call_id) {
        decision
    } else {
        result["code"]
            .as_str()
            .or_else(|| result["error"].as_str())
            .or_else(|| record["effectStatus"].as_str())
            .unwrap_or("failed")
    };
    Some(Receipt {
        step: BotDirectStep {
            tool_call_id: call_id,
            tool: tool.to_owned(),
            action: BotDirectAction::RunTool,
            status,
            target: result["displayName"].as_str().map(str::to_owned),
            duration_ms: record["endedAtMs"]
                .as_u64()
                .zip(record["startedAtMs"].as_u64())
                .and_then(|(end, start)| end.checked_sub(start)),
            result_summary: Some(summary.to_owned()),
            blocked_by_legacy_claim: None,
        },
        open_target,
        evidence: evidence.map(str::to_owned),
    })
}

impl ConciergeHistory {
    pub(super) fn refresh(&mut self, host: &NativeProjectHost, workspace: &str, source: &str) {
        if self.source == source {
            return;
        }
        let Some(conversation) = host
            .profiles()
            .read(workspace)
            .and_then(|p| p.agent_conversation_id)
        else {
            return;
        };
        let store = peer_store::ConversationStore::new(host.data_home());
        let Ok(turns) =
            store.read_recent_committed_by_kind(&conversation, "agent_turn", 200, 2 * 1024 * 1024)
        else {
            return;
        };
        let decisions: HashMap<_, _> = peer_store::ApprovalStore::new(host.data_home())
            .list(Some(workspace), None)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|row| {
                if row["conversationId"] != conversation
                    || row["capabilityId"] != "local.project.concierge.create"
                {
                    return None;
                }
                Some((
                    row["toolCallId"].as_str()?.to_owned(),
                    row["decisionReason"].as_str()?.to_owned(),
                ))
            })
            .collect();
        self.turns.clear();
        self.recent_targets.clear();
        let mut seen = HashSet::new();
        for mut turn in turns.into_iter().rev() {
            hydrate_agent_turn_record(host.data_home(), workspace, &mut turn);
            let Some(turn_id) = turn["id"].as_str() else {
                continue;
            };
            let receipts: Vec<_> = turn["rounds"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|round| round["toolCalls"].as_array().into_iter().flatten())
                .filter_map(|record| receipt(record, &decisions))
                .collect();
            for id in receipts
                .iter()
                .rev()
                .filter_map(|receipt| receipt.open_target.as_ref())
            {
                if seen.insert(id.clone()) {
                    self.recent_targets.push(id.clone());
                }
            }
            if !receipts.is_empty() {
                self.turns.insert(turn_id.to_owned(), receipts);
            }
        }
        self.source = source.to_owned();
    }

    pub(super) fn decorate_reply(
        &self,
        source: &Value,
        reply: &mut BotMessageView,
        actions: &[(String, String)],
    ) {
        if reply.kind == "agent_reply"
            && let Some(receipts) = source["turnId"].as_str().and_then(|id| self.turns.get(id))
        {
            reply
                .direct_steps
                .extend(receipts.iter().map(|receipt| receipt.step.clone()));
            reply
                .direct_evidence
                .extend(receipts.iter().filter_map(|receipt| {
                    Some((
                        receipt.step.tool_call_id.clone(),
                        receipt.evidence.as_ref()?.clone(),
                    ))
                }));

            for id in receipts
                .iter()
                .filter_map(|receipt| receipt.open_target.as_ref())
            {
                if let Some(action) = actions.iter().find(|(uuid, _)| uuid == id)
                    && !reply.open_projects.contains(action)
                {
                    reply.open_projects.push(action.clone());
                }
            }
        }
    }

    pub(super) fn actions(&self, host: &NativeProjectHost) -> Vec<(String, String)> {
        self.recent_targets
            .iter()
            .filter_map(|id| {
                let profile = host
                    .profiles()
                    .read(id)
                    .filter(|p| p.is_active() && !p.is_global())?;
                let entry = host.registry().get(id).ok().flatten()?;
                std::path::Path::new(&entry.path)
                    .is_dir()
                    .then(|| (id.clone(), profile.display_name))
            })
            .take(8)
            .collect()
    }
}
