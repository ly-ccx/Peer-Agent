//! Message routing facts are read with their original matter, never re-resolved
//! by a later request after a handoff.
use super::*;
use std::collections::HashMap;

type MailPage = (String, u64, Value, Vec<Value>);
impl MatterQuery<Option<MailPage>> {
    pub fn mailbox(
        bot: Option<String>,
        matter: Option<String>,
        session: Option<String>,
        epoch: Option<u64>,
        before: Option<u64>,
        limit: u16,
    ) -> Self {
        Self::new(move |r| {
            let session = session.as_deref();
            let Some(matter) = (match session {
                Some(id) => r.coordination_matter(id)?,
                None => matter,
            }) else {
                return Ok(None);
            };
            let bot = bot.ok_or(E::NotFound)?;
            let count = r.coordination_count(&bot, &matter, session, epoch)?;
            let doc = r.get(&matter)?;
            let high = count.saturating_add(1);
            let rows = r.coordination_page(
                &bot,
                &matter,
                session,
                epoch,
                before.unwrap_or(high).min(high),
                limit,
            )?;
            Ok(Some((matter, count, doc, rows)))
        })
    }
}

type FeedWindow = (Vec<(Value, Activity)>, HashMap<String, Option<Value>>);
impl MatterQuery<FeedWindow> {
    pub fn feed_window(start: String, end: String, limit: usize) -> Self {
        Self::new(move |r| {
            let events = r.quiet_activities(&start, &end, limit)?;
            let mut runs = HashMap::new();
            for (doc, a) in &events {
                if a.kind == "matter_thread_message" && a.actor_kind == "main_bot" {
                    let id = doc["matterId"].as_str().ok_or(E::Invalid)?;
                    if !runs.contains_key(id) {
                        runs.insert(id.to_owned(), r.runs(id, 0, 1, false)?.pop());
                    }
                }
            }
            Ok((events, runs))
        })
    }
}
type Reply = (MatterEventRow, Value, Option<String>);
impl MatterQuery<Option<Reply>> {
    pub fn reply_target(matter: &str, event: &str) -> Self {
        let (matter, event) = (matter.to_owned(), event.to_owned());
        Self::new(move |r| {
            let Some(row) = r.matter_event(&matter, &event)? else {
                return Ok(None);
            };
            if !matches!(row.kind.as_str(), "reply" | "revision_request") {
                return Ok(None);
            }
            let payload: Value = serde_json::from_str(&row.payload_json).map_err(|_| E::Invalid)?;
            let doc = r.get(&matter)?;
            let Some(run) = row.run_id.as_deref() else {
                return Ok(None);
            };
            if payload["resume"] != true || doc["activeRunId"].as_str() != Some(run) {
                return Ok(None);
            }
            let mut target_run = None;
            if let Some(reply_to) = &row.reply_to_event_id
                && let Some(target) = r.matter_event(&matter, reply_to)?
                && let Some(id) = target.run_id
            {
                if target.matter_id != matter
                    || run != id
                    || matches!(doc["status"].as_str(), Some("cancelled" | "delivered"))
                    || r.run_event_superseded(&matter, target.seq)?
                    || r.run_by_identity(&matter, &id, None)?.is_some_and(|v| {
                        matches!(
                            v["hostStatus"].as_str(),
                            Some("failed" | "cancelled" | "superseded")
                        )
                    })
                {
                    return Ok(None);
                }
                target_run = Some(id);
            }
            Ok(Some((row, payload, target_run)))
        })
    }
}
