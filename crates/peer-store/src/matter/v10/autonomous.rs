//! Zero-schema-change autonomous progression bridge, circuit breaker, quiet
//! settlement, and finalization reply back-link on top of the ADR 163 v10 kernel.
use super::*;

pub const AUTONOMOUS_IDLE_LIMIT: u32 = 3;
pub const AUTONOMOUS_TOTAL_LIMIT: u32 = 6;
const MAX_LINKED_SUMMARY_BYTES: usize = 16_384;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutonomousWakeEligibility {
    pub has_real_history: bool,
    pub has_prior_finalization_failure: bool,
    pub matter_cancelled: bool,
    pub has_open_gate: bool,
    pub has_effect_unknown: bool,
}

impl AutonomousWakeEligibility {
    pub fn eligible(&self) -> bool {
        self.has_real_history
            && !self.has_prior_finalization_failure
            && !self.matter_cancelled
            && !self.has_open_gate
            && !self.has_effect_unknown
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub enum AutonomousBreakerReason {
    ConsecutiveNoProgress,
    TotalChainLimit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveSiblingMatter {
    pub matter_id: String,
    pub number: i64,
    pub status: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutonomousChainState {
    pub chain_total: u32,
    pub trailing_idle: u32,
    pub current_progress: bool,
    pub counts_as_idle: bool,
    pub progress_reason: String,
    pub interrupted_reason: Option<String>,
    pub worktree_fingerprint: Option<String>,
    pub matter_prior_idle_reasons: Vec<String>,
    pub effective_idle: u32,
    pub matter_retry_idle: u32,
    pub matter_retry_total: u32,
    pub breaker_reason: Option<AutonomousBreakerReason>,
    pub other_active_count: usize,
    pub other_active_matters: Vec<ActiveSiblingMatter>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutonomousWakeRecoveryOutcome {
    AlreadySettled,
    ReleasedForRetry { next_due_at: i64, attempts: i64 },
    EmittedFallbackCard { message_id: String },
}

pub struct AutonomousWakeHandoff<'a> {
    pub bot: &'a str,
    pub logical: &'a str,
    pub run: Run<'a>,
    pub lease: Lease<'a>,
    pub result_id: &'a str,
    pub result_version: i64,
    pub input_id: &'a str,
    pub prompt_text: &'a str,
    pub evidence_digest: &'a str,
    pub source_progress: bool,
    pub progress_reason: &'a str,
    pub counts_as_idle: bool,
    pub worktree_fingerprint: Option<&'a str>,
    pub verification_status: &'a str,
    pub admission: &'a InputAdmission,
}

pub struct AutonomousBreakerTrip<'a> {
    pub bot: &'a str,
    pub logical: &'a str,
    pub run: Run<'a>,
    pub lease: Lease<'a>,
    pub result_id: &'a str,
    pub result_version: i64,
    pub reason: AutonomousBreakerReason,
    pub summary: &'a str,
}

fn parse_timestamp_ms(raw: &str) -> i64 {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return 0;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return dt.timestamp_millis();
    }
    trimmed.parse::<i64>().unwrap_or(0)
}

fn has_no_progress_attention_flag(verification_json: &str) -> bool {
    let Ok(parsed) = serde_json::from_str::<Value>(verification_json) else {
        return false;
    };
    parsed["attentionFlags"].as_array().is_some_and(|flags| {
        flags
            .iter()
            .any(|flag| matches!(flag.as_str(), Some("zero_tool_execution")))
    })
}

pub fn extract_failure_reason_code(verification_json: &str) -> Option<String> {
    let parsed = serde_json::from_str::<Value>(verification_json).ok()?;
    parsed["failureReasonCode"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub fn extract_worktree_fingerprint(verification_json: &str) -> Option<String> {
    let parsed = serde_json::from_str::<Value>(verification_json).ok()?;
    let wf = parsed.get("worktreeFacts")?;
    if !wf.is_object() {
        return None;
    }
    let head = wf["headCommit"].as_str().unwrap_or_default();
    let ahead = wf["aheadCommits"].as_u64().unwrap_or(0);
    let dirty = wf["dirtyCount"].as_u64().unwrap_or(0);
    let untracked = wf["untrackedCount"].as_u64().unwrap_or(0);
    let unfinished = wf["unfinishedGitOp"].as_str().unwrap_or_default();
    let mut changed: Vec<&str> = wf["changedFiles"]
        .as_array()
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    changed.sort_unstable();
    changed.dedup();
    let canonical = json!([head, ahead, dirty, untracked, unfinished, changed]).to_string();
    Some(hash(canonical.as_bytes()))
}

pub fn classify_non_idle_interruption(
    execution_outcome: &str,
    verification_status: &str,
    failure_reason_code: Option<&str>,
) -> Option<&'static str> {
    if execution_outcome == "cancelled"
        && matches!(
            failure_reason_code,
            None | Some("user_cancelled" | "cancelled" | "canceled")
        )
    {
        return Some("user_cancelled");
    }
    if let Some(code) = failure_reason_code {
        match code {
            "host_shutdown" => return Some("host_shutdown"),
            "host_lease_takeover" => return Some("host_lease_takeover"),
            "host_handoff_replaced" => return Some("host_handoff_replaced"),
            "authority_changed" | "runtime_authority_changed" => {
                return Some("authority_changed");
            }
            "lease_lost" => return Some("lease_lost"),
            "approval_interleaved" | "runtime_approval_interleaved" => {
                return Some("approval_interleaved");
            }
            "approval_expired" | "runtime_approval_expired" => return Some("approval_expired"),
            "engine_interrupted" => return Some("engine_interrupted"),
            "infra_unavailable" => return Some("infra_unavailable"),
            "user_cancelled" => return Some("user_cancelled"),
            _ => {}
        }
    }
    if execution_outcome == "interrupted" {
        return Some("engine_interrupted");
    }
    if verification_status == "infra_unavailable" {
        return Some("infra_unavailable");
    }
    None
}

struct PriorAutonomousHop {
    source_matter: String,
    source_digest: String,
    source_progress: bool,
    source_counts_as_idle: bool,
    source_progress_reason: String,
    source_worktree_fingerprint: Option<String>,
    source_verification_status: String,
}

fn clip_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub(super) fn query_hidden_internal_input_refs(
    db: &Connection,
    logical: &str,
    refs: &[String],
) -> Result<std::collections::HashSet<String>> {
    let mut out = std::collections::HashSet::new();
    if refs.is_empty() {
        return Ok(out);
    }
    let mut stmt = db.prepare_cached(
        "SELECT t.deterministic_message_id
         FROM timeline_outbox t
         JOIN json_each(?2) r ON r.value = t.deterministic_message_id
         WHERE t.target_logical_conversation_id = ?1
           AND t.entity_kind = 'input'
           AND coalesce(t.payload_json->>'surface', '') IN ('decision_gate', 'autonomous_wake')",
    )?;
    for row in stmt.query_map(params![logical, json!(refs).to_string()], |r| {
        r.get::<_, String>(0)
    })? {
        out.insert(row?);
    }
    Ok(out)
}

fn breaker_context_md(reason: AutonomousBreakerReason) -> &'static str {
    match reason {
        AutonomousBreakerReason::ConsecutiveNoProgress => {
            "连续 3 轮后台任务未取得实质进展，已暂停自动派发下一步，请决定是否重置计数并继续。"
        }
        AutonomousBreakerReason::TotalChainLimit => {
            "无人工介入下已连续自主推进 6 轮达到上限，已暂停自动派发下一步，请决定是否重置计数并继续。"
        }
    }
}

fn breaker_questions(reason: AutonomousBreakerReason) -> Value {
    let prompt = match reason {
        AutonomousBreakerReason::ConsecutiveNoProgress => {
            "连续 3 轮自主推进未取得实质进展，已暂停自动派发，是否继续？"
        }
        AutonomousBreakerReason::TotalChainLimit => {
            "已连续自主推进 6 轮达到上限，已暂停自动派发，是否继续？"
        }
    };
    json!([{
        "questionId": "autonomous_chain_continue",
        "prompt": prompt,
        "options": [
            {
                "id": "continue_autonomous",
                "label": "继续自主推进（清零计数）",
                "recommended": true
            },
            {
                "id": "pause_for_review",
                "label": "先停下，由我查看当前进展",
                "recommended": false
            }
        ],
        "allowFreeText": true
    }])
}

impl MatterKernelV10 {
    /// Deterministic host check for whether a settled Worker run on `L` may
    /// upgrade to full-tool autonomous progression instead of isolated receipt-only mode.
    pub fn autonomous_wake_eligibility(
        &self,
        workspace: &str,
        bot: &str,
        logical: &str,
        matter_id: &str,
        result_id: &str,
    ) -> Result<AutonomousWakeEligibility> {
        let tx = self.db.unchecked_transaction()?;
        super::super::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        if !tx
            .prepare(
                "SELECT 1 FROM logical_conversations WHERE workspace_id=?1 AND bot_id=?2 AND logical_conversation_id=?3",
            )?
            .exists(params![workspace, bot, logical])?
        {
            return Err(Error::Fenced);
        }
        let has_real_history: bool = tx.query_row(
            "SELECT EXISTS(
               SELECT 1 FROM turn_attempts a
               JOIN timeline_outbox t
                 ON t.target_logical_conversation_id=a.logical_conversation_id
                AND t.deterministic_message_id=a.input_ref
               WHERE a.logical_conversation_id=?1
                 AND a.attempt_kind='foreground'
                 AND a.input_id NOT LIKE 'auto-wake:%'
                 AND a.input_id NOT LIKE 'gate-resume:%'
                 AND a.input_id NOT LIKE 'decision-resume:%'
                 AND t.entity_kind='input'
                 AND coalesce(t.payload_json->>'surface','') NOT IN ('decision_gate','autonomous_wake')
                 AND json_type(t.payload_json,'$.matterId') IS NULL
             ) OR EXISTS(
               SELECT 1 FROM timeline_outbox
               WHERE target_logical_conversation_id=?1
                 AND entity_kind IN ('input','legacy')
                 AND coalesce(payload_json->>'surface','') NOT IN ('decision_gate','autonomous_wake')
                 AND json_type(payload_json,'$.matterId') IS NULL
             )",
            params![logical],
            |r| r.get(0),
        )?;
        let has_prior_finalization_failure: bool = tx
            .prepare("SELECT 1 FROM finalization_failures WHERE result_id=?1")?
            .exists(params![result_id])?;
        let matter_status: String = tx
            .query_row(
                "SELECT status FROM matters WHERE scope=?1 AND owner_bot_id=?2 AND logical_conversation_id=?3 AND matter_id=?4",
                params![workspace, bot, logical, matter_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Conflict)?;
        let has_open_gate: bool = tx
            .prepare(
                "SELECT 1 FROM decision_gates WHERE scope=?1 AND matter_id=?2 AND status='open'",
            )?
            .exists(params![workspace, matter_id])?;
        let has_effect_unknown: bool = tx.query_row(
            "SELECT EXISTS(
               SELECT 1 FROM matter_runs WHERE scope=?1 AND matter_id=?2 AND state='effect_unknown'
             ) OR EXISTS(
               SELECT 1 FROM turn_attempts WHERE logical_conversation_id=?3 AND state='effect_unknown'
             )",
            params![workspace, matter_id, logical],
            |r| r.get(0),
        )?;
        Ok(AutonomousWakeEligibility {
            has_real_history,
            has_prior_finalization_failure,
            matter_cancelled: matter_status == "cancelled",
            has_open_gate,
            has_effect_unknown,
        })
    }

    /// Evaluate the persistent host-level dual-threshold autonomous progression
    /// circuit breaker (3 consecutive no-progress / 6 total hops since latest owner action).
    pub fn evaluate_autonomous_chain(
        &self,
        workspace: &str,
        bot: &str,
        logical: &str,
        result: &ResultRecord,
    ) -> Result<AutonomousChainState> {
        let tx = self.db.unchecked_transaction()?;
        super::super::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;

        // Latest owner intervention watermark on L:
        // 1. Any non-auto-wake foreground attempt (real user message, gate-resume, decision-resume).
        let owner_attempt_rowid: i64 = tx.query_row(
            "SELECT coalesce(max(rowid), 0)
             FROM turn_attempts
             WHERE logical_conversation_id=?1
               AND attempt_kind='foreground'
               AND input_id NOT LIKE 'auto-wake:%'",
            params![logical],
            |r| r.get(0),
        )?;
        // 2. Any answered gate timeline event on L.
        let owner_gate_timeline_seq: i64 = tx.query_row(
            "SELECT coalesce(max(seq), 0)
             FROM timeline_outbox
             WHERE target_logical_conversation_id=?1
               AND entity_kind='gate'
               AND purpose LIKE 'answered/v%'",
            params![logical],
            |r| r.get(0),
        )?;
        // 3. Any answered decision_gate on any Matter belonging to L (also covers worker-question gates).
        let owner_gate_answered_ms: i64 = {
            let mut stmt = tx.prepare(
                "SELECT g.updated_at
                 FROM decision_gates g
                 JOIN matters m ON m.scope=g.scope AND m.matter_id=g.matter_id
                 WHERE m.scope=?1 AND m.logical_conversation_id=?2 AND g.status='answered'",
            )?;
            let mut max_ms = 0i64;
            for raw in stmt.query_map(params![workspace, logical], |r| r.get::<_, String>(0))? {
                max_ms = max_ms.max(parse_timestamp_ms(&raw?));
            }
            max_ms
        };

        // Prior auto-wake hops on L since the latest owner intervention boundary.
        // `TotalChainLimit` spans L; `ConsecutiveNoProgress` is strictly scoped to `result.matter_id`.
        let mut prior_hops: Vec<PriorAutonomousHop> = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT a.created_at, t.payload_json
                 FROM turn_attempts a
                 JOIN timeline_outbox t
                   ON t.target_logical_conversation_id=a.logical_conversation_id
                  AND t.deterministic_message_id=a.input_ref
                 WHERE a.logical_conversation_id=?1
                   AND a.attempt_kind='foreground'
                   AND a.parent_attempt_id IS NULL
                   AND a.input_id LIKE 'auto-wake:%'
                   AND a.rowid > ?2
                   AND t.entity_kind='input'
                   AND t.purpose='input'
                   AND t.seq > ?3
                 ORDER BY a.rowid ASC",
            )?;
            for row in stmt.query_map(
                params![logical, owner_attempt_rowid, owner_gate_timeline_seq],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )? {
                let (created_at, raw) = row?;
                if owner_gate_answered_ms > 0 && created_at < owner_gate_answered_ms {
                    continue;
                }
                let payload: Value = serde_json::from_str(&raw).unwrap_or_default();
                let source_matter = payload["sourceMatterId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let source_digest = payload["sourceEvidenceDigest"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let source_progress = payload["sourceProgress"].as_bool().unwrap_or(false);
                let source_counts_as_idle = payload["sourceCountsAsIdle"].as_bool().unwrap_or(true);
                let source_progress_reason = payload["sourceProgressReason"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        if source_progress {
                            "ok".to_owned()
                        } else {
                            "no_progress".to_owned()
                        }
                    });
                let source_worktree_fingerprint = payload["sourceWorktreeFingerprint"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let source_verification_status = payload["sourceVerificationStatus"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                prior_hops.push(PriorAutonomousHop {
                    source_matter,
                    source_digest,
                    source_progress,
                    source_counts_as_idle,
                    source_progress_reason,
                    source_worktree_fingerprint,
                    source_verification_status,
                });
            }
        }

        let (delivery_contract,reader):(String,bool)=tx.query_row(
            "SELECT delivery_contract,execution_mode='read_only' FROM matter_runs WHERE scope=?1 AND run_id=?2",
            params![workspace,result.run_id],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let failure_reason_code = extract_failure_reason_code(&result.verification_json);
        let worktree_fingerprint = extract_worktree_fingerprint(&result.verification_json);
        let interrupted_reason = classify_non_idle_interruption(
            &result.execution_outcome,
            &result.verification_status,
            failure_reason_code.as_deref(),
        )
        .filter(|reason| {
            !(*reason == "engine_interrupted"
                && (reader
                    || matches!(
                        failure_reason_code.as_deref(),
                        Some("owner_reconciled" | "clean_checkout")
                    )))
        })
        .map(str::to_owned);

        let chain_total = prior_hops.len() as u32;
        let matter_prior_idle_reasons: Vec<String> = prior_hops
            .iter()
            .rev()
            .filter(|h| h.source_matter == result.matter_id && h.source_counts_as_idle)
            .take_while(|h| !h.source_progress)
            .map(|h| h.source_progress_reason.clone())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let trailing_idle = matter_prior_idle_reasons.len() as u32;
        let last_matter_hop = prior_hops
            .iter()
            .rev()
            .find(|h| h.source_matter == result.matter_id);
        let repeated_identical = last_matter_hop.is_some_and(|prev| {
            let digest_same =
                !result.evidence_digest.is_empty() && prev.source_digest == result.evidence_digest;
            if delivery_contract == "research_report" {
                digest_same
            } else {
                let worktree_same = prev.source_worktree_fingerprint == worktree_fingerprint;
                let verification_same = prev.source_verification_status.is_empty()
                    || prev.source_verification_status == result.verification_status;
                digest_same && worktree_same && verification_same
            }
        });

        let (current_progress, counts_as_idle, progress_reason) =
            if let Some(reason) = interrupted_reason.as_deref() {
                (false, false, reason.to_owned())
            } else if result.execution_outcome != "completed" {
                (false, true, "execution_failed".to_owned())
            } else if matches!(result.verification_status.as_str(), "blocked" | "rejected") {
                (false, true, "verification_rejected".to_owned())
            } else if has_no_progress_attention_flag(&result.verification_json) {
                (false, true, "zero_tool_execution".to_owned())
            } else if repeated_identical {
                (false, true, "repeated_identical_result".to_owned())
            } else {
                (true, true, "ok".to_owned())
            };
        let effective_idle = if current_progress {
            0
        } else if counts_as_idle {
            trailing_idle.saturating_add(1)
        } else {
            trailing_idle
        };

        let (matter_retry_idle, matter_retry_total): (u32, u32) = tx
            .query_row(
                "SELECT retry_idle, retry_total FROM matters WHERE scope=?1 AND matter_id=?2",
                params![workspace, result.matter_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?.max(0) as u32,
                        r.get::<_, i64>(1)?.max(0) as u32,
                    ))
                },
            )
            .optional()?
            .unwrap_or((0, 0));

        let breaker_reason = if interrupted_reason.is_some() {
            None
        } else if effective_idle >= AUTONOMOUS_IDLE_LIMIT
            || matter_retry_idle >= AUTONOMOUS_IDLE_LIMIT
        {
            Some(AutonomousBreakerReason::ConsecutiveNoProgress)
        } else if chain_total >= AUTONOMOUS_TOTAL_LIMIT
            || matter_retry_total >= AUTONOMOUS_TOTAL_LIMIT
        {
            Some(AutonomousBreakerReason::TotalChainLimit)
        } else {
            None
        };

        let other_active_count: usize = tx.query_row(
            "SELECT count(*)
             FROM matters m
             WHERE m.scope=?1
               AND m.owner_bot_id=?2
               AND m.logical_conversation_id=?3
               AND m.matter_id<>?4
               AND m.status IN ('pending','in_progress','waiting')
               AND EXISTS(
                 SELECT 1 FROM matter_runs r
                 WHERE r.matter_id=m.matter_id
                   AND r.state IN ('reserved','running','waiting','stopping')
               )",
            params![workspace, bot, logical, result.matter_id],
            |r| r.get::<_, i64>(0),
        )? as usize;

        let other_active_matters: Vec<ActiveSiblingMatter> = {
            let mut stmt = tx.prepare(
                "SELECT m.matter_id, m.number, m.status, coalesce(v.title, m.brief_json->>'title', '')
                 FROM matters m
                 LEFT JOIN matter_view_meta v USING(matter_id)
                 WHERE m.scope=?1
                   AND m.owner_bot_id=?2
                   AND m.logical_conversation_id=?3
                   AND m.matter_id<>?4
                   AND m.status IN ('pending','in_progress','waiting')
                   AND EXISTS(
                     SELECT 1 FROM matter_runs r
                     WHERE r.matter_id=m.matter_id
                       AND r.state IN ('reserved','running','waiting','stopping')
                   )
                 ORDER BY m.changed_at DESC, m.number DESC
                 LIMIT 8",
            )?;
            stmt.query_map(params![workspace, bot, logical, result.matter_id], |r| {
                Ok(ActiveSiblingMatter {
                    matter_id: r.get(0)?,
                    number: r.get(1)?,
                    status: r.get(2)?,
                    title: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };

        Ok(AutonomousChainState {
            chain_total,
            trailing_idle,
            current_progress,
            counts_as_idle,
            progress_reason,
            interrupted_reason,
            worktree_fingerprint,
            matter_prior_idle_reasons,
            effective_idle,
            matter_retry_idle,
            matter_retry_total,
            breaker_reason,
            other_active_count,
            other_active_matters,
        })
    }

    /// Single-transaction atomic bridge from a leased `settled` mailbox item to an
    /// admitted `autonomous_wake` foreground input on `L` (with `task = None`).
    pub fn handoff_settled_to_autonomous_wake(
        &mut self,
        op: Operation,
        req: AutonomousWakeHandoff<'_>,
    ) -> Result<String> {
        if req.lease.owner != op.fence.owner {
            return Err(Error::Fenced);
        }
        if req.input_id.trim().is_empty()
            || req.prompt_text.trim().is_empty()
            || req.prompt_text.len() > 200_000
            || req.admission.bot != req.bot
        {
            return Err(Error::Invalid);
        }
        let args = json!([
            req.bot,
            req.logical,
            req.run,
            req.lease,
            req.result_id,
            req.result_version,
            req.input_id,
            req.evidence_digest,
            req.source_progress,
            req.progress_reason,
            req.counts_as_idle,
            req.worktree_fingerprint,
            req.verification_status
        ]);
        self.write_tx(
            op,
            "autonomous_wake_handoff",
            Some(req.run.matter),
            args,
            |db| {
                let f = op.fence;
                if req.run.check(db, f.workspace)? != "settled" {
                    return Err(Error::Conflict);
                }
                // Re-verify all hard safety fences inside the atomic writer tx.
                if !db
                    .prepare(
                        "SELECT 1 FROM logical_conversations c
                         JOIN matters m
                           ON m.scope=c.workspace_id
                          AND m.owner_bot_id=c.bot_id
                          AND m.logical_conversation_id=c.logical_conversation_id
                         WHERE c.workspace_id=?1 AND c.bot_id=?2 AND c.logical_conversation_id=?3
                           AND m.matter_id=?4 AND m.status!='cancelled'
                           AND coalesce((SELECT max(generation) FROM foreground_boundaries b
                                         WHERE b.logical_conversation_id=c.logical_conversation_id),0)=?5
                           AND NOT EXISTS(SELECT 1 FROM decision_gates g WHERE g.scope=?1 AND g.matter_id=?4 AND g.status='open')
                           AND NOT EXISTS(SELECT 1 FROM matter_runs er WHERE er.scope=?1 AND er.matter_id=?4 AND er.state='effect_unknown')
                           AND NOT EXISTS(SELECT 1 FROM turn_attempts ta WHERE ta.logical_conversation_id=?3 AND ta.state='effect_unknown')",
                    )?
                    .exists(params![
                        f.workspace,
                        req.bot,
                        req.logical,
                        req.run.matter,
                        req.admission.generation
                    ])?
                {
                    return Err(Error::Fenced);
                }

                // 1. ADR 176 Two-Phase ParentWake (INV-18): keep `worker_mailbox` LEASED
                //    (extending lease to cover the wake attempt) and keep `matter_results`
                //    in `running` until the wake turn actually commits its reply or valid
                //    `NO_REPLY` quiet settlement! Never prematurely ack before wake runs!
                let extended_until = f.now.saturating_add(180_000);
                one(db.execute(
                    "UPDATE worker_mailbox
                     SET lease_until=?1, version=version+1
                     WHERE run_id=?2 AND epoch=?3 AND seq=?4 AND kind='settled'
                       AND state='leased' AND lease_owner=?5 AND lease_generation=?6 AND version=?7",
                    params![
                        extended_until,
                        req.run.run,
                        req.run.epoch,
                        req.lease.seq,
                        req.lease.owner,
                        req.lease.generation,
                        req.lease.version,
                    ],
                )?)?;

                // 2. Idempotently enqueue the internal autonomous_wake input on L (task = None).
                if let Some(existing) = db
                    .query_row(
                        "SELECT attempt_id FROM turn_attempts
                         WHERE logical_conversation_id=?1 AND input_id=?2 AND parent_attempt_id IS NULL",
                        params![req.logical, req.input_id],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?
                {
                    return Ok(existing);
                }
                let at = crate::lease::stamp(f.now).map_err(|_| Error::Invalid)?;
                let mut body = json!({
                    "input": req.input_id,
                    "text": req.prompt_text,
                    "createdAt": at,
                    "surface": "autonomous_wake",
                    "sourceMatterId": req.run.matter,
                    "sourceRunId": req.run.run,
                    "sourceMailboxRunId": req.run.run,
                    "sourceMailboxEpoch": req.run.epoch,
                    "sourceMailboxSeq": req.lease.seq,
                    "sourceLeaseGeneration": req.lease.generation,
                    "sourceResultId": req.result_id,
                    "sourceEvidenceDigest": req.evidence_digest,
                    "sourceProgress": req.source_progress,
                    "sourceProgressReason": req.progress_reason,
                    "sourceCountsAsIdle": req.counts_as_idle,
                    "sourceVerificationStatus": req.verification_status,
                });
                if let Some(fp) = req.worktree_fingerprint.filter(|s| !s.is_empty()) {
                    body["sourceWorktreeFingerprint"] = json!(fp);
                }
                let entity = hash(json!([req.logical, req.input_id]).to_string().as_bytes());
                let message = v10_timeline::enqueue(
                    db,
                    f,
                    req.logical,
                    "input",
                    &entity,
                    "input",
                    &body,
                )?;
                let attempt = id();
                let attempt_key = hash(
                    json!(["autonomous_wake", f.workspace, req.logical, req.input_id])
                        .to_string()
                        .as_bytes(),
                );
                db.execute(
                    "INSERT INTO turn_attempts(
                       attempt_id,logical_conversation_id,input_id,input_ref,idempotency_key,fingerprint,state,created_at,updated_at
                     ) VALUES(?,?,?,?,?,?,'queued',?,?)",
                    params![
                        attempt,
                        req.logical,
                        req.input_id,
                        message,
                        attempt_key,
                        hash(req.prompt_text.as_bytes()),
                        f.now,
                        f.now
                    ],
                )?;
                attempts::save_admission(db, &attempt, Some(req.admission))?;
                Ok(attempt)
            },
        )
    }

    /// Single-transaction atomic circuit-breaker halt: opens an idempotent
    /// `autonomous_chain_limit` Decision Gate, switches Matter to `waiting`,
    /// enqueues the gate card + honest pause summary, acks `settled` mail, and
    /// marks `matter_results` as `completed`.
    pub fn trip_autonomous_chain_breaker(
        &mut self,
        op: Operation,
        req: AutonomousBreakerTrip<'_>,
    ) -> Result<String> {
        if req.lease.owner != op.fence.owner {
            return Err(Error::Fenced);
        }
        if req.summary.trim().is_empty() || req.summary.len() > 200_000 {
            return Err(Error::Invalid);
        }
        let args = json!([
            req.bot,
            req.logical,
            req.run,
            req.lease,
            req.result_id,
            req.result_version,
            req.reason,
            req.summary
        ]);
        self.write_tx(
            op,
            "autonomous_chain_breaker",
            Some(req.run.matter),
            args,
            |db| {
                let f = op.fence;
                if req.run.check(db, f.workspace)? != "settled" {
                    return Err(Error::Conflict);
                }
                let at = crate::lease::stamp(f.now).map_err(|_| Error::Invalid)?;

                // 1. Open idempotent Decision Gate if no open gate exists and Matter is not cancelled.
                let (status, revision): (String, i64) = db
                    .query_row(
                        "SELECT status, revision FROM matters
                         WHERE scope=?1 AND owner_bot_id=?2 AND logical_conversation_id=?3 AND matter_id=?4",
                        params![f.workspace, req.bot, req.logical, req.run.matter],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?
                    .ok_or(Error::Conflict)?;
                if status == "cancelled" {
                    return Err(Error::Conflict);
                }
                let existing_gate: Option<String> = db
                    .query_row(
                        "SELECT gate_id FROM decision_gates WHERE scope=?1 AND matter_id=?2 AND status='open'",
                        params![f.workspace, req.run.matter],
                        |r| r.get(0),
                    )
                    .optional()?;
                let gate_id = if let Some(existing) = existing_gate {
                    existing
                } else {
                    let gate = id();
                    let new_revision = revision + 1;
                    let waiting_json = json!({
                        "reason": "autonomous_chain_limit",
                        "gateId": gate,
                        "resultId": req.result_id,
                        "source": {
                            "kind": "user_decision",
                            "ref": gate,
                        }
                    })
                    .to_string();
                    one(db.execute(
                        "UPDATE matters
                         SET status='waiting',
                             waiting_json=?1,
                             revision=?2,
                             activity_seq=activity_seq+1,
                             changed_at=?3,
                             brief_json=json_set(
                               brief_json,
                               '$.status','waiting',
                               '$.revision',?2,
                               '$.waiting',json(?1),
                               '$.needsYou',json('true'),
                               '$.openGateId',?4,
                               '$.lastEffectiveChangeAt',?5
                             )
                         WHERE scope=?6 AND owner_bot_id=?7 AND logical_conversation_id=?8
                           AND matter_id=?9 AND revision=?10",
                        params![
                            waiting_json,
                            new_revision,
                            f.now,
                            gate,
                            at,
                            f.workspace,
                            req.bot,
                            req.logical,
                            req.run.matter,
                            revision
                        ],
                    )?)?;
                    let context_md = breaker_context_md(req.reason);
                    let questions = breaker_questions(req.reason);
                    db.execute(
                        "INSERT INTO decision_gates(
                           gate_id,scope,matter_id,expected_matter_version,context_md,questions_json,
                           status,answers_json,created_by_run_id,created_at,updated_at,version
                         ) VALUES(?1,?2,?3,?4,?5,?6,'open',NULL,NULL,?7,?7,1)",
                        params![
                            gate,
                            f.workspace,
                            req.run.matter,
                            new_revision,
                            context_md,
                            questions.to_string(),
                            at
                        ],
                    )?;
                    let activity_id = id();
                    let prompt = questions[0]["prompt"].as_str().unwrap_or_default();
                    db.execute(
                        "INSERT INTO matter_activities(
                           activity_id,matter_id,seq,kind,actor_kind,body,payload_json,operation_id,created_at,projection_kind
                         ) SELECT ?1,matter_id,activity_seq,'decision_asked','host',?2,?3,?4,?5,NULL
                           FROM matters WHERE matter_id=?6",
                        params![
                            activity_id,
                            prompt,
                            json!({"gateId": gate, "reason": "autonomous_chain_limit"}).to_string(),
                            format!("breaker-gate:{gate}"),
                            at,
                            req.run.matter
                        ],
                    )?;
                    let card_payload = json!({
                        "matterId": req.run.matter,
                        "activityId": activity_id,
                        "kind": "decision_gate",
                        "card": {
                            "gateId": gate,
                            "contextMd": context_md,
                            "createdAt": at
                        },
                        "createdAt": at
                    });
                    v10_timeline::enqueue(
                        db,
                        f,
                        req.logical,
                        "decision_gate",
                        &activity_id,
                        "card",
                        &card_payload,
                    )?;
                    gate
                };

                // 2. Ack `settled` mailbox and finalize `matter_results` with honest explanation.
                req.run.ack(db, f.now, req.lease, "settled")?;
                let reply = v10_timeline::enqueue(
                    db,
                    f,
                    req.logical,
                    "result",
                    req.result_id,
                    "reply",
                    &json!({"summary": req.summary, "createdAt": at}),
                )?;
                one(db.execute(
                    "UPDATE matter_results
                     SET finalization_status='completed',
                         finalization_reply_message_id=?1,
                         finalization_summary=?2,
                         finalization_error_json=NULL,
                         needs_user_action_kind=NULL,
                         needs_user_action_json=NULL,
                         timeline_delivery_status='pending',
                         version=version+1
                     WHERE workspace_id=?3 AND result_id=?4 AND run_id=?5
                       AND version=?6 AND finalization_status='running'",
                    params![
                        reply,
                        req.summary,
                        f.workspace,
                        req.result_id,
                        req.run.run,
                        req.result_version
                    ],
                )?)?;
                Ok(gate_id)
            },
        )
    }

    /// Cleanly settle a quiet (`NO_REPLY`) `autonomous_wake` foreground attempt
    /// as `answered` without emitting any visible chat bubble. Strictly fenced
    /// to `surface = 'autonomous_wake'`, zero pending artifacts/approvals,
    /// closed execution state (if opened), and persisted private `agent_turn`.
    pub fn finish_quiet_autonomous_turn(&mut self, c: ForegroundExecution) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        c.check(&tx, false)?;
        let is_autonomous_wake = tx
            .prepare(
                "SELECT 1 FROM turn_attempts a
                 JOIN timeline_outbox t
                   ON t.deterministic_message_id=a.input_ref
                  AND t.target_logical_conversation_id=a.logical_conversation_id
                 WHERE a.attempt_id=?1 AND a.attempt_kind='foreground'
                   AND t.entity_kind='input' AND t.purpose='input'
                   AND t.payload_json->>'surface'='autonomous_wake'",
            )?
            .exists([c.attempt])?;
        if !is_autonomous_wake {
            return Err(Error::Fenced);
        }
        let has_unresolved = tx
            .prepare(
                "SELECT 1 FROM foreground_artifacts WHERE attempt_id=?1 AND turn_id=?2 AND commit_state IN ('pending','pending_revoked')
                 UNION ALL SELECT 1 FROM foreground_approvals WHERE attempt_id=?1 AND phase!='closed'
                 UNION ALL SELECT 1 FROM external_protocol_approvals WHERE attempt_id=?1 AND phase!='closed'
                 UNION ALL SELECT 1 FROM secondary_read_approvals WHERE attempt_id=?1 AND phase!='closed'",
            )?
            .exists(params![c.attempt, c.turn])?;
        if has_unresolved {
            return Err(Error::Fenced);
        }
        if foreground_state::state(&tx, c)?.is_some() && !foreground_state::stopped(&tx, c)? {
            return Err(Error::Fenced);
        }
        let has_private_turn = tx
            .prepare(
                "SELECT 1 FROM foreground_execution_records
                 WHERE logical_conversation_id=?1 AND generation=?2 AND attempt_id=?3
                   AND turn_id=?4 AND record_id=?4 AND record_json IS NOT NULL
                   AND record_json->>'kind'='agent_turn'",
            )?
            .exists(params![c.logical, c.generation, c.attempt, c.turn])?;
        if !has_private_turn {
            return Err(Error::Fenced);
        }
        one(tx.execute(
            "UPDATE turn_attempts
             SET state='answered',
                 version=version+1,
                 updated_at=?1,
                 lease_owner=NULL,
                 lease_until=NULL
             WHERE attempt_id=?2 AND state='running' AND timeline_message_id IS NULL
               AND lease_generation=?3 AND model_turn_id=?4",
            params![c.fence.now, c.attempt, c.lease_generation, c.turn],
        )?)?;
        // Phase B2 (ADR 176 INV-18): ack the leased `settled` mailbox row and
        // finalize `matter_results` as `no_reply` atomically with quiet settlement.
        if let Some(raw_input) = tx
            .query_row(
                "SELECT t.payload_json FROM turn_attempts a
                 JOIN timeline_outbox t
                   ON t.deterministic_message_id=a.input_ref
                  AND t.target_logical_conversation_id=a.logical_conversation_id
                 WHERE a.attempt_id=?1 AND t.entity_kind='input' AND t.purpose='input'",
                [c.attempt],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            && let Ok(payload) = serde_json::from_str::<Value>(&raw_input)
        {
            if let (Some(run_id), Some(epoch), Some(seq)) = (
                payload["sourceMailboxRunId"].as_str(),
                payload["sourceMailboxEpoch"].as_i64(),
                payload["sourceMailboxSeq"].as_i64(),
            ) {
                tx.execute(
                    "UPDATE worker_mailbox
                     SET state='acked', ack_at=?1, lease_owner=NULL, lease_until=NULL, version=version+1
                     WHERE run_id=?2 AND epoch=?3 AND seq=?4 AND kind='settled'
                       AND state IN ('leased','pending')",
                    params![c.fence.now, run_id, epoch, seq],
                )?;
            }
            if let Some(res_id) = payload["sourceResultId"].as_str() {
                tx.execute(
                    "UPDATE matter_results
                     SET finalization_status='no_reply',
                         timeline_delivery_status='none',
                         version=version+1
                     WHERE workspace_id=?1 AND result_id=?2 AND finalization_status='running'",
                    params![c.fence.workspace, res_id],
                )?;
            }
        }
        c.fence.advance(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Phase B2b: when a built-in `autonomous_wake` dispatches a follow-up child
    /// worker (`AwaitingChildren`), atomically ack its leased `settled` mailbox
    /// and record `no_reply` so the wake does not replay.
    pub fn ack_autonomous_wake_after_delegation(
        &mut self,
        f: Fence,
        logical: &str,
        attempt_id: &str,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        if let Some(raw_input) = tx
            .query_row(
                "SELECT t.payload_json FROM turn_attempts a
                 JOIN timeline_outbox t
                   ON t.deterministic_message_id=a.input_ref
                  AND t.target_logical_conversation_id=a.logical_conversation_id
                 WHERE a.logical_conversation_id=?1 AND a.attempt_id=?2
                   AND t.entity_kind='input' AND t.purpose='input'
                   AND t.payload_json->>'surface'='autonomous_wake'",
                params![logical, attempt_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            && let Ok(payload) = serde_json::from_str::<Value>(&raw_input)
        {
            if let (Some(run_id), Some(epoch), Some(seq)) = (
                payload["sourceMailboxRunId"].as_str(),
                payload["sourceMailboxEpoch"].as_i64(),
                payload["sourceMailboxSeq"].as_i64(),
            ) {
                tx.execute(
                    "UPDATE worker_mailbox
                     SET state='acked', ack_at=?1, lease_owner=NULL, lease_until=NULL, version=version+1
                     WHERE run_id=?2 AND epoch=?3 AND seq=?4 AND kind='settled'
                       AND state IN ('leased','pending')",
                    params![f.now, run_id, epoch, seq],
                )?;
            }
            if let Some(res_id) = payload["sourceResultId"].as_str() {
                tx.execute(
                    "UPDATE matter_results
                     SET finalization_status='no_reply',
                         timeline_delivery_status='none',
                         version=version+1
                     WHERE workspace_id=?1 AND result_id=?2 AND finalization_status='running'",
                    params![f.workspace, res_id],
                )?;
            }
            f.advance(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Phase B3 (ADR 176 INV-18): recover a failed/stopped/fenced `autonomous_wake`
    /// attempt so a worker settlement NEVER silently evaporates.
    /// - If `worker_mailbox.attempts < 3`: releases lease back to `pending` with
    ///   bounded backoff (`5s * attempts`) and resets `matter_results.finalization_status='pending'`.
    /// - If `worker_mailbox.attempts >= 3`: atomically acks `worker_mailbox` and
    ///   writes a deterministic MainChat fallback review message (`finalization_status='completed'`).
    pub fn reconcile_failed_autonomous_wake(
        &mut self,
        f: Fence,
        logical: &str,
        attempt_id: &str,
        error_code: &str,
    ) -> Result<AutonomousWakeRecoveryOutcome> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let Some(raw_input) = tx
            .query_row(
                "SELECT t.payload_json FROM turn_attempts a
                 JOIN timeline_outbox t
                   ON t.deterministic_message_id=a.input_ref
                  AND t.target_logical_conversation_id=a.logical_conversation_id
                 WHERE a.logical_conversation_id=?1 AND a.attempt_id=?2
                   AND t.entity_kind='input' AND t.purpose='input'
                   AND t.payload_json->>'surface'='autonomous_wake'",
                params![logical, attempt_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        else {
            tx.commit()?;
            return Ok(AutonomousWakeRecoveryOutcome::AlreadySettled);
        };
        let payload: Value = serde_json::from_str(&raw_input).unwrap_or_default();
        let (Some(run_id), Some(epoch), Some(seq)) = (
            payload["sourceMailboxRunId"].as_str(),
            payload["sourceMailboxEpoch"].as_i64(),
            payload["sourceMailboxSeq"].as_i64(),
        ) else {
            tx.commit()?;
            return Ok(AutonomousWakeRecoveryOutcome::AlreadySettled);
        };
        let mail_row: Option<(String, i64)> = tx
            .query_row(
                "SELECT state, attempts FROM worker_mailbox
                 WHERE run_id=?1 AND epoch=?2 AND seq=?3 AND kind='settled'",
                params![run_id, epoch, seq],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((mail_state, attempts)) = mail_row else {
            tx.commit()?;
            return Ok(AutonomousWakeRecoveryOutcome::AlreadySettled);
        };
        if mail_state == "acked" {
            tx.commit()?;
            return Ok(AutonomousWakeRecoveryOutcome::AlreadySettled);
        }
        let res_id = payload["sourceResultId"].as_str();
        let matter_id = payload["sourceMatterId"].as_str().unwrap_or("");
        if attempts < 3 {
            let backoff_ms = 5_000_i64.saturating_mul(attempts.max(1));
            let next_due = f.now.saturating_add(backoff_ms);
            tx.execute(
                "UPDATE worker_mailbox
                 SET state='pending', lease_owner=NULL, lease_until=NULL,
                     next_due_at=?1, version=version+1
                 WHERE run_id=?2 AND epoch=?3 AND seq=?4 AND kind='settled' AND state!='acked'",
                params![next_due, run_id, epoch, seq],
            )?;
            if let Some(rid) = res_id {
                tx.execute(
                    "UPDATE matter_results
                     SET finalization_status='pending', version=version+1
                     WHERE workspace_id=?1 AND result_id=?2 AND finalization_status='running'",
                    params![f.workspace, rid],
                )?;
            }
            f.advance(&tx)?;
            tx.commit()?;
            return Ok(AutonomousWakeRecoveryOutcome::ReleasedForRetry {
                next_due_at: next_due,
                attempts,
            });
        }

        // Bounded retries exhausted -> atomically ack mailbox & emit deterministic
        // MainChat fallback review card so completion is guaranteed visible to owner.
        tx.execute(
            "UPDATE worker_mailbox
             SET state='acked', ack_at=?1, lease_owner=NULL, lease_until=NULL, version=version+1
             WHERE run_id=?2 AND epoch=?3 AND seq=?4 AND kind='settled' AND state!='acked'",
            params![f.now, run_id, epoch, seq],
        )?;
        let (number, title): (i64, String) = tx
            .query_row(
                "SELECT m.number, coalesce(v.title, m.brief_json->>'title', '')
                 FROM matters m
                 LEFT JOIN matter_view_meta v USING(matter_id)
                 WHERE m.scope=?1 AND m.matter_id=?2",
                params![f.workspace, matter_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or((0, String::new()));
        let label = if number > 0 {
            if title.trim().is_empty() {
                format!("任务 #{number}")
            } else {
                format!("任务 #{number}「{}」", title.trim())
            }
        } else {
            "子任务".to_owned()
        };
        let summary = format!(
            "{label}已完成并结算，但自动验收唤醒未能完成（{error_code}）。请在右侧任务书详情查看结果与改动。"
        );
        let at = crate::lease::stamp(f.now).map_err(|_| Error::Invalid)?;
        let body = json!({
            "kind": "agent_reply",
            "text": summary,
            "createdAt": at,
            "matterId": matter_id,
            "runId": run_id,
            "fallbackReviewCard": true,
            "errorCode": error_code,
        });
        let entity = hash(
            json!([
                "autonomous_wake_fallback",
                f.workspace,
                matter_id,
                run_id,
                seq
            ])
            .to_string()
            .as_bytes(),
        );
        let msg_id = v10_timeline::enqueue(
            &tx,
            f,
            logical,
            "finalization",
            &entity,
            "finalization",
            &body,
        )?;
        if let Some(rid) = res_id {
            tx.execute(
                "UPDATE matter_results
                 SET finalization_status='completed',
                     finalization_reply_message_id=?1,
                     finalization_summary=?2,
                     timeline_delivery_status='pending',
                     version=version+1
                 WHERE workspace_id=?3 AND result_id=?4
                   AND finalization_status IN ('running','pending','no_reply')",
                params![msg_id, summary, f.workspace, rid],
            )?;
        }
        f.advance(&tx)?;
        tx.commit()?;
        Ok(AutonomousWakeRecoveryOutcome::EmittedFallbackCard { message_id: msg_id })
    }

    /// Check whether a gate was created by the host autonomous chain circuit breaker.
    /// Identifies breaker gates structurally without schema changes while staying
    /// compatible with historical rows that stored `'autonomous_chain_limit'` in `context_md`.
    pub fn is_autonomous_chain_limit_gate(&self, workspace: &str, gate_id: &str) -> Result<bool> {
        let matched: bool = self.db.query_row(
            "SELECT EXISTS(
               SELECT 1 FROM decision_gates
               WHERE scope=?1 AND gate_id=?2
                 AND (
                   json_extract(questions_json, '$[0].questionId')='autonomous_chain_continue'
                   OR context_md='autonomous_chain_limit'
                 )
             ) OR EXISTS(
               SELECT 1 FROM matter_activities a
               JOIN matters m ON m.matter_id=a.matter_id
               WHERE m.scope=?1
                 AND a.payload_json->>'gateId'=?2
                 AND a.payload_json->>'reason'='autonomous_chain_limit'
             ) OR EXISTS(
               SELECT 1 FROM matters
               WHERE scope=?1
                 AND waiting_json->>'gateId'=?2
                 AND waiting_json->>'reason'='autonomous_chain_limit'
             )",
            params![workspace, gate_id],
            |r| r.get(0),
        )?;
        Ok(matched)
    }

    /// Return the subset of `refs` that resolve to hidden internal wake inputs
    /// (`entity_kind = 'input'` with `surface IN ('decision_gate', 'autonomous_wake')`)
    /// so public conversation projections can strip dangling reply anchors without
    /// altering SQLite audit lineage.
    pub fn hidden_internal_input_refs(
        &self,
        logical: &str,
        refs: &[String],
    ) -> Result<std::collections::HashSet<String>> {
        query_hidden_internal_input_refs(&self.db, logical, refs)
    }

    /// Idempotently enqueue an unscoped `surface = "decision_gate"` wake on `L`
    /// after the owner answers an `autonomous_chain_limit` breaker gate, so Main Bot
    /// regains full `L` history and can either dispatch the next Matter or hand off
    /// the prior Matter without `MATTER_TARGET_FROZEN`.
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_autonomous_gate_resume(
        &mut self,
        op: Operation,
        bot: &str,
        logical: &str,
        matter_id: &str,
        input_id: &str,
        text: &str,
        admission: &InputAdmission,
    ) -> Result<String> {
        if input_id.trim().is_empty()
            || text.trim().is_empty()
            || text.len() > 200_000
            || admission.bot != bot
        {
            return Err(Error::Invalid);
        }
        let args = json!([bot, logical, matter_id, input_id]);
        self.write_tx(
            op,
            "autonomous_gate_resume",
            Some(matter_id),
            args,
            |db| {
                let f = op.fence;
                if !db
                    .prepare(
                        "SELECT 1 FROM logical_conversations c
                         WHERE c.workspace_id=?1 AND c.bot_id=?2 AND c.logical_conversation_id=?3
                           AND coalesce((SELECT max(generation) FROM foreground_boundaries b
                                         WHERE b.logical_conversation_id=c.logical_conversation_id),0)=?4
                           AND NOT EXISTS(SELECT 1 FROM matter_runs er WHERE er.scope=?1 AND er.matter_id=?5 AND er.state='effect_unknown')
                           AND NOT EXISTS(SELECT 1 FROM turn_attempts ta WHERE ta.logical_conversation_id=?3 AND ta.state='effect_unknown')",
                    )?
                    .exists(params![f.workspace, bot, logical, admission.generation, matter_id])?
                {
                    return Err(Error::Fenced);
                }
                if let Some(existing) = db
                    .query_row(
                        "SELECT attempt_id FROM turn_attempts
                         WHERE logical_conversation_id=?1 AND input_id=?2 AND parent_attempt_id IS NULL",
                        params![logical, input_id],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?
                {
                    return Ok(existing);
                }
                let at = crate::lease::stamp(f.now).map_err(|_| Error::Invalid)?;
                let body = json!({
                    "input": input_id,
                    "text": text,
                    "createdAt": at,
                    "surface": "decision_gate",
                    "sourceMatterId": matter_id,
                });
                let entity = hash(json!([logical, input_id]).to_string().as_bytes());
                let message = v10_timeline::enqueue(
                    db,
                    f,
                    logical,
                    "input",
                    &entity,
                    "input",
                    &body,
                )?;
                let attempt = id();
                let attempt_key = hash(
                    json!(["autonomous_gate_resume", f.workspace, logical, input_id])
                        .to_string()
                        .as_bytes(),
                );
                db.execute(
                    "INSERT INTO turn_attempts(
                       attempt_id,logical_conversation_id,input_id,input_ref,idempotency_key,fingerprint,state,created_at,updated_at
                     ) VALUES(?,?,?,?,?,?,'queued',?,?)",
                    params![
                        attempt,
                        logical,
                        input_id,
                        message,
                        attempt_key,
                        hash(text.as_bytes()),
                        f.now,
                        f.now
                    ],
                )?;
                attempts::save_admission(db, &attempt, Some(admission))?;
                Ok(attempt)
            },
        )
    }

    /// Idempotently back-link a visible `autonomous_wake` final reply onto its
    /// originating `matter_results` row without writing a second timeline message.
    pub fn link_autonomous_finalization_reply(
        &mut self,
        f: Fence,
        logical: &str,
        attempt_id: &str,
        source_result_id: &str,
    ) -> Result<bool> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let row: Option<(String, String, Option<String>)> = tx
            .query_row(
                "SELECT a.timeline_message_id, t.state, t.payload_json->>'text'
                 FROM turn_attempts a
                 JOIN timeline_outbox t
                   ON t.deterministic_message_id=a.timeline_message_id
                  AND t.target_logical_conversation_id=a.logical_conversation_id
                 WHERE a.logical_conversation_id=?1
                   AND a.attempt_id=?2
                   AND a.state='answered'
                   AND a.timeline_message_id IS NOT NULL
                   AND t.entity_kind='attempt'
                   AND t.purpose='answer'",
                params![logical, attempt_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((message_id, outbox_state, reply_text)) = row else {
            tx.commit()?;
            return Ok(false);
        };
        let summary_owned = reply_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| clip_utf8_bytes(s, MAX_LINKED_SUMMARY_BYTES).to_owned());
        let (delivery_status, timeline_message_id) = match outbox_state.as_str() {
            "acked" => ("acked", Some(message_id.as_str())),
            "dead_letter" => ("dead_letter", None),
            _ => ("pending", None),
        };
        let changed = tx.execute(
            "UPDATE matter_results
             SET finalization_status='completed',
                 finalization_reply_message_id=?1,
                 finalization_summary=?2,
                 timeline_delivery_status=?3,
                 timeline_message_id=?4,
                 version=version+1
             WHERE workspace_id=?5
               AND result_id=?6
               AND finalization_status IN ('running','no_reply')",
            params![
                message_id,
                summary_owned,
                delivery_status,
                timeline_message_id,
                f.workspace,
                source_result_id
            ],
        )?;
        // Phase B1 (ADR 176 INV-18): ack the leased `settled` mailbox row atomically
        // with the committed visible acceptance reply.
        if let Some(raw_input) = tx
            .query_row(
                "SELECT t.payload_json FROM turn_attempts a
                 JOIN timeline_outbox t
                   ON t.deterministic_message_id=a.input_ref
                  AND t.target_logical_conversation_id=a.logical_conversation_id
                 WHERE a.logical_conversation_id=?1 AND a.attempt_id=?2
                   AND t.entity_kind='input' AND t.purpose='input'",
                params![logical, attempt_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            && let Ok(payload) = serde_json::from_str::<Value>(&raw_input)
            && let (Some(run_id), Some(epoch), Some(seq)) = (
                payload["sourceMailboxRunId"].as_str(),
                payload["sourceMailboxEpoch"].as_i64(),
                payload["sourceMailboxSeq"].as_i64(),
            )
        {
            tx.execute(
                "UPDATE worker_mailbox
                 SET state='acked', ack_at=?1, lease_owner=NULL, lease_until=NULL, version=version+1
                 WHERE run_id=?2 AND epoch=?3 AND seq=?4 AND kind='settled'
                   AND state IN ('leased','pending')",
                params![f.now, run_id, epoch, seq],
            )?;
        }
        if changed > 0 {
            f.advance(&tx)?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }
}

#[cfg(test)]
mod r46_two_phase_mailbox_tests {
    use super::*;

    #[test]
    fn r46_two_phase_mailbox_retry_and_fallback_card_never_evaporates() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_isolated(dir.path()).unwrap();
        let mut now = 1_000_i64;
        let fence = |t: i64| Fence {
            workspace: "ws-r46",
            owner: "host-r46",
            generation: 1,
            now: t,
        };
        let run = Run {
            matter: "m-r46",
            run: "r-r46",
            epoch: 0,
            version: 1,
        };
        let logical = k
            .initialize_workspace(fence(now), 1_000_000, "bot-r46")
            .unwrap();
        k.initialize_run(
            Operation {
                key: "init-run",
                fence: fence(now),
            },
            &logical,
            run,
            "s-r46",
            &json!({"deliveryContract":"code_patch","executionMode":"write","isolation":"worktree"}),
            60_000,
        )
        .unwrap();
        k.settle_run(
            Operation {
                key: "settle-run",
                fence: fence(now),
            },
            run,
            Evidence {
                report_digest: "rep-sha",
                commit: Some("abc1234"),
                evidence_refs: vec!["proof".into()],
                outcome: "completed",
                lease_token: 1,
            },
        )
        .unwrap();

        let admission = InputAdmission {
            bot: "bot-r46".into(),
            generation: 0,
            policy_revision: 1,
            provider_digest: "prov-1".into(),
            locked: peer_protocol::runtime_harness::LockedConversationRuntime {
                kind: peer_protocol::runtime_harness::RuntimeKind::Peer,
                instance_id: "peer-default".into(),
                manifest_id: "peer".into(),
                account_scope_fingerprint: "fp-1".into(),
                locked_at: "2026-12-26T00:00:00Z".into(),
                handoff_origin: None,
            },
            binding: peer_protocol::runtime_harness::RuntimeBinding::default(),
            memory_admission: Value::Null,
            memory_epoch: None,
        };

        // Attempts 1 & 2: handoff keeps mailbox LEASED (never prematurely acked!),
        // and failure releases lease back to `pending` with bounded retry backoff.
        for expected_attempt in 1..=2_i64 {
            now += 60_000;
            let ctx = k
                .claim_task_turn(
                    Operation {
                        key: &format!("claim-{expected_attempt}"),
                        fence: fence(now),
                    },
                    "bot-r46",
                    r#"["r-r46",0,1]"#,
                    now + 30_000,
                )
                .unwrap();
            let claimed_run = ctx.authority.run;
            let mail = ctx.target.expect("settled mail");
            let result = ctx.result.expect("settled result");
            assert_eq!(mail.attempts, expected_attempt);
            let input_id = format!("auto-wake:r-r46:a{expected_attempt}");
            let attempt_id = k
                .handoff_settled_to_autonomous_wake(
                    Operation {
                        key: &format!("handoff-{expected_attempt}"),
                        fence: fence(now),
                    },
                    AutonomousWakeHandoff {
                        bot: "bot-r46",
                        logical: &logical,
                        run: Run {
                            matter: &claimed_run.matter_id,
                            run: &claimed_run.run_id,
                            epoch: claimed_run.epoch,
                            version: claimed_run.version,
                        },
                        lease: Lease {
                            seq: mail.seq,
                            owner: "host-r46",
                            generation: mail.lease_generation,
                            version: mail.version,
                        },
                        result_id: &result.result_id,
                        result_version: result.version,
                        input_id: &input_id,
                        prompt_text: "Review settled worker",
                        evidence_digest: &result.evidence_digest,
                        source_progress: true,
                        progress_reason: "new_commit",
                        counts_as_idle: false,
                        worktree_fingerprint: None,
                        verification_status: &result.verification_status,
                        admission: &admission,
                    },
                )
                .unwrap();

            // INV-18 Phase 1 assertion: mailbox MUST still be `leased` before wake settles!
            let state: String =
                k.db.query_row(
                    "SELECT state FROM worker_mailbox WHERE run_id='r-r46' AND kind='settled'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                state, "leased",
                "attempt {expected_attempt} must keep mailbox leased"
            );

            // Simulate failed wake attempt -> must release back to `pending`, NOT drop!
            let rec = k
                .reconcile_failed_autonomous_wake(
                    fence(now + 100),
                    &logical,
                    &attempt_id,
                    "store_lock_busy",
                )
                .unwrap();
            assert!(
                matches!(
                    rec,
                    AutonomousWakeRecoveryOutcome::ReleasedForRetry { attempts, .. }
                        if attempts == expected_attempt
                ),
                "attempt {expected_attempt} must release for retry, got {rec:?}"
            );
            let state_after: String =
                k.db.query_row(
                    "SELECT state FROM worker_mailbox WHERE run_id='r-r46' AND kind='settled'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(state_after, "pending");
        }

        // Attempt 3: failure exhausts bounded retry budget -> MUST atomically ack
        // mailbox AND emit a deterministic MainChat fallback review card!
        now += 60_000;
        let ctx = k
            .claim_task_turn(
                Operation {
                    key: "claim-3",
                    fence: fence(now),
                },
                "bot-r46",
                r#"["r-r46",0,1]"#,
                now + 30_000,
            )
            .unwrap();
        let claimed_run = ctx.authority.run;
        let mail = ctx.target.expect("settled mail");
        let result = ctx.result.expect("settled result");
        assert_eq!(mail.attempts, 3);
        let attempt_id = k
            .handoff_settled_to_autonomous_wake(
                Operation {
                    key: "handoff-3",
                    fence: fence(now),
                },
                AutonomousWakeHandoff {
                    bot: "bot-r46",
                    logical: &logical,
                    run: Run {
                        matter: &claimed_run.matter_id,
                        run: &claimed_run.run_id,
                        epoch: claimed_run.epoch,
                        version: claimed_run.version,
                    },
                    lease: Lease {
                        seq: mail.seq,
                        owner: "host-r46",
                        generation: mail.lease_generation,
                        version: mail.version,
                    },
                    result_id: &result.result_id,
                    result_version: result.version,
                    input_id: "auto-wake:r-r46:a3",
                    prompt_text: "Review settled worker",
                    evidence_digest: &result.evidence_digest,
                    source_progress: true,
                    progress_reason: "new_commit",
                    counts_as_idle: false,
                    worktree_fingerprint: None,
                    verification_status: &result.verification_status,
                    admission: &admission,
                },
            )
            .unwrap();
        let rec3 = k
            .reconcile_failed_autonomous_wake(
                fence(now + 100),
                &logical,
                &attempt_id,
                "provider_down",
            )
            .unwrap();
        assert!(
            matches!(
                rec3,
                AutonomousWakeRecoveryOutcome::EmittedFallbackCard { .. }
            ),
            "attempt 3 exhaustion must emit deterministic fallback review card, got {rec3:?}"
        );
        let (mail_final, res_final): (String, String) =
            k.db.query_row(
                "SELECT b.state, r.finalization_status
                 FROM worker_mailbox b JOIN matter_results r USING(run_id)
                 WHERE b.run_id='r-r46' AND b.kind='settled'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(mail_final, "acked");
        assert_eq!(res_final, "completed");
    }
}
