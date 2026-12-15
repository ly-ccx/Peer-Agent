use super::*;
pub(crate) fn summarize(rounds: &[Value], duration_ms: u64) -> QuietTurnSummary {
    let mut summary = QuietTurnSummary {
        schema_version: QUIET_FEED_SCHEMA_VERSION,
        disposition: QuietTurnDisposition::QuietSettled,
        duration_ms,
        command_count: 0,
        tool_count: 0,
        trigger_kind: String::new(),
        trigger_refs: vec![],
        steps_preview: vec![],
    };
    for call in rounds
        .iter()
        .flat_map(|r| r["toolCalls"].as_array().into_iter().flatten())
    {
        let Some(name) = call["name"].as_str() else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let command = lower.split(['.', '-', '_', '/']).any(|part| {
            matches!(
                part,
                "command"
                    | "bash"
                    | "shell"
                    | "exec"
                    | "execute"
                    | "git"
                    | "cli"
                    | "terminal"
                    | "powershell"
            )
        }) || lower.starts_with("peer_control_");
        summary.tool_count += 1;
        summary.command_count += u32::from(command);
        if summary.steps_preview.len() < 8 {
            summary.steps_preview.push(QuietStepPreview {
                category: if command { "command" } else { "tool" }.into(),
                label: redact_quiet_preview(name, 120),
                status: redact_quiet_preview(
                    call["effectStatus"]
                        .as_str()
                        .unwrap_or(if call["result"]["ok"] == false {
                            "failed"
                        } else {
                            "completed"
                        }),
                    40,
                ),
                duration_ms: call["durationMs"].as_u64(),
            })
        }
    }
    summary
}

pub(crate) fn attach_summary(
    turn: &mut Value,
    mut summary: QuietTurnSummary,
    wakes: &[Value],
    mail_ids: &[String],
    routine: bool,
) {
    let mut refs = std::collections::BTreeSet::new();
    for id in mail_ids {
        refs.insert(format!("mail:{id}"));
    }
    for e in wakes {
        for (key, kind) in [
            ("botWaitId", "wait"),
            ("waitId", "wait"),
            ("sessionId", "session"),
            ("matterId", "matter"),
            ("deliveryId", "mail"),
            ("busDeliveryId", "mail"),
            ("routineId", "routine"),
            ("eventId", "event"),
        ] {
            if let Some(id) = e[key].as_str() {
                refs.insert(format!("{kind}:{id}"));
            }
        }
    }
    for (key, kind) in [
        ("busDeliveryIds", "mail"),
        ("matterWakeEventIds", "matter_event"),
        ("wakeEventIds", "event"),
    ] {
        for id in turn["meta"][key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            refs.insert(format!("{kind}:{id}"));
        }
    }
    let has = |prefix: &str| refs.iter().any(|s| s.starts_with(prefix));
    summary.trigger_kind = if has("mail:") {
        "bot_bus_mail"
    } else if has("wait:") {
        "event_wait"
    } else if has("session:") || has("matter") {
        "worker_report"
    } else if routine || has("routine:") {
        "routine"
    } else if turn["turnKind"] == "wake" || !refs.is_empty() {
        "coordination"
    } else {
        "user"
    }
    .into();
    let mails: Vec<_> = refs
        .iter()
        .filter_map(|r| r.strip_prefix("mail:"))
        .collect();
    if let [id] = mails.as_slice()
        && wakes.len() <= 1
        && !has("session:")
        && !has("wait:")
        && redact_quiet_preview(id, 96) == *id
    {
        turn["causalMailId"] = json!(id);
    }
    summary.trigger_refs = refs
        .iter()
        .take(32)
        .map(|r| redact_quiet_preview(r, 120))
        .collect();
    turn["quietSummary"] = json!(summary);
}
pub(super) fn read_summary(turn: &Value) -> Option<QuietTurnSummary> {
    if let Ok(mut s) = serde_json::from_value::<QuietTurnSummary>(turn["quietSummary"].clone()) {
        if s.schema_version != QUIET_FEED_SCHEMA_VERSION {
            return None;
        }
        s.trigger_kind = redact_quiet_preview(&s.trigger_kind, 64);
        s.trigger_refs.truncate(32);
        for r in &mut s.trigger_refs {
            *r = redact_quiet_preview(r, 120);
        }
        s.steps_preview.truncate(8);
        for step in &mut s.steps_preview {
            step.label = redact_quiet_preview(&step.label, 120);
            step.category = redact_quiet_preview(&step.category, 32);
            step.status = redact_quiet_preview(&step.status, 40);
        }
        return Some(s);
    }
    let timing = &turn["meta"]["diagnosticTiming"];
    if turn["meta"]["replyCommittedId"] != "silent"
        && (turn["turnKind"] != "wake" || timing["outcome"].as_str().is_some_and(|v| v != "done"))
    {
        return None;
    }
    let mut s = summarize(
        turn["rounds"].as_array().map_or(&[], Vec::as_slice),
        timing["durationMs"].as_u64().unwrap_or(0),
    );
    s.trigger_kind = "coordination".into();
    Some(s)
}

// Mail runs in a child conversation. Publish only the redacted presentation
// fields to its owning timeline, never its inputs, rounds, trace or retry metadata.
pub(crate) fn publish_bus_summary(
    store: &peer_store::ConversationStore,
    parent: &str,
    turn: &Value,
    at: &str,
) {
    if !turn["quietSummary"].is_object() {
        return;
    }
    // Legacy trace readers fall back to turnId even without traceRef. Keep the
    // parent record in its own ID space so it cannot hydrate the child trace.
    let id = format!("quiet-{}", turn["turnId"].as_str().expect("runner turn ID"));
    let mut row = json!({
        "id":id, "turnId":id, "role":"assistant",
        "kind":"agent_turn", "turnKind":"wake", "createdAt":at, "content":"",
        "quietSummary":turn["quietSummary"]
    });
    if let Some(id) = turn["causalMailId"].as_str() {
        row["causalMailId"] = json!(id);
    }
    // A presentation failure must not re-execute a committed mail delivery.
    if store
        .append_message_idempotent(parent, &row, at, None)
        .is_err()
    {
        eprintln!("BACKGROUND_WRITE_FAILED store=conversation phase=quiet_bus_summary");
    }
}
