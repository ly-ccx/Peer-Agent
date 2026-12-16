//! Resolve legacy receipt effects only after the full authorized history is indexed.
//! Never synthesize a terminal result from the presence of an old notification.
use super::*;

pub(super) fn reconcile(db: &Connection, s: &ArchiveScope, l: &str, now: i64) -> Result<()> {
    let w = &s.workspace_id;
    let mut rows = db.prepare(
        "SELECT old_key,proof_json FROM legacy_map a JOIN matters m
        ON m.scope=a.workspace_id AND m.matter_id=a.proof_json->>'matter'
        WHERE a.kind='receipt' AND a.workspace_id=? AND m.logical_conversation_id=?
        AND a.disposition='unknown' ORDER BY cast(old_key AS INTEGER)",
    )?;
    let receipts = rows
        .query_map(params![w, l], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (key, proof) in receipts {
        let v: Value = serde_json::from_str(&proof)?;
        let activity = v["activity"].as_str().ok_or(Error::Corrupt)?;
        let matter = v["matter"].as_str().ok_or(Error::Corrupt)?;
        let payload = &v["payload"];
        let kind = v["kind"].as_str().ok_or(Error::Corrupt)?;
        let old = match kind {
            "emit_decision_gate" => format!("decision-gate-{activity}"),
            "emit_delivery_light_card" => format!("matter-delivery-{activity}"),
            _ => match payload["receiptId"].as_str().filter(|id| !id.is_empty()) {
                Some(id) => id.to_owned(),
                None => continue,
            },
        };
        let mut matches=db.prepare("SELECT a.new_id FROM legacy_map a JOIN timeline_outbox t
            ON t.deterministic_message_id=a.new_id WHERE a.workspace_id=? AND a.kind='message'
            AND t.target_logical_conversation_id=? AND a.proof_json->>'original_message_id'=? LIMIT 2")?;
        let messages = matches
            .query_map(params![w, l, old], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let (message, state) = match messages.as_slice() {
            [message] => (message.clone(), "alias"),
            [] if v["state"] == "pending"
                && matches!(kind, "emit_decision_gate" | "emit_delivery_light_card") =>
            {
                if db.prepare("SELECT 1 FROM legacy_map WHERE workspace_id=? AND kind='source' AND disposition='unknown'")?.exists([w])?{continue;}
                let body = if kind == "emit_decision_gate" {
                    let Some(gate) = payload["gateId"].as_str() else {
                        continue;
                    };
                    if !db.prepare("SELECT 1 FROM decision_gates WHERE scope=? AND matter_id=? AND gate_id=? AND status='open'")?.exists(params![w,matter,gate])?{continue;}
                    json!({"matterId":matter,"activityId":activity,"gateId":gate})
                } else {
                    json!({"matterId":matter,"activityId":activity})
                };
                let f = Fence {
                    workspace: w,
                    owner: "migration",
                    generation: 1,
                    now,
                };
                (
                    v10_timeline::enqueue(db, f, l, "legacy_receipt", activity, kind, &body)?,
                    "mapped",
                )
            }
            _ => continue,
        };
        one(db.execute("UPDATE legacy_map SET new_id=?,disposition=? WHERE workspace_id=? AND kind='receipt' AND old_key=? AND disposition='unknown'", params![message,state,w,key])?)?;
    }
    Ok(())
}
