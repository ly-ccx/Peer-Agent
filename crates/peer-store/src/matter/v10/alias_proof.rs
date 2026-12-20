//! Evidence envelopes are immutable extracts from the offline journal. Missing
//! negative evidence (including incomplete event coverage) fails closed.
use super::*;
#[derive(Debug, PartialEq)]
pub enum AliasDecision {
    Unknown,
    Canonical { canonical: i64, alias: i64 },
}
fn nonempty(v: &Value) -> bool {
    v.as_str().is_some_and(|s| !s.trim().is_empty())
}
fn normalized(v: &Value, gc: &Value, side: &str) -> Option<Value> {
    let mut doc = v.as_object()?.clone();
    for k in [
        "workspace",
        "bot",
        "matter",
        "session",
        "outcome",
        "reportDigest",
        "taskHead",
        "base",
    ] {
        if !nonempty(&v[k]) {
            return None;
        }
    }
    for k in [
        "briefRevision",
        "epoch",
        "attempt",
        "verificationRevision",
        "startedAt",
        "endedAt",
    ] {
        v[k].as_i64()?;
    }
    if v["startedAt"].as_i64()? > v["endedAt"].as_i64()?
        || v["epoch"].as_i64()? < 0
        || v["attempt"].as_i64()? < 1
    {
        return None;
    }
    for k in ["commits", "evidence"] {
        let refs = doc.get_mut(k)?.as_array_mut()?;
        if refs.iter().any(|x| !nonempty(x)) || (k == "evidence" && refs.is_empty()) {
            return None;
        }
        refs.sort_by_key(Value::to_string);
    }
    if v["taskHead"] != gc["taskHead"] || v["base"] != gc["base"] {
        return None;
    }
    let updated = doc.remove("updatedAt")?;
    updated.as_i64()?;
    if let Some(rev) = doc.remove("resultRevision")
        && rev != updated
    {
        return None;
    }
    if let Some(lost) = doc.remove("liveIsolationLost") {
        lost.as_bool()?;
    }
    if let Some(binding) = doc.get_mut("deliveryBinding") {
        for k in ["worktreePath", "resourceRevision", "cleanupState"] {
            if let Some(value) = binding.as_object_mut()?.remove(k)
                && gc[side].get(k) != Some(&value)
            {
                return None;
            }
        }
    }
    Some(Value::Object(doc))
}
pub fn prove_maintenance_alias(proof: &Value) -> AliasDecision {
    prove(proof).unwrap_or(AliasDecision::Unknown)
}
fn prove(p: &Value) -> Option<AliasDecision> {
    let (a, b, g) = (&p["first"], &p["second"], &p["gc"]);
    let (x, y) = (&a["execution"], &b["execution"]);
    if normalized(x, g, "before")? != normalized(y, g, "after")?
        || g["kind"] != "worktree_gc"
        || g["matter"] != x["matter"]
        || g["codeChanged"] != false
        || g["discard"] != false
        || p["completeInterval"] != true
        || !(a["seq"].as_i64()? < g["seq"].as_i64()?
            && g["seq"].as_i64()? < b["seq"].as_i64()?
            && x["updatedAt"].as_i64()? < g["at"].as_i64()?
            && g["at"].as_i64()? < y["updatedAt"].as_i64()?)
    {
        return None;
    }
    for event in p["between"].as_array()? {
        if event["kind"] != "foreground_input"
            || event["executed"] != false
            || event["changedTask"] != false
        {
            return None;
        }
    }
    let (wake, reply, card) = (&a["wake"], &a["reply"], &a["card"]);
    let canonical = a["outbox"].as_i64()?;
    let alias = b["outbox"].as_i64()?;
    if canonical >= alias
        || wake["outbox"] != canonical
        || wake["activity"] != a["seq"]
        || wake["matter"] != x["matter"]
        || !nonempty(&wake["turn"])
        || wake["turn"] != reply["turn"]
        || reply["matter"] != x["matter"]
        || !nonempty(&reply["id"])
        || !nonempty(&reply["summary"])
        || card["outbox"] != canonical
        || card["replyMessageId"] != reply["id"]
        || card["summary"] != reply["summary"]
        || card["matter"] != x["matter"]
        || !nonempty(&card["id"])
        || card["segment"].as_i64()? < 0
        || b["validReplies"].as_array()?.iter().any(|r| r != reply)
    {
        return None;
    }
    Some(AliasDecision::Canonical { canonical, alias })
}
