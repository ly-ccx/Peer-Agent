use super::*;
use peer_store::matter::MatterGroup::{Active, Cancelled, Delivered, NeedsYou};

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListPage {
    pub limit: Option<u32>,
    pub delivered_limit: Option<u32>,
    pub needs_you_cursor: Option<String>,
    pub active_cursor: Option<String>,
    pub delivered_cursor: Option<String>,
    pub cancelled_cursor: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DetailPage {
    pub after_seq: Option<u64>,
    pub activity_limit: Option<u32>,
    pub run_offset: Option<u32>,
    pub run_limit: Option<u32>,
}

#[derive(Deserialize, Serialize)]
struct Cursor {
    scope: String,
    group: String,
    at: String,
    number: u64,
}

impl Cursor {
    fn decode(raw: Option<&str>, scope: &str, group: &str) -> Result<Option<Self>> {
        raw.map(|raw| {
            if raw.len() > 512 {
                return Err(invalid());
            }
            let cursor: Cursor = serde_json::from_str(raw).map_err(|_| invalid())?;
            if cursor.scope != scope
                || cursor.group != group
                || cursor.number == 0
                || crate::parse_iso_ms(&cursor.at).is_none()
            {
                return Err(MatterError::Rejected("INVALID_CURSOR"));
            }
            Ok(cursor)
        })
        .transpose()
    }

    fn from_row(scope: &str, group: &str, row: &Value) -> Option<String> {
        let at = if group == "delivered" {
            &row["delivery"]["deliveredAt"]
        } else {
            &row["lastEffectiveChangeAt"]
        };
        serde_json::to_string(&Self {
            scope: scope.to_owned(),
            group: group.to_owned(),
            at: at.as_str()?.to_owned(),
            number: row["number"].as_u64()?,
        })
        .ok()
    }
}

fn slice(
    read: Option<&MatterRead<'_>>,
    scope: &str,
    group: MatterGroup,
    key: &str,
    cursor: Option<&str>,
    limit: u32,
) -> Result<(Vec<Value>, Option<String>)> {
    let cursor = Cursor::decode(cursor, scope, key)?;
    let mut rows = match read {
        Some(read) => read.list(
            group,
            cursor.as_ref().map(|c| (c.at.as_str(), c.number)),
            limit + 1,
        )?,
        None => Vec::new(),
    };
    let has_next = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let next = has_next
        .then(|| Cursor::from_row(scope, key, rows.last()?))
        .flatten();
    Ok((rows.iter().map(row_summary).collect(), next))
}

fn row_summary(doc: &Value) -> Value {
    json!({
        "matterId": doc["matterId"], "number":doc["number"], "title":doc["title"],
        "revision":doc["revision"], "briefRevision":doc["briefRevision"],
        "status":doc["status"], "needsYou":doc["needsYou"],
        "waitReason":doc["waiting"]["reason"], "cancelReason":doc["cancelReason"],
        "cancelSettling":doc["cancelSettling"], "lastEffectiveChangeAt":doc["lastEffectiveChangeAt"],
        "deliveredAt":doc["delivery"]["deliveredAt"],
    })
}

impl MatterService {
    pub fn list(&self, scope: &str, page: &ListPage) -> Result<Value> {
        if !is_valid_workspace_id(scope) {
            return Err(invalid());
        }
        let limit = page.limit.unwrap_or(25).clamp(1, 100);
        let delivered_limit = page.delivered_limit.unwrap_or(5).clamp(1, 100);
        self.read(scope, |read| {
            let groups = [
                (
                    NeedsYou,
                    "needsYou",
                    "needsYouCursor",
                    &page.needs_you_cursor,
                    limit,
                ),
                (Active, "active", "activeCursor", &page.active_cursor, limit),
                (
                    Delivered,
                    "delivered",
                    "deliveredCursor",
                    &page.delivered_cursor,
                    delivered_limit,
                ),
                (
                    Cancelled,
                    "cancelled",
                    "cancelledCursor",
                    &page.cancelled_cursor,
                    limit,
                ),
            ];
            let (active, cancelled) = read
                .map(MatterRead::counts)
                .transpose()?
                .unwrap_or_default();
            let mut result = json!({
                "ok":true, "version": VERSION, "workspaceId":scope, "activeCount":active,
                "cancelledCount":cancelled,
            });
            for (group, key, cursor_key, cursor, limit) in groups {
                let (items, next) = slice(read, scope, group, key, cursor.as_deref(), limit)?;
                result[key] = json!(items);
                result[cursor_key] = json!(next);
            }
            Ok(result)
        })
    }

    pub fn get(&self, scope: &str, id: &str, page: &DetailPage) -> Result<Value> {
        if !is_valid_workspace_id(scope) {
            return Err(invalid());
        }
        let number = if let Some(number) = id.strip_prefix('#') {
            Some(
                number
                    .parse::<u64>()
                    .ok()
                    .filter(|value| {
                        number.bytes().all(|byte| byte.is_ascii_digit())
                            && (1..=i64::MAX as u64).contains(value)
                    })
                    .ok_or_else(invalid)?,
            )
        } else {
            validate_key(id)?;
            None
        };
        let activity_limit = page.activity_limit.unwrap_or(30).clamp(1, 100);
        let run_limit = page.run_limit.unwrap_or(20).clamp(1, 100);
        let offset = page.run_offset.unwrap_or(0);
        self.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            let mut doc = match number {
                Some(number) => read.get_by_number(number)?,
                None => read.get(id)?,
            };
            let id = doc["matterId"].as_str().ok_or_else(invalid)?.to_owned();
            doc.as_object_mut()
                .ok_or_else(invalid)?
                .remove("lastDecisionReceipt");
            if !unresolved_decision(&doc) {
                doc["needsYouDecision"] = Value::Null;
            }
            let mut activities =
                read.activities(&id, page.after_seq.unwrap_or(0), activity_limit + 1)?;
            let next_activity = if activities.len() > activity_limit as usize {
                activities.pop();
                activities.last().map(|activity| activity.seq)
            } else {
                None
            };
            let mut runs = read.runs(&id, offset, run_limit + 1, false)?;
            let next_run = if runs.len() > run_limit as usize {
                runs.pop();
                Some(offset.saturating_add(run_limit))
            } else {
                None
            };
            Ok(json!({
                "ok":true, "version":VERSION, "matter":doc, "runs":runs, "nextRunOffset":next_run,
                "activities":activities, "nextActivitySeq":next_activity,"lastActivitySeq":read.last_activity_seq(&id)?,
            }))
        })
    }

    pub fn session_owners(
        &self,
        scope: &str,
        session_ids: &[Value],
    ) -> Result<Vec<Option<String>>> {
        self.read(scope, |read| {
            session_ids
                .iter()
                .map(|session| match (read, session["sessionId"].as_str()) {
                    (Some(read), Some(id)) => Ok(read.session_owner(id)?),
                    _ => Ok(None),
                })
                .collect()
        })
    }

    pub(crate) fn safe_catalog(&self, scope: &str) -> Result<Value> {
        let data = self.list(
            scope,
            &ListPage {
                limit: Some(8),
                ..Default::default()
            },
        )?;
        let items: Vec<_> = ["needsYou", "active"]
            .into_iter()
            .flat_map(|group| data[group].as_array().into_iter().flatten())
            .take(8)
            .map(safe_row)
            .collect();
        Ok(json!(items))
    }

    pub(crate) fn safe_item(&self, scope: &str, id: &str) -> Result<Value> {
        self.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            Ok(safe_row(&read.get(id)?))
        })
    }

    pub(crate) fn turn_context(&self, scope: &str, id: &str) -> Result<Value> {
        self.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            let doc = read.get(id)?;
            let last_seq = read
                .activities(id, 0, 1)?
                .first()
                .map(|a| a.seq)
                .unwrap_or(0);
            let mut activities = read.recent_activities(id, 6)?;
            activities.reverse();
            Ok(json!({
                "target":safe_row(&doc), "goal":doc["goal"], "constraints":doc["constraints"],
                "doneMeans":doc["doneMeans"], "revision":doc["revision"],
                "briefRevision":doc["briefRevision"], "waiting":doc["waiting"],
                "activityStartSeq":last_seq, "historyWithheld":doc["historyWithheld"],
                "activities": activities.iter().map(|a| json!({
                    "seq":a.seq,"kind":a.kind,"body":a.body.chars().take(500).collect::<String>(),
                })).collect::<Vec<_>>(),
            }))
        })
    }

    pub fn export_matter_markdown(&self, scope: &str, id: &str) -> Result<String> {
        let result = self.get(
            scope,
            id,
            &DetailPage {
                activity_limit: Some(100),
                ..Default::default()
            },
        )?;
        let doc = &result["matter"];
        use std::fmt::Write as _;
        let mut output = String::new();
        let _ = writeln!(
            output,
            "# #{} {}\n",
            doc["number"],
            markdown_text(&doc["title"])
        );
        let _ = writeln!(
            output,
            "- Status: {}\n- Brief revision: {}\n",
            markdown_text(&doc["status"]),
            doc["briefRevision"]
        );
        let _ = writeln!(output, "## Goal\n\n{}\n", markdown_text(&doc["goal"]));
        if let Some(constraints) = doc["constraints"]
            .as_array()
            .filter(|items| !items.is_empty())
        {
            output.push_str("## Constraints\n\n");
            for item in constraints {
                let _ = writeln!(output, "- {}", markdown_text(item));
            }
            output.push('\n');
        }
        output.push_str("## Done means\n\n");
        if let Some(items) = doc["doneMeans"].as_array() {
            for item in items {
                let _ = writeln!(
                    output,
                    "- {} ({})",
                    markdown_text(&item["text"]),
                    markdown_text(&item["status"])
                );
            }
        } else {
            let _ = writeln!(output, "{}", markdown_text(&doc["doneMeans"]));
        }
        for (key, label) in [("waiting", "Waiting"), ("delivery", "Delivery")] {
            let value = if key == "waiting" {
                &doc[key]["reason"]
            } else {
                &doc[key]["summary"]
            };
            if value.is_string() {
                let _ = writeln!(output, "\n## {label}\n\n{}", markdown_text(value));
            }
        }
        if doc["cancelReason"].is_string() {
            let _ = writeln!(
                output,
                "\n## Cancellation\n\n{}",
                markdown_text(&doc["cancelReason"])
            );
        }
        output.push_str("\n## Activity\n\n");
        for activity in result["activities"].as_array().into_iter().flatten() {
            let _ = writeln!(
                output,
                "- {} {} {}",
                activity["seq"],
                markdown_text(&activity["kind"]),
                markdown_text(&activity["body"])
            );
        }
        if result["nextActivitySeq"].is_number() {
            output.push_str("\n*Activity export limited to the first 100 entries.*\n");
        }
        Ok(output)
    }
}

fn safe_row(doc: &Value) -> Value {
    json!({
        "matterId":doc["matterId"], "number":doc["number"], "status":doc["status"],
        "title":doc["title"],
    })
}

fn markdown_text(value: &Value) -> String {
    let redacted = crate::redact_shell_output(value.as_str().unwrap_or_default());
    if crate::memory::memory_secret_reason(&redacted).is_some() {
        return "[redacted]".to_owned();
    }
    let mut escaped = String::new();
    for c in redacted.chars() {
        match c {
            '\n' | '\r' | '\t' => escaped.push(' '),
            '\\' | '*' | '_' | '[' | ']' | '<' | '>' | '`' | '&' | '|' | '#' => {
                escaped.push('\\');
                escaped.push(c);
            }
            _ => escaped.push(c),
        }
    }
    escaped
}
