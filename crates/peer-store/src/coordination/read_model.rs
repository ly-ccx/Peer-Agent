//! Same public snapshot as the existing SQL adapter, rebuilt from canonical
//! events. Projection never rewrites or discards unknown source journal fields.
use super::CoordinationError as Error;
use serde_json::{Value, json};
const BUCKETS: &[&str] = &[
    "sessionControls",
    "sessionControlHeads",
    "obligationDispositions",
    "obligationGrants",
    "obligationHeads",
    "obligationResults",
    "events",
    "works",
    "deliveries",
    "mandates",
    "decisions",
    "transitions",
    "inputBindings",
    "intentDecisions",
    "parentCoordination",
    "agentMessages",
    "agentRequests",
    "agentCommands",
    "workNotes",
    "contextWindows",
];
pub(super) fn project(state: &Value) -> Result<Value, Error> {
    let mut out = json!({"revision":state["revision"]});
    for name in BUCKETS {
        let rows = state.get(name).filter(|v| !v.is_null());
        if rows.is_some_and(|v| !v.is_object()) {
            return Err(Error::Corrupt);
        }
        if rows.is_some_and(|v| !v.as_object().unwrap().is_empty())
            || ["events", "works", "deliveries"].contains(name)
        {
            out[name] = rows.cloned().unwrap_or(json!({}));
        }
    }
    for name in BUCKETS {
        if let Some(rows) = out.get_mut(*name).and_then(Value::as_object_mut) {
            rows.retain(|k, v| retain_independent_coordination(name, k, v));
        }
    }
    if let Some(works) = out["works"].as_object_mut() {
        for work in works.values_mut() {
            if let Some(observations) = work["budget"]["observations"].as_object() {
                let mut normalized = serde_json::Map::new();
                for key in observations.keys() {
                    normalized.insert(key.clone(), json!(true));
                }
                let budget = work
                    .get_mut("budget")
                    .and_then(Value::as_object_mut)
                    .ok_or(Error::Corrupt)?;
                if normalized.is_empty() {
                    budget.shift_remove("observations");
                } else {
                    budget.insert("observations".into(), Value::Object(normalized));
                }
            }
        }
    }
    if let Some(recovery) = state
        .get("lastRecovery")
        .filter(|v| !v.is_null() && **v != false)
    {
        out["lastRecovery"] = recovery.clone()
    }
    Ok(out)
}

// A target other than the parent was the v9 task-thread address. Reject
// malformed bindings too, even if a partial migration removed matterId.
pub(super) fn bound(value: &Value) -> bool {
    match value {
        Value::Object(o) => o.iter().any(|(k, v)| {
            (!v.is_null()
                && matches!(
                    k.as_str(),
                    "matterId" | "matterThreadConversationId" | "matterBriefRevision"
                ))
                || (k == "targetConversationId"
                    && !v.is_null()
                    && (o.contains_key("executionEpoch") || o.contains_key("planId")))
                || k == "planId" && v.as_str().is_some_and(|p| p.starts_with("plan-matter-"))
                || bound(v)
        }),
        Value::Array(a) => a.iter().any(bound),
        _ => false,
    }
}
pub fn retain_independent_coordination(bucket: &str, key: &str, row: &mut Value) -> bool {
    if bucket == "parentCoordination"
        && matches!(key, "items" | "wakes" | "epochs" | "erasedSessions")
    {
        if let Some(map) = row.as_object_mut() {
            map.retain(|_, v| !bound(v));
            return true;
        }
        return false;
    }
    !bound(row)
}

#[cfg(test)]
mod isolation_tests {
    use super::*;
    #[test]
    fn mixed_prefix_cannot_publish_bound_requests_or_wakes() {
        let original = json!({"revision":7,"agentRequests":{"a":{"binding":{"matterId":"task"}},"b":{"sessionId":"classic"},"c":{"binding":{"planId":"p","targetConversationId":"M"}}},
        "parentCoordination":{"items":{"1":{"matterId":"task"},"2":{"sessionId":"classic"}},"wakes":{"a":{"binding":{"matterId":"task"}}},"highWatermark":"2"}});
        let clean = project(&original).unwrap();
        assert_eq!(clean["revision"], 7);
        assert_eq!(clean["agentRequests"], json!({"b":{"sessionId":"classic"}}));
        assert_eq!(
            clean["parentCoordination"]["items"],
            json!({"2":{"sessionId":"classic"}})
        );
        assert_eq!(clean["parentCoordination"]["wakes"], json!({}));
        assert_eq!(
            original["agentRequests"]["a"]["binding"]["matterId"],
            "task"
        );
    }
}
