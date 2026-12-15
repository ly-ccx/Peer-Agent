//! A terminal notification is independent of candidate acceptance. The wake
//! remains settled even if publishing its user-visible receipt fails.
use super::delivery_reply::{read_committed_message, visible_reply_content};
use super::*;
use crate::runtime_binding::{
    direct_conversation_owned, matter_conversation_owned, resolve_active_direct_conversation_id,
};

impl MatterService {
    pub(in crate::matter) fn verification_route(
        home: &Path,
        scope: &str,
        id: &str,
        source: &str,
    ) -> Result<Option<Vec<String>>> {
        let Some(profile) = crate::BotProfileStore::new(home)
            .read_strict(scope)
            .map_err(MatterError::RuntimeRejected)?
            .filter(crate::BotProfile::is_active)
        else {
            return Ok(None);
        };
        let store = ConversationStore::new(home);
        let read = |key: &str| {
            store
                .read_metadata(key)
                .map_err(|_| MatterStoreError::Unavailable)?
                .metadata
                .ok_or(MatterStoreError::Unavailable)
        };
        if !matter_conversation_owned(&profile, id, &read(id)?) {
            return Ok(None);
        }
        if let Some(active) = profile.active_conversation_id.as_deref()
            && !direct_conversation_owned(&profile, active, &read(active)?)
        {
            return Ok(None);
        }
        let target = resolve_active_direct_conversation_id(&profile, |key| read(key).ok())
            .ok_or(MatterStoreError::Unavailable)?;
        let mut current = source.to_owned();
        let mut path = Vec::new();
        loop {
            if !is_valid_workspace_id(&current) || path.contains(&current) {
                return Ok(None);
            }
            let meta = read(&current)?;
            if !direct_conversation_owned(&profile, &current, &meta) {
                return Ok(None);
            }
            path.push(current.clone());
            if current == target {
                if !meta["handoffDestinationId"].is_null() {
                    return Err(MatterStoreError::Unavailable.into());
                }
                return Ok(Some(path));
            }
            let Some(next) = meta["handoffDestinationId"].as_str() else {
                return Ok(None);
            };
            if path.len() > 32 {
                return Ok(None);
            }
            current = next.to_owned();
        }
    }

    pub(super) fn publish_verification_notices(
        &self,
        scope: &str,
        changes: &mut Vec<Value>,
    ) -> Result<()> {
        let now_ms = crate::parse_iso_ms(&now()).unwrap_or_default();
        let pending = self.read(scope, |r| {
            Ok(match r {
                Some(r) => r.verification_notifications(now_ms, 16)?,
                None => vec![],
            })
        })?;
        for intent in pending {
            let mut notice = intent.payload["verificationNotice"].clone();
            let result = self.publish_verification(scope, &intent, &mut notice);
            match result {
                Ok(Some(change)) => {
                    notice["state"] = json!("sent");
                    changes.push(change);
                }
                Ok(None) => notice = json!({"state":"superseded"}),
                Err(e) => {
                    let attempts = notice["attempts"].as_u64().unwrap_or_default() + 1;
                    notice["attempts"] = json!(attempts);
                    notice["lastError"] = json!(e.project_error().code);
                    notice["state"] = json!(if attempts >= 4 {
                        "exhausted"
                    } else {
                        "pending"
                    });
                    notice["nextMs"] =
                        json!(now_ms + [15000, 60000, 300000, 0][attempts.min(4) as usize - 1]);
                }
            }
            self.store
                .write(scope, |tx| tx.mark_verification_notice(&intent, &notice))?;
        }
        Ok(())
    }

    pub(super) fn publish_verification(
        &self,
        scope: &str,
        intent: &OutboxIntent,
        notice: &mut Value,
    ) -> Result<Option<Value>> {
        let id = &intent.matter_id;
        let p = &intent.payload;
        let Some((doc, run)) = self.read(scope, |read| {
            let Some(r) = read else { return Ok(None) };
            let doc = r.get(id)?;
            let Some(run) = r.runs(id, 0, 1, false)?.into_iter().next() else {
                return Ok(None);
            };
            let revision = p["resultRevision"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(invalid)?;
            if !activity::protected_history(&doc)
                || require_active(&doc).is_err()
                || doc["activeRunId"] != p["sessionId"]
                || run["sessionId"] != p["sessionId"]
                || run["followUpEpoch"] != p["followUpEpoch"]
                || run["resultRevision"] != revision
                || run["briefRevision"] != doc["briefRevision"]
                || (!p["briefRevision"].is_null() && p["briefRevision"] != run["briefRevision"])
                || run["state"] != "settled"
                || run["hostStatus"] != "verification_failed"
                || !run["acceptance"].is_null()
                || r.verification_gate_exists(id, &run)?
                || doc["reopenedAt"]
                    .as_str()
                    .is_some_and(|at| run["startedAt"].as_str().is_none_or(|s| s <= at))
            {
                return Ok(None);
            }
            Ok(Some((doc, run)))
        })?
        else {
            return Ok(None);
        };
        let plan;
        let source = if let Some(source) = p["originConversationId"].as_str() {
            source
        } else {
            plan = projection::run_plan_snapshot(&self.home, scope, &run)
                .ok_or(MatterStoreError::Unavailable)?;
            let origin = &plan["delegationOrigin"];
            if origin["workspaceId"] != scope
                || origin["matterId"] != *id
                || origin["sessionId"] != run["sessionId"]
                || origin["followUpEpoch"].as_u64().unwrap_or_default() != run["followUpEpoch"]
                || origin["matterBriefRevision"] != run["briefRevision"]
            {
                return Ok(None);
            }
            origin["parentConversationId"]
                .as_str()
                .ok_or_else(invalid)?
        };
        let Some(route) = Self::verification_route(&self.home, scope, id, source)? else {
            return Ok(None);
        };
        let target = route.last().ok_or_else(invalid)?;
        let store = ConversationStore::new(&self.home);
        let key = crate::sha256_json(&json!([
            scope,
            id,
            run["sessionId"],
            run["followUpEpoch"],
            run["resultRevision"],
            run["briefRevision"],
            source
        ]));
        let card_id = format!("matter-verification-{key}");
        if notice["cardId"].is_string() && notice["cardId"] != card_id {
            return Ok(None);
        }
        *notice = json!({"cardId":card_id,"targetConversationId":target,"originConversationId":source,"attempts":notice["attempts"]});
        // The append may have committed just before a crash and a handoff.
        // Check the whole authorized path, not just today's tail.
        for conversation in &route {
            if let Some(existing) = read_committed_message(&store, conversation, &card_id)? {
                notice["targetConversationId"] = json!(conversation);
                notice["replyMessageId"] = existing["cards"][0]["replyMessageId"].clone();
                return Ok(Some(json!({"matterId":id,"revision":doc["revision"]})));
            }
        }
        let wake = format!("matter-wake-{}", intent.activity_id);
        let (reply, _) = finalization::receipt(&self.home, id, &wake, &run)?;
        let mut receipt = peer_protocol::project_matter::MatterVerificationReceipt {
            matter_id: id.clone(),
            number: doc["number"].as_u64().ok_or_else(invalid)?,
            title: candidate_review::safe_excerpt(doc["title"].as_str().unwrap_or_default()),
            result: peer_protocol::project_matter::MatterResultVersion {
                session_id: run["sessionId"].as_str().ok_or_else(invalid)?.to_owned(),
                follow_up_epoch: run["followUpEpoch"].as_u64().ok_or_else(invalid)?,
                result_revision: run["resultRevision"]
                    .as_str()
                    .ok_or_else(invalid)?
                    .to_owned(),
            },
            brief_revision: run["briefRevision"].as_u64().ok_or_else(invalid)?,
            no_code_changes: run["verificationV2"]["deterministic_gate"]["codes"]
                .as_array()
                .is_some_and(|c| c.iter().any(|v| v == "no_code_changes")),
            reply_message_id: None,
            summary: None,
        };
        if let Some(row) = reply
            && let Some(text) = row["content"].as_str().and_then(visible_reply_content)
            && let Some(reply_id) = row["id"].as_str()
        {
            receipt.reply_message_id = Some(reply_id.to_owned());
            receipt.summary = Some(finalization::conclusion(&text));
            notice["replyMessageId"] = json!(reply_id);
        }
        let mut card = json!(receipt);
        card["kind"] = json!("matter_verification");
        card["cardId"] = json!(card_id);
        let at = now();
        {
            let message = json!({
                "id": card_id, "role": "assistant", "kind": "system_card",
                "card": "matter_verification", "createdAt": at, "content": "", "cards": [card]
            });
            store
                .append_message_idempotent(target, &message, &at, None)
                .map_err(|_| MatterStoreError::Unavailable)?;
        }
        Ok(Some(json!({"matterId":id,"revision":doc["revision"]})))
    }
}
