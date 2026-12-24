use super::*;

pub(super) fn plan_approval_required(policy: &str, read_only: bool) -> bool {
    match policy {
        "always" => true,
        "writes" => !read_only,
        _ => false,
    }
}

pub(crate) fn derive_session_status(plan: &Value) -> String {
    let origin = &plan["delegationOrigin"];
    let runner = &plan["runner"];
    let superseded = origin["supersededBy"]
        .as_str()
        .is_some_and(|s| !s.is_empty());
    let accepted = plan["resultAcceptance"]["acceptedAt"].as_str().is_some();
    derive_status_fields(
        plan["status"].as_str().unwrap_or(""),
        accepted,
        superseded,
        origin["phase"].as_str(),
        origin["agentWaitMessageId"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        origin["cancellation"]["phase"].as_str(),
        origin["takeover"]["phase"].as_str(),
        runner["status"].as_str(),
        runner["blockedReason"].as_str(),
        runner["waitingOnUser"].as_bool() == Some(true),
    )
}

// Record transitions at the durable write boundary, not when a renderer polls.
pub(super) fn session_execution_times(plan: &Value, previous: &Value, at: &str) -> Value {
    let origin = &plan["delegationOrigin"];
    let previous_origin = &previous["delegationOrigin"];
    let mut times = json!({});
    for key in ["startedAt", "endedAt"] {
        if let Some(value) = previous["sessionExecution"][key]
            .as_str()
            .or_else(|| plan["sessionExecution"][key].as_str())
        {
            times[key] = json!(value);
        }
    }
    if times["startedAt"].is_null()
        && previous_origin.is_object()
        && origin["phase"] == "running"
        && previous_origin["phase"] != "running"
    {
        times["startedAt"] = json!(at);
    }
    // Imported terminal plans have no observed transition to timestamp.
    if times["endedAt"].is_null()
        && previous_origin.is_object()
        && session_execution_ended(plan)
        && !session_execution_ended(previous)
    {
        times["endedAt"] = json!(at);
    }
    times
}

pub(super) fn session_execution_ended(plan: &Value) -> bool {
    let origin = &plan["delegationOrigin"];
    if !origin.is_object() {
        return false;
    }
    let verifying = origin["phase"] == "verifying";
    let lifecycle = crate::session_projection::decide_lifecycle(plan, false, verifying, None, None);
    matches!(
        lifecycle.status.as_str(),
        "accepted" | "result_ready" | "failed" | "cancelled" | "superseded"
    ) || lifecycle.follow_up.reason == "verification_failed"
}

pub(super) fn is_manual_criterion_approved(plan: &Value, criterion_id: &str) -> bool {
    let confirmations = plan["manualConfirmations"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    crate::acceptance::is_manual_criterion_confirmed(confirmations, criterion_id)
}

pub(super) fn close_gate_passed_for_list(plan: &Value, known_refs: &HashSet<String>) -> bool {
    let Some(criteria) = plan["successCriteria"].as_array() else {
        return true;
    };
    if criteria.is_empty() {
        return true;
    }
    let results = plan["criterionResults"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let reviews = plan["modelReviews"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let source_rev = plan["modelReviewSourceRevision"].as_str().unwrap_or("");
    let verifier_runs = plan["runner"]["verifierRuns"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let advisory_review = crate::acceptance::independent_review_not_required(plan);
    for criterion in criteria {
        let Some(cid) = criterion["id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let kind = criterion["kind"].as_str().unwrap_or("");
        if kind == "model_review" {
            let review_ok = reviews
                .iter()
                .rev()
                .find(|r| r["criterionId"].as_str() == Some(cid))
                .is_some_and(|review| {
                    let evs: Vec<&str> = review["evidenceRefs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .collect();
                    let evs_valid = !evs.is_empty() && evs.iter().all(|r| known_refs.contains(*r));
                    if review["passed"] != true || !evs_valid {
                        return false;
                    }
                    if !source_rev.is_empty() {
                        let run_id = review["verifierRunId"].as_str().unwrap_or("");
                        review["sourceRevision"].as_str() == Some(source_rev)
                            && verifier_runs.iter().any(|run| {
                                run["verifierRunId"].as_str() == Some(run_id)
                                    && run["status"].as_str() == Some("passed")
                            })
                    } else {
                        plan["delegationOrigin"]["independentVerifier"].as_str() == Some("passed")
                    }
                });
            if !review_ok
                && !advisory_review
                && !crate::acceptance::criterion_verified_by_independent_report(
                    plan, cid, known_refs,
                )
            {
                return false;
            }
            continue;
        }
        if kind == "manual" {
            // Pending manual criteria ARE the human confirmation gate; blocking human_gate
            // on unapproved manual criteria creates a Catch-22 where the user is never prompted.
            continue;
        }
        let is_auto = matches!(kind, "command" | "test" | "file-contains" | "file-exists");
        if !is_auto && is_manual_criterion_approved(plan, cid) {
            continue;
        }
        let result_ok = results
            .iter()
            .find(|r| r["criterionId"].as_str() == Some(cid))
            .is_some_and(|result| {
                if result["passed"] != true {
                    return false;
                }
                let single_ok = result["evidenceRef"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_some_and(|r| known_refs.contains(r));
                let multi_ok = result["evidenceRefs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .any(|r| known_refs.contains(r));
                single_ok || multi_ok
            });
        if result_ok {
            continue;
        }
        if matches!(kind, "command" | "test") {
            let explicitly_failed = results
                .iter()
                .any(|r| r["criterionId"].as_str() == Some(cid) && r["passed"] == false);
            if (advisory_review && !explicitly_failed)
                || crate::acceptance::criterion_verified_by_independent_report(
                    plan, cid, known_refs,
                )
            {
                continue;
            }
        }
        return false;
    }
    true
}

pub(crate) fn completed_leaf_results(tasks: &[Value], out: &mut Vec<String>) {
    for task in tasks {
        if let Some(sub) = task["subtasks"].as_array().filter(|a| !a.is_empty()) {
            completed_leaf_results(sub, out);
        } else if task["status"].as_str() == Some("completed")
            && let Some(res) = task["result"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            out.push(res.to_owned());
        }
    }
}

pub(crate) fn visible_worker_result(message: &Value) -> String {
    if let Some(segments) = message["segments"].as_array() {
        for seg in segments.iter().rev() {
            if seg["type"].as_str() == Some("text")
                && let Some(content) = seg["content"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                return content.to_owned();
            }
        }
        if !segments.is_empty() {
            return String::new();
        }
    }
    message["content"]
        .as_str()
        .map(str::trim)
        .unwrap_or("")
        .to_owned()
}

pub(super) fn authorizes_objective_auto_accept(raw: &str) -> bool {
    use regex::Regex;
    use std::sync::OnceLock;
    static STRIP_RE: OnceLock<Regex> = OnceLock::new();
    static DENY_RE: OnceLock<Regex> = OnceLock::new();
    static ALLOW_RE: OnceLock<Regex> = OnceLock::new();

    let strip_re = STRIP_RE.get_or_init(|| {
        Regex::new(r#"(?m)```[\s\S]*?```|`[^`]*`|^[ \t]*>.*$|“[^”]*”|「[^」]*」|"[^"\n]*""#)
            .expect("valid strip regex")
    });
    let clean = strip_re.replace_all(raw, "");
    let deny_re = DENY_RE.get_or_init(|| {
        Regex::new(r"(?i)(?:不要|别|不能|\bnot\b|don['’]?t|cannot|won['’]?t)")
            .expect("valid deny regex")
    });
    if deny_re.is_match(&clean) {
        return false;
    }
    let allow_re = ALLOW_RE.get_or_init(|| {
        Regex::new(r"(?i)(?:允许|同意|可以|开启|启用).{0,12}自动签收|automatically accept|allow.{0,12}auto.{0,5}accept").expect("valid allow regex")
    });
    allow_re.is_match(&clean)
}
