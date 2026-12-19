//! Diff and verification Evidence bound to one task commit and generation.
use super::*;
use crate::worktree::DeliverySnapshot;
use peer_store::{ToolArtifactRef, ToolArtifactStore};

const DIFF_CAPABILITY: &str = "local.verify.delivery_diff";

fn time_order(left: &Value, right: &str, strict: bool) -> bool {
    let format = &time::format_description::well_known::Rfc3339;
    let Some(before) = left
        .as_str()
        .and_then(|v| time::OffsetDateTime::parse(v, format).ok())
    else {
        return false;
    };
    time::OffsetDateTime::parse(right, format).is_ok_and(|after| {
        if strict {
            before < after
        } else {
            before <= after
        }
    })
}

impl SessionSupervisor {
    pub(in crate::supervisor) fn observe_delivery_review(
        &self,
        plan: &Value,
    ) -> Option<DeliverySnapshot> {
        if plan["deliveryBinding"]["executionIsolation"] != "worktree"
            || plan["delegationOrigin"]["readOnly"] == true
        {
            return None;
        }
        let handle = self.worktree_handle_from_plan(plan, true).ok()??;
        let repair_tip = plan["handoffRepair"]["targetTip"].as_str();
        if let Some(tip) = repair_tip
            && plan["handoffRepair"]["priorHandoff"]["deliveryMode"] == "isolated_base_worktree"
        {
            let name = plan["handoffRepair"]["priorHandoff"]["targetBranch"].as_str()?;
            if worktree::base_tip(&handle.repository_root, name)?.as_str() != tip {
                return None;
            }
            let mut snapshot = self.worktrees.delivery_snapshot(&handle, None).ok()??;
            snapshot.target_tip = Some(tip.into());
            return Some(snapshot);
        }
        self.worktrees.delivery_snapshot(&handle, repair_tip).ok()?
    }

    pub(in crate::supervisor) fn finish_delivery_review(
        &self,
        plan: &mut Value,
        snapshot: Option<DeliverySnapshot>,
        evidence: &HashSet<String>,
    ) -> Option<String> {
        if plan["deliveryBinding"]["executionIsolation"] != "worktree" {
            return None;
        }
        plan["deliveryReview"] = Value::Null;
        let snapshot = snapshot?;
        if snapshot.task_head == snapshot.base_sha
            || self.observe_delivery_review(plan)? != snapshot
        {
            return None;
        }
        let mut refs = HashSet::new();
        if plan["verificationReport"]["passed"] == true {
            refs.extend(
                plan["verificationReport"]["evidenceRefs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|reference| evidence.contains(*reference)),
            );
        }
        for criterion in plan["criterionResults"].as_array().into_iter().flatten() {
            if criterion["passed"] == true {
                refs.extend(
                    criterion["evidenceRefs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter(|reference| evidence.contains(*reference)),
                );
            }
        }
        let mut refs: Vec<_> = refs.into_iter().map(str::to_owned).collect();
        refs.sort();
        if refs.is_empty() || refs.len() > 1023 {
            return None;
        }
        let handle = self.worktree_handle_from_plan(plan, true).ok()??;
        let diff = self
            .worktrees
            .delivery_diff(&handle, &snapshot.task_head)
            .ok()?;
        let conversation = plan["conversationId"].as_str()?;
        let artifact = ToolArtifactStore::new(&self.data_home)
            .publish_utf8(conversation, &diff, &|| false)
            .ok()?;
        if artifact.sha256 != snapshot.diff_sha256 {
            return None;
        }
        let at = now_iso();
        let call = format!("delivery-diff-{}", uuid::Uuid::new_v4());
        let plan_id = plan["planId"].as_str()?;
        let grant = json!({
            "toolCallId":call, "grantId":format!("grant-{call}"), "granted":true,
            "scope":DIFF_CAPABILITY, "duration":"once", "decidedAt":at,
        });
        let result = json!({
            "toolCallId":call, "capabilityId":DIFF_CAPABILITY, "completedAt":at, "status":"success",
            "outputPreview":{"kind":"json","taskHead":snapshot.task_head,"baseSha":snapshot.base_sha},
            "evidence":{
                "toolCallId":call, "evidenceId":format!("ev-{call}"),
                "summary":"Host recorded the Git diff for the verified task commit.",
                "artifactRefs":[],
            }
        });
        let observed = (HostToolEvidence {
            conversation_id: conversation,
            plan_id: Some(plan_id),
            stream_id: Some("host-verifier"),
            tool_name: "host_verify_delivery_diff",
            capability_id: DIFF_CAPABILITY,
            tool_call_id: &call,
            grant: &grant,
            result: &result,
        })
        .project(&self.data_home, None)
        .ok()?;
        let reference = observed.first()?["evidenceRef"].as_str()?.to_owned();
        if let Some(tip) = &snapshot.target_tip {
            plan["deliveryBinding"]["expectedTargetTip"] = json!(tip);
        }
        plan["deliveryReview"] = json!({
            "snapshot": snapshot, "diffArtifact": artifact, "diffEvidenceRef": reference,
            "verificationEvidenceRefs": refs, "recordedAt": at,
            "hostToolProvenance": observed,
            "generation": operation_generation(plan),
        });
        Some(reference)
    }

    pub(super) fn reviewed_commit(
        &self,
        plan: &Value,
        accepted_at: &str,
        approval_at: &str,
    ) -> Option<String> {
        let review = &plan["deliveryReview"];
        if !time_order(&review["recordedAt"], accepted_at, false)
            || !time_order(&review["recordedAt"], approval_at, true)
            || review["generation"] != operation_generation(plan)
        {
            return None;
        }
        let snapshot: DeliverySnapshot = serde_json::from_value(review["snapshot"].clone()).ok()?;
        if self.observe_delivery_review(plan)? != snapshot {
            return None;
        }
        let artifact: ToolArtifactRef =
            serde_json::from_value(review["diffArtifact"].clone()).ok()?;
        let conversation = plan["conversationId"].as_str()?;
        if artifact.sha256 != snapshot.diff_sha256
            || ToolArtifactStore::new(&self.data_home)
                .read_window(conversation, &artifact, 0, 1, &|| false)
                .is_err()
        {
            return None;
        }
        let diff_ref = review["diffEvidenceRef"].as_str()?;
        let mut refs: HashSet<String> = review["verificationEvidenceRefs"]
            .as_array()?
            .iter()
            .map(|reference| reference.as_str().map(str::to_owned))
            .collect::<Option<_>>()?;
        if refs.is_empty() || refs.len() > 1023 || !refs.insert(diff_ref.to_owned()) {
            return None;
        }
        let rows: Vec<_> = ToolProvenance::new(&self.data_home)
            .list_for_plan_record(plan, None)
            .ok()?
            .into_iter()
            .filter(|row| {
                row["evidenceRef"]
                    .as_str()
                    .is_some_and(|reference| refs.contains(reference))
            })
            .collect();
        if rows.len() != review["verificationEvidenceRefs"].as_array()?.len() + 1 {
            return None;
        }
        let owns_conversation = |row: &Value| {
            row["planId"] == plan["planId"]
                || row["conversationId"].as_str().is_some_and(|id| {
                    [
                        plan["conversationId"].as_str(),
                        plan["delegationOrigin"]["workerConversationId"].as_str(),
                        plan["delegationOrigin"]["verifierConversationId"].as_str(),
                    ]
                    .contains(&Some(id))
                })
        };
        if !rows.iter().all(|row| {
            owns_conversation(row)
                && time_order(&row["createdAt"], approval_at, false)
                && time_order(&row["createdAt"], accepted_at, false)
                && if row["evidenceRef"] == diff_ref {
                    row["capabilityId"] == DIFF_CAPABILITY
                } else {
                    row["capabilityId"] != DIFF_CAPABILITY
                }
        }) {
            return None;
        }
        Some(snapshot.task_head)
    }
}

#[cfg(feature = "test-fixtures")]
impl SessionSupervisor {
    /// Run the real deterministic verifier and register the frozen diff for RPC fixtures.
    pub fn review_handoff_fixture(&self, plan: &mut Value) {
        let snapshot = self.observe_delivery_review(plan);
        self.evaluate_deterministic_criteria(plan);
        let mut refs = self.indexed_evidence_refs_for_plan(plan);
        refs.insert(
            self.finish_delivery_review(plan, snapshot, &refs)
                .expect("review evidence"),
        );
        Self::complete_worker_plan(plan, refs.clone());
        let accepted_at = crate::now_iso_offset_ms(1);
        if let Some(matter_id) = plan["delegationOrigin"]["matterId"]
            .as_str()
            .map(str::to_owned)
        {
            use peer_store::matter::v10 as db;
            let scope = plan["delegationOrigin"]["workspaceId"]
                .as_str()
                .expect("workspaceId")
                .to_owned();
            let session = plan["delegationOrigin"]["sessionId"]
                .as_str()
                .expect("sessionId")
                .to_owned();
            let epoch = plan["delegationOrigin"]["followUpEpoch"]
                .as_u64()
                .unwrap_or(0);
            let plan_id = plan["planId"].as_str().expect("planId").to_owned();
            let commit_id = plan["deliveryReview"]["snapshot"]["taskHead"]
                .as_str()
                .map(str::to_owned);
            let store = super::super::checkpoint::worker_store(&self.data_home);
            let now = chrono::Utc::now().timestamp_millis();
            let lease = store
                .acquire_worker_run_lease(&scope, &matter_id, &session, epoch, now)
                .expect("acquire worker lease");
            let mut k = db::MatterKernelV10::open_live(&self.data_home).expect("open v10 kernel");
            let writer = k
                .workspace_writer_state(&scope)
                .expect("writer state")
                .expect("active workspace writer");
            let fence = db::Fence {
                workspace: &scope,
                owner: &writer.owner,
                generation: writer.generation,
                now,
            };
            let op = |key| db::Operation { key, fence };
            let run = db::Run {
                matter: &matter_id,
                run: &lease.run_id,
                epoch: i64::try_from(epoch).expect("followUpEpoch fits in i64"),
                version: 2,
            };
            let result = k
                .settle_run(
                    op("fixture-settle"),
                    run,
                    db::Evidence {
                        report_digest: "verified-fixture-report",
                        commit: commit_id.as_deref(),
                        evidence_refs: refs.into_iter().collect(),
                        outcome: "completed",
                        lease_token: lease.fencing_token,
                    },
                )
                .expect("settle fixture run");
            let mut verified = json!({
                "deliveryReview": plan["deliveryReview"],
                "criterionResults": plan["criterionResults"],
            });
            if let Some(commit) = commit_id.as_deref() {
                verified["commit"] = json!(commit);
            }
            let settled_run = db::Run { version: 3, ..run };
            k.record_verification(
                op("fixture-verify"),
                settled_run,
                &result,
                1,
                "passed",
                &verified,
            )
            .expect("record fixture verification");
            let claim = k
                .claim_finalization(
                    op("fixture-finalize"),
                    settled_run,
                    &result,
                    2,
                    now + 10_000,
                )
                .expect("claim fixture finalization");
            let [seq, generation, version]: [i64; 3] =
                serde_json::from_str(&claim).expect("parse finalization claim");
            k.commit_finalization(
                op("fixture-closed"),
                settled_run,
                &result,
                3,
                db::Lease {
                    owner: &writer.owner,
                    seq,
                    generation,
                    version,
                },
                &db::Conclusion {
                    status: "no_reply",
                    summary: None,
                    error: None,
                    action: None,
                },
            )
            .expect("commit fixture finalization");
            store
                .write(&scope, |tx| {
                    tx.accept_worker_result(
                        &lease.run_id,
                        &json!({
                            "acceptedAt": accepted_at,
                            "acceptedBy": "user",
                            "resultRevision": result,
                        }),
                    )
                })
                .expect("accept fixture worker result");
            *plan = self.read_plan(&plan_id).expect("reload v10 fixture plan");
            return;
        }
        plan["resultAcceptance"] = json!({"acceptedAt":accepted_at,"acceptedBy":"user"});
        self.save_plan_json(plan).unwrap();
    }
}
