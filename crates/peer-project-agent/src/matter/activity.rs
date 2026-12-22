//! Admission of source records into the Matter's transactional activity sequence.
use super::*;
use peer_protocol::{CoordinationExchangeItem, CoordinationLogQuery};

impl MatterService {
    fn coordination_activity(
        &self,
        scope: &str,
        id: &str,
    ) -> Result<Vec<CoordinationExchangeItem>> {
        let mut query = CoordinationLogQuery {
            workspace_id: scope.to_owned(),
            session_id: None,
            follow_up_epoch: None,
            matter_id: Some(id.to_owned()),
            before_cursor: None,
            limit: Some(50),
        };
        let mut pages = Vec::new();
        loop {
            let page = match crate::coordination_log::coordination_log(&self.home, &query) {
                Ok(page) => page,
                // A missing, revoked or replaced source cannot supply further admission.
                Err(_) => return Ok(Vec::new()),
            };
            pages.push(page.items);
            if page.next_cursor.is_none() {
                break;
            }
            query.before_cursor = page.next_cursor;
        }
        Ok(pages.into_iter().rev().flatten().collect())
    }

    pub(super) fn project_activity(
        &self,
        doc: &Value,
        activities: Vec<Activity>,
        read: &MatterRead<'_>,
    ) -> Result<Vec<Value>> {
        let id = matter_id(doc)?;
        let scope = doc["workspaceId"].as_str().ok_or_else(invalid)?;
        let permitted = protected_history(doc);
        let needs_coordination = activities.iter().any(|row| {
            row.kind == "worker_coordination"
                || row.kind == "decision_answered"
                    && (row.payload["linkedCoordinationRequestId"].is_string()
                        || row.payload["receiptId"].is_string())
        });
        let coordination = if permitted && needs_coordination {
            self.coordination_activity(scope, id)?
        } else {
            Vec::new()
        };
        let mut rows = Vec::with_capacity(activities.len());
        for mut activity in activities {
            let message = activity.payload["messageId"].as_str();
            if activity.kind == "matter_thread_message" {
                let source = if permitted {
                    message.and_then(|message| self.archived_message(scope, id, message))
                } else {
                    None
                };
                source_summary(&mut activity, source.as_ref(), "content");
            } else if activity.kind == "worker_coordination" {
                let item = coordination.iter().find(|item| {
                    activity.payload["itemId"] == item.item_id
                        && activity.payload["sourceSeq"] == item.seq
                        && item.erased != Some(true)
                });
                let item = item.map(|item| json!(item));
                source_summary(&mut activity, item.as_ref(), "summary");
                if let Some(item) = item {
                    activity.payload["coordination"] = item;
                }
            } else if matches!(
                activity.kind.as_str(),
                "decision_asked" | "decision_answered"
            ) {
                if !permitted {
                    activity.body.clear();
                    activity.payload = json!({"sourceUnavailable":true});
                } else if let Some(request) =
                    activity.payload["requestId"].as_str().map(str::to_owned)
                {
                    if activity.kind == "decision_answered"
                        && activity.payload["receiptId"].is_string()
                        && activity.payload["question"].is_null()
                    {
                        let receipt = activity.payload.clone();
                        let mut payload = read
                            .decision_question(id, &request)?
                            .unwrap_or_else(|| json!({"requestId":request}));
                        payload["userDecisionReceipt"] = receipt.clone();
                        payload["answerReceiptId"] = receipt["receiptId"].clone();
                        payload["answerText"] = receipt["freeText"].clone();
                        payload["answerOptionId"] = receipt["chosenOption"]["id"].clone();
                        activity.body = receipt["freeText"]
                            .as_str()
                            .or_else(|| receipt["chosenOption"]["label"].as_str())
                            .unwrap_or_default()
                            .to_owned();
                        activity.payload = payload;
                    }
                    let latest = coordination.iter().rev().find(|item| {
                        item.request_id.as_deref() == Some(request.as_str())
                            && matches!(
                                item.kind,
                                peer_protocol::CoordinationExchangeKind::Delivery
                                    | peer_protocol::CoordinationExchangeKind::ParentAnswer
                            )
                    });
                    if let Some(latest) = latest {
                        activity.payload["backfeedState"] =
                            json!(match latest.disposition.as_deref() {
                                Some("acked") => "delivered",
                                Some("pending") => "queued",
                                _ => "recorded",
                            });
                    }
                }
            }
            if !permitted
                && matches!(
                    activity.kind.as_str(),
                    "matter_reviewed" | "deliverable_linked"
                )
            {
                activity.body.clear();
                activity.payload = json!({"sourceUnavailable":true});
            }
            let projected_kind = match activity.kind.as_str() {
                "settle" | "settle_without_report" => "run_settled",
                "created" => "matter_created",
                "delivered" => "matter_delivered",
                "reopened" => "matter_reopened",
                "cancelled" => "matter_cancelled",
                "comment" => "matter_comment",
                other => other,
            };
            let mut value = json!(activity);
            value["kind"] = json!(projected_kind);
            rows.push(value);
        }
        Ok(rows)
    }
}

pub(super) fn protected_history(doc: &Value) -> bool {
    doc["historyWithheld"] != true && doc["status"] != "cancelled" && doc["cancelSettling"] != true
}

fn source_summary(activity: &mut Activity, source: Option<&Value>, key: &str) {
    if let Some(source) = source {
        let body = crate::redact_shell_output(source[key].as_str().unwrap_or_default());
        if crate::memory_secret_reason(&body).is_none() {
            // This is the authorized detail page, not the compact list preview.
            // Keep the admitted Markdown intact (including closing fences).
            activity.body = body;
            return;
        }
    }
    activity.payload["sourceUnavailable"] = true.into();
}

#[test]
fn detail_activity_retains_admitted_markdown_past_preview_limit() {
    let text = format!("### 检查\n{}\n**核对完成**", "项目说明。".repeat(120));
    let mut row = Activity {
        activity_id: "a".into(),
        seq: 1,
        kind: "matter_thread_message".into(),
        actor_kind: "assistant".into(),
        body: String::new(),
        payload: json!({}),
        operation_id: "o".into(),
        created_at: String::new(),
    };
    source_summary(&mut row, Some(&json!({"content":text})), "content");
    assert_eq!(row.body, text);
}
