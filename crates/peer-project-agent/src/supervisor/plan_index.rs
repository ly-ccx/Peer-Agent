use super::*;

pub(super) fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let n = needle.len();
    if haystack.len() < n {
        return None;
    }
    if n == 1 {
        return haystack.iter().position(|&b| b == needle[0]);
    }
    let mut skip = [n; 256];
    for (idx, &b) in needle[..n - 1].iter().enumerate() {
        skip[usize::from(b)] = n - 1 - idx;
    }
    let last = needle[n - 1];
    let mut i = 0usize;
    let limit = haystack.len() - n;
    while i <= limit {
        let cur_last = haystack[i + n - 1];
        if cur_last == last && haystack[i..i + n - 1] == needle[..n - 1] {
            return Some(i);
        }
        i += skip[usize::from(cur_last)];
    }
    None
}

pub(super) fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    find_bytes(haystack, needle).is_some()
}

fn extract_top_level_field<T: for<'de> Deserialize<'de>>(buf: &[u8], key: &str) -> Option<T> {
    let pattern = format!("\n  \"{key}\":");
    let pos = find_bytes(buf, pattern.as_bytes())?;
    let val_slice = &buf[pos + pattern.len()..];
    serde_json::Deserializer::from_slice(val_slice)
        .into_iter::<T>()
        .next()?
        .ok()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn derive_status_fields(
    plan_status: &str,
    accepted: bool,
    superseded: bool,
    phase: Option<&str>,
    agent_wait_msg: bool,
    cancel_phase: Option<&str>,
    takeover_phase: Option<&str>,
    runner_status: Option<&str>,
    runner_blocked_reason: Option<&str>,
    runner_waiting_on_user: bool,
) -> String {
    if phase == Some("awaiting_outcome")
        && runner_blocked_reason == Some("execution_outcome_unknown")
    {
        return "awaiting_outcome".to_owned();
    }
    if plan_status == "cancelled" || cancel_phase == Some("completed") {
        return "cancelled".to_owned();
    }
    if plan_status == "failed" {
        return "failed".to_owned();
    }
    if accepted {
        return "accepted".to_owned();
    }
    if cancel_phase == Some("awaiting_outcome") || takeover_phase == Some("awaiting_outcome") {
        return "awaiting_outcome".to_owned();
    }
    if cancel_phase == Some("stopping") {
        return "stopping".to_owned();
    }
    if takeover_phase == Some("stopping") {
        return "starting".to_owned();
    }
    if superseded && plan_status != "completed" {
        return "superseded".to_owned();
    }
    if phase == Some("blocked") {
        return if runner_blocked_reason == Some(WORKTREE_WRITE_RECONCILIATION) {
            "paused"
        } else {
            "blocked"
        }
        .to_owned();
    }
    if (phase == Some("paused") || runner_status == Some("paused")) && plan_status != "completed" {
        return "paused".to_owned();
    }
    let needs_user = phase == Some("awaiting_approval")
        || plan_status == "awaiting_approval"
        || (runner_waiting_on_user && runner_status != Some("paused") && !superseded)
        || (runner_status == Some("blocked")
            && runner_blocked_reason == Some("manual_dod_confirmation_required"));
    if needs_user || runner_status == Some("waiting_user") {
        return "waiting_user".to_owned();
    }
    if runner_status == Some("budget_exhausted") {
        return "waiting_user".to_owned();
    }
    if (runner_blocked_reason == Some("waiting_parent_agent")
        || (agent_wait_msg && runner_status != Some("waiting_user")))
        && phase != Some("paused")
        && !superseded
        && runner_status != Some("paused")
    {
        return "waiting_agent".to_owned();
    }
    if phase == Some("verifying") {
        return "verifying".to_owned();
    }
    if runner_status == Some("blocked") {
        return "waiting_agent".to_owned();
    }
    if plan_status == "completed" {
        if matches!(
            runner_status,
            Some("running" | "resuming" | "compacting" | "exploring")
        ) {
            return "running".to_owned();
        }
        return "result_ready".to_owned();
    }
    if phase == Some("starting") {
        return "starting".to_owned();
    }
    if plan_status == "paused" {
        return "paused".to_owned();
    }
    if plan_status == "interrupted" {
        return "awaiting_outcome".to_owned();
    }
    if phase == Some("queued") || matches!(plan_status, "approved" | "accepted") {
        return "queued".to_owned();
    }
    "running".to_owned()
}

fn derive_doc_status(doc: &PlanSummaryDoc, origin: &DelegationOriginSummary) -> String {
    let superseded = origin
        .superseded_by
        .as_deref()
        .is_some_and(|s| !s.is_empty());
    let accepted = doc
        .result_acceptance
        .as_ref()
        .and_then(|a| a.accepted_at.as_deref())
        .is_some();
    let runner = doc.runner.as_ref();
    derive_status_fields(
        doc.status.as_deref().unwrap_or(""),
        accepted,
        superseded,
        origin.phase.as_deref(),
        origin
            .agent_wait_message_id
            .as_deref()
            .is_some_and(|s| !s.is_empty()),
        origin
            .cancellation
            .as_ref()
            .and_then(|c| c.phase.as_deref()),
        origin.takeover.as_ref().and_then(|t| t.phase.as_deref()),
        runner.and_then(|r| r.status.as_deref()),
        runner.and_then(|r| r.blocked_reason.as_deref()),
        runner.and_then(|r| r.waiting_on_user) == Some(true),
    )
}

pub(super) fn normalize_summary_phase(status: &str, raw_phase: Option<&str>) -> String {
    if matches!(status, "accepted" | "failed" | "cancelled" | "superseded")
        && matches!(
            raw_phase,
            None | Some("queued" | "starting" | "running" | "verifying")
        )
    {
        return status.to_owned();
    }
    raw_phase.unwrap_or("queued").to_owned()
}

pub(super) fn summarize_doc(doc: &PlanSummaryDoc) -> Option<WorkSessionSummary> {
    let origin = doc.delegation_origin.as_ref()?;
    let workspace_id = origin
        .workspace_id
        .as_deref()
        .filter(|s| !s.is_empty())?
        .to_owned();
    let plan_conversation_id = doc.conversation_id.clone().unwrap_or_default();
    let session_id = origin
        .session_id
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| plan_conversation_id.clone());
    let conversation_id = origin
        .worker_conversation_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or(plan_conversation_id);
    let acceptance = doc.result_acceptance.as_ref();
    let anchor_message_ids = origin
        .anchor_message_ids
        .as_ref()
        .filter(|a| !a.is_empty())
        .cloned()
        .unwrap_or_else(|| {
            origin
                .anchor_message_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_owned()])
                .unwrap_or_default()
        });
    let status = derive_doc_status(doc, origin);
    let phase = normalize_summary_phase(&status, origin.phase.as_deref());
    Some(WorkSessionSummary {
        session_id,
        workspace_id,
        conversation_id,
        plan_id: doc.plan_id.clone().unwrap_or_default(),
        title: doc.title.clone().unwrap_or_default(),
        status,
        phase,
        read_only: origin.read_only == Some(true),
        priority: origin
            .priority
            .clone()
            .unwrap_or_else(|| "normal".to_owned()),
        updated_at: doc.updated_at.clone().unwrap_or_default(),
        accepted: acceptance.and_then(|a| a.accepted_at.as_deref()).is_some(),
        result_accepted_at: acceptance.and_then(|a| a.accepted_at.clone()),
        matter_id: origin.matter_id.clone(),
        accepted_by: acceptance.and_then(|a| a.accepted_by.clone()),
        worktree_path: doc
            .delivery_binding
            .as_ref()
            .and_then(|d| d.worktree_path.clone()),
        approval_id: origin.plan_approval_id.clone(),
        handoff_status: doc.delivery_handoff.as_ref().and_then(|h| h.status.clone()),
        anchor_message_ids,
        follow_up_epoch: origin.follow_up_epoch,
    })
}

fn read_exact_or_eof(file: &mut File, buf: &mut Vec<u8>, limit: usize) -> io::Result<()> {
    buf.clear();
    file.take(limit as u64).read_to_end(buf)?;
    Ok(())
}

pub(super) fn extract_large_plan_summary(
    file: &mut File,
    file_len: u64,
    pid: &str,
    index_row: &PlanIndexMetaRow,
) -> Option<WorkSessionSummary> {
    let mut head = Vec::with_capacity(LARGE_PLAN_HEAD_BYTES.min(file_len as usize));
    file.seek(SeekFrom::Start(0)).ok()?;
    read_exact_or_eof(file, &mut head, LARGE_PLAN_HEAD_BYTES).ok()?;

    // Confirm 2-space pretty-printed root layout before skipping the middle trace body.
    if extract_top_level_field::<String>(&head, "planId").as_deref() != Some(pid) {
        return None;
    }

    let tail_len = (LARGE_PLAN_TAIL_BYTES as u64).min(file_len);
    let mut tail = Vec::with_capacity(tail_len as usize);
    file.seek(SeekFrom::Start(file_len.saturating_sub(tail_len)))
        .ok()?;
    read_exact_or_eof(file, &mut tail, tail_len as usize).ok()?;

    // If `delegationOrigin` sits outside both head and tail windows, return `None` to trigger full-file fallback.
    let origin: DelegationOriginSummary = extract_top_level_field(&tail, "delegationOrigin")
        .or_else(|| extract_top_level_field(&head, "delegationOrigin"))?;

    let runner = extract_top_level_field::<RunnerSummary>(&tail, "runner")
        .or_else(|| extract_top_level_field::<RunnerSummary>(&head, "runner"));
    let result_acceptance = extract_top_level_field::<AcceptanceSummary>(&tail, "resultAcceptance")
        .or_else(|| extract_top_level_field::<AcceptanceSummary>(&head, "resultAcceptance"))
        .or_else(|| {
            (index_row.result_accepted_at.is_some() || index_row.result_accepted_by.is_some()).then(
                || AcceptanceSummary {
                    accepted_at: index_row.result_accepted_at.clone(),
                    accepted_by: index_row.result_accepted_by.clone(),
                },
            )
        });
    let delivery_binding =
        extract_top_level_field::<DeliveryBindingSummary>(&head, "deliveryBinding").or_else(|| {
            extract_top_level_field::<DeliveryBindingSummary>(&tail, "deliveryBinding")
        });
    let delivery_handoff =
        extract_top_level_field::<DeliveryHandoffSummary>(&tail, "deliveryHandoff").or_else(|| {
            extract_top_level_field::<DeliveryHandoffSummary>(&head, "deliveryHandoff")
        });

    let doc = PlanSummaryDoc {
        plan_id: Some(pid.to_owned()),
        conversation_id: extract_top_level_field::<String>(&head, "conversationId")
            .or_else(|| extract_top_level_field::<String>(&tail, "conversationId"))
            .or_else(|| index_row.conversation_id.clone()),
        title: extract_top_level_field::<String>(&head, "title")
            .or_else(|| extract_top_level_field::<String>(&tail, "title"))
            .or_else(|| index_row.title.clone()),
        status: extract_top_level_field::<String>(&head, "status")
            .or_else(|| extract_top_level_field::<String>(&tail, "status"))
            .or_else(|| index_row.status.clone()),
        updated_at: extract_top_level_field::<String>(&tail, "updatedAt")
            .or_else(|| extract_top_level_field::<String>(&head, "updatedAt"))
            .or_else(|| index_row.updated_at.clone()),
        delegation_origin: Some(origin),
        runner,
        result_acceptance,
        delivery_binding,
        delivery_handoff,
    };
    summarize_doc(&doc)
}

#[cfg(test)]
mod r45_status_tests {
    use super::*;

    #[test]
    fn paused_and_interrupted_never_map_to_queued() {
        assert_eq!(
            derive_status_fields(
                "paused", false, false, None, false, None, None, None, None, false
            ),
            "paused"
        );
        assert_eq!(
            derive_status_fields(
                "interrupted",
                false,
                false,
                None,
                false,
                None,
                None,
                None,
                None,
                false
            ),
            "awaiting_outcome"
        );
        assert_eq!(
            derive_status_fields(
                "approved",
                false,
                false,
                Some("queued"),
                false,
                None,
                None,
                None,
                None,
                false
            ),
            "queued"
        );
    }
}
