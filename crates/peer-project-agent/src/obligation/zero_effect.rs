//! Deterministic, fail-closed silent resolution of zero-write-side-effect,
//! read-only, already-settled, or vNext-superseded legacy `ObligationGrant`s
//! (ADR 124 / ADR 127 §13 / ADR 163 / ADR 164).

use super::{
    ExecutionObligationService, OBLIGATION_FORMAT_VERSION, derive_ownership, unsettled_plan_calls,
};
use crate::{ProjectError, now_iso};
use peer_store::{
    ExecutionResourceStore, ResourceError,
    matter::{
        MATTER_DATABASE,
        v10::{MatterKernelV10, ObligationRunFact},
    },
};
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path};

/// Sanitized audit summary for a single silently retired zero-effect grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoResolvedGrant {
    pub grant_id: String,
    pub reasons: Vec<String>,
}

struct ZeroEffectProbe {
    active_claims: Vec<Value>,
    kernel: Option<MatterKernelV10>,
}

impl ZeroEffectProbe {
    /// Fail-closed: if `ExecutionResourceStore` exists but cannot be read, or
    /// `matters.sqlite` exists but cannot be opened read-only, return `None`.
    fn open(data_home: &Path, workspace_id: &str) -> Option<Self> {
        let resource_db = data_home.join("project-runtime/execution-resources.sqlite");
        let active_claims = if !resource_db.try_exists().ok()? {
            Vec::new()
        } else {
            match ExecutionResourceStore::open_existing(data_home) {
                Ok(store) => store
                    .snapshot()
                    .ok()?
                    .into_iter()
                    .filter(|claim| {
                        claim["workspaceId"].as_str() == Some(workspace_id)
                            && claim["state"].as_str() != Some("released")
                    })
                    .collect(),
                Err(ResourceError::Missing) => Vec::new(),
                Err(_) => return None,
            }
        };
        let kernel = if data_home.join(MATTER_DATABASE).is_file() {
            Some(MatterKernelV10::open_live_readonly(data_home).ok()?)
        } else {
            None
        };
        Some(Self {
            active_claims,
            kernel,
        })
    }

    fn has_active_claim(
        &self,
        session_id: &str,
        plan_id: Option<&str>,
        resource_ref: Option<&str>,
    ) -> bool {
        self.active_claims.iter().any(|claim| {
            (!session_id.is_empty() && claim["execution"]["sessionId"].as_str() == Some(session_id))
                || plan_id.is_some_and(|pid| {
                    !pid.is_empty() && claim["execution"]["planId"].as_str() == Some(pid)
                })
                || resource_ref
                    .is_some_and(|rr| !rr.is_empty() && claim["resourceRef"].as_str() == Some(rr))
        })
    }

    fn run_fact(
        &self,
        workspace_id: &str,
        session_id: &str,
        matter_id: Option<&str>,
    ) -> Result<Option<ObligationRunFact>, ()> {
        let Some(ref kernel) = self.kernel else {
            return Ok(None);
        };
        kernel
            .lookup_obligation_run_fact(workspace_id, session_id, matter_id)
            .map_err(|_| ())
    }
}

fn non_empty_str_array(val: &Value) -> bool {
    val.as_array().is_some_and(|arr| {
        arr.iter()
            .any(|v| v.as_str().is_some_and(|s| !s.is_empty()))
    })
}

fn item_unknown_evidence_present(item: &Value) -> bool {
    non_empty_str_array(&item["unknownCallIds"])
        || non_empty_str_array(&item["nativeUnknownCallIds"])
        || non_empty_str_array(&item["openHandleIds"])
        || non_empty_str_array(&item["outcome"]["unknownCallIds"])
        || non_empty_str_array(&item["outcome"]["nativeUnknownCallIds"])
        || non_empty_str_array(&item["outcome"]["openHandleIds"])
}

fn classify_item(
    probe: &ZeroEffectProbe,
    workspace_id: &str,
    item: &Value,
    plan: Option<&Value>,
) -> Option<&'static str> {
    let session_id = item["sessionId"].as_str().unwrap_or("").trim();
    if session_id.is_empty() {
        return None;
    }
    let operation_id = item["operationId"].as_str().unwrap_or("").trim();
    let matter_id = operation_id
        .strip_prefix("plan-matter-")
        .filter(|s| !s.is_empty());
    let plan_id = item["planId"]
        .as_str()
        .or_else(|| plan.and_then(|p| p["planId"].as_str()));
    let resource_ref = item["resourceRef"]
        .as_str()
        .or_else(|| item["resource"]["resourceRef"].as_str());

    // Hard fail-closed guard: any active/unreleased ExecutionResourceStore claim
    // must keep human or delegated review protection intact.
    if probe.has_active_claim(session_id, plan_id, resource_ref) {
        return None;
    }

    let actions: Vec<&str> = item["actions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let has_close_claim = actions.contains(&"close_claim");
    let gaps: Vec<&str> = item["gaps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let claim_revision = item["claimRevision"].as_u64().unwrap_or(0);
    let has_item_unknowns = item_unknown_evidence_present(item);
    let plan_read_only = plan.is_some_and(|p| p["delegationOrigin"]["readOnly"] == true);
    let plan_has_uncertain = plan.is_some_and(|p| !unsettled_plan_calls(p).is_empty());
    let plan_live = plan.is_some_and(|p| derive_ownership(p) == "live");

    let fact = probe.run_fact(workspace_id, session_id, matter_id).ok()?;

    // Rule 1: Read-only run/matter (physically zero write capability) with zero active claims.
    if fact.as_ref().is_some_and(|f| f.read_only) || (fact.is_none() && plan_read_only) {
        return Some("read_only_execution");
    }

    // Rule 2: Already settled run or terminal matter, with zero active claims and no retained unknowns.
    if !has_item_unknowns
        && fact.as_ref().is_some_and(|f| {
            f.run_state.as_deref() == Some("settled")
                || f.settled_result
                || matches!(
                    f.matter_status.as_str(),
                    "delivered" | "cancelled" | "completed" | "archived" | "closed"
                )
        })
    {
        return Some("already_settled");
    }

    // Rule 3: Active vNext Matter `effect_unknown` slot is already governed by unified
    // `ActionSubject::Matter` (`reconcile-{matterId}`); never double-gate with a legacy grant.
    if !has_close_claim
        && fact.as_ref().is_some_and(|f| {
            f.matter_status == "in_progress"
                && f.is_active_run
                && f.run_state.as_deref() == Some("effect_unknown")
        })
    {
        return Some("superseded_by_matter_reconcile");
    }

    // Rule 4: Dispatch aborted before registration (`dispatch_registration_absent`),
    // zero claim revision, no `close_claim`, no unknown calls, and no started writable run.
    let started_writable = fact.as_ref().is_some_and(|f| !f.read_only && f.started);
    if !has_close_claim
        && claim_revision == 0
        && !has_item_unknowns
        && !plan_has_uncertain
        && !plan_live
        && !started_writable
        && gaps.contains(&"dispatch_registration_absent")
    {
        return Some("dispatch_registration_absent_no_writable_run");
    }

    None
}

/// Evaluates whether EVERY item in a pending `ObligationGrant` satisfies the
/// deterministic zero-write-side-effect / already-settled / vNext-superseded criteria.
pub(crate) fn classify_zero_effect_grant(
    data_home: &Path,
    workspace_id: &str,
    grant: &Value,
    plan_by_session: &HashMap<&str, &Value>,
) -> Option<Vec<&'static str>> {
    if grant["status"].as_str() != Some("pending") {
        return None;
    }
    let items = grant["items"]
        .as_array()
        .filter(|items| !items.is_empty())?;
    let probe = ZeroEffectProbe::open(data_home, workspace_id)?;
    let mut reasons = Vec::new();
    for item in items {
        let sid = item["sessionId"].as_str().unwrap_or("");
        let plan = plan_by_session.get(sid).copied();
        let reason = classify_item(&probe, workspace_id, item, plan)?;
        if !reasons.contains(&reason) {
            reasons.push(reason);
        }
    }
    (!reasons.is_empty()).then_some(reasons)
}

/// Evaluates whether every candidate card row in `request_authorization` is
/// zero-write-side-effect and should settle silently without creating a pending card.
pub(crate) fn classify_zero_effect_card_items(
    data_home: &Path,
    workspace_id: &str,
    card_items: &[Value],
    plan_by_session: &HashMap<&str, &Value>,
) -> Option<Vec<&'static str>> {
    if card_items.is_empty() {
        return None;
    }
    let probe = ZeroEffectProbe::open(data_home, workspace_id)?;
    let mut reasons = Vec::new();
    for item in card_items {
        let sid = item["sessionId"].as_str().unwrap_or("");
        let plan = plan_by_session.get(sid).copied();
        let reason = classify_item(&probe, workspace_id, item, plan)?;
        if !reasons.contains(&reason) {
            reasons.push(reason);
        }
    }
    (!reasons.is_empty()).then_some(reasons)
}

impl ExecutionObligationService<'_> {
    /// Deterministically retires any persisted `pending` `ObligationGrant` whose
    /// items all satisfy the zero-write-side-effect / read-only / already-settled /
    /// vNext-superseded rules. Writes a standard `revoked` audit transition into
    /// `coordination-v2` (preserving history without altering `v10/schema.sql`).
    pub fn auto_resolve_zero_effect_grants(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<AutoResolvedGrant>, ProjectError> {
        let state = self.coordination.read_state(workspace_id)?;
        let Some(grants_map) = state["obligationGrants"].as_object() else {
            return Ok(Vec::new());
        };
        let pending_grants: Vec<(&String, &Value)> = grants_map
            .iter()
            .filter(|(_, g)| g["status"].as_str() == Some("pending"))
            .collect();
        if pending_grants.is_empty() {
            return Ok(Vec::new());
        }
        let Some(probe) = ZeroEffectProbe::open(self.data_home, workspace_id) else {
            return Ok(Vec::new());
        };
        let candidates: std::collections::HashSet<&str> = pending_grants
            .iter()
            .filter_map(|(_, grant)| grant["items"].as_array())
            .flatten()
            .filter_map(|item| item["sessionId"].as_str())
            .filter(|s| !s.is_empty())
            .collect();
        let plans: Vec<Value> = if candidates.is_empty() {
            Vec::new()
        } else {
            self.supervisor
                .projected_delegated_summaries()
                .iter()
                .filter(|summary| {
                    summary.workspace_id == workspace_id
                        && candidates.contains(summary.session_id.as_str())
                })
                .filter_map(|summary| self.supervisor.read_plan(&summary.plan_id).ok())
                .collect()
        };
        let plan_by_session: HashMap<&str, &Value> = plans
            .iter()
            .filter_map(|p| {
                p["delegationOrigin"]["sessionId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|sid| (sid, p))
            })
            .collect();

        let mut resolved = Vec::new();
        for (grant_id, grant) in pending_grants {
            let Some(items) = grant["items"].as_array().filter(|items| !items.is_empty()) else {
                continue;
            };
            let mut reasons = Vec::new();
            let mut all_safe = true;
            for item in items {
                let sid = item["sessionId"].as_str().unwrap_or("");
                let plan = plan_by_session.get(sid).copied();
                match classify_item(&probe, workspace_id, item, plan) {
                    Some(reason) => {
                        if !reasons.contains(&reason) {
                            reasons.push(reason);
                        }
                    }
                    None => {
                        all_safe = false;
                        break;
                    }
                }
            }
            if !all_safe || reasons.is_empty() {
                continue;
            }
            let at = now_iso();
            let reason_strings: Vec<String> = reasons.iter().map(|r| (*r).to_owned()).collect();
            let mut retired = grant.clone();
            retired["status"] = json!("revoked");
            retired["revokedAt"] = json!(at);
            retired["autoResolved"] = json!(true);
            retired["autoResolvedReasons"] = json!(reason_strings);
            retired["revision"] = json!(retired["revision"].as_u64().unwrap_or(1) + 1);
            retired["updatedAt"] = json!(at);
            self.coordination.append_event(
                workspace_id,
                json!({
                    "kind": "obligation_grant",
                    "minimumExecutorVersion": OBLIGATION_FORMAT_VERSION,
                    "grant": retired,
                }),
            )?;
            resolved.push(AutoResolvedGrant {
                grant_id: grant_id.clone(),
                reasons: reason_strings,
            });
        }
        Ok(resolved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        NativeProjectHost, SpawnCriterion, SpawnSessionRequest,
        list_persisted_obligation_grants_enriched,
    };
    use peer_store::{ExecutionResourceStore, ResourceReservation};
    use std::process::Command;
    use tempfile::tempdir;

    #[test]
    fn owner_screenshot_dispatch_registration_absent_grant_auto_resolves_and_disappears() {
        let home = tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let ws = tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "0.2.0-test", Some(1)).unwrap();
        let (entry, prof) = host.bind_workspace(ws.path(), Some("DaPiBot")).unwrap();
        let ws_id = entry.workspace_id.clone();
        let conv_id = host.logical_main(&prof).unwrap();
        host.ensure_lease(&ws_id).unwrap();

        let grant = json!({
            "grantId": "c61c300b-54b6-4924-8503-8c70fc83e812",
            "status": "pending",
            "canonicalKey": Value::Null,
            "items": [{
                "sessionId": "9c9c024f-bee0-4650-bf16-532c4f02becd",
                "operationId": "plan-matter-430ee99d-9586-4f19-9e27-7ad9b2e200de",
                "actions": ["acknowledge_unknown"],
                "evidenceRevision": "e710433e837422c75a38b67a5084dde0530b6707f6d3693b5958b5473016faa0",
                "controlRevision": 0,
                "claimRevision": 0,
                "title": "核验会话历史和提供商解码修复",
                "gaps": ["no_recorder_tuple", "dispatch_registration_absent"]
            }],
            "principal": {
                "workspaceId": ws_id,
                "parentConversationId": conv_id
            },
            "revision": 1,
            "updatedAt": "2026-12-24T16:44:34.549Z"
        });

        host.coordination()
            .append_event(
                &ws_id,
                json!({
                    "kind": "obligation_grant",
                    "minimumExecutorVersion": OBLIGATION_FORMAT_VERSION,
                    "grant": grant,
                }),
            )
            .unwrap();

        // Read-only listing filters zero-effect grant immediately before recovery even runs.
        let pre_list =
            list_persisted_obligation_grants_enriched(home.path(), &ws_id, Some(&conv_id));
        assert_eq!(pre_list["ok"], true);
        assert_eq!(pre_list["grants"].as_array().unwrap().len(), 0);
        assert!(
            pre_list["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r.as_str()
                    == Some("auto_suppressed_zero_effect:c61c300b-54b6-4924-8503-8c70fc83e812"))
        );

        // Startup recovery durably retires the grant as revoked + autoResolved.
        let retired = host
            .obligation_service()
            .auto_resolve_zero_effect_grants(&ws_id)
            .unwrap();
        assert_eq!(retired.len(), 1);
        assert_eq!(retired[0].grant_id, "c61c300b-54b6-4924-8503-8c70fc83e812");
        assert_eq!(
            retired[0].reasons,
            vec!["dispatch_registration_absent_no_writable_run"]
        );

        // Idempotent second pass does nothing.
        assert!(
            host.obligation_service()
                .auto_resolve_zero_effect_grants(&ws_id)
                .unwrap()
                .is_empty()
        );

        let state = host.coordination().read_state(&ws_id).unwrap();
        let stored = &state["obligationGrants"]["c61c300b-54b6-4924-8503-8c70fc83e812"];
        assert_eq!(stored["status"], "revoked");
        assert_eq!(stored["autoResolved"], true);
        assert_eq!(stored["revision"], 2);
    }

    #[test]
    fn writable_grant_with_active_resource_claim_is_preserved_fail_closed() {
        let home = tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let ws = tempdir().unwrap();
        assert!(
            Command::new("git")
                .args(["init"])
                .current_dir(ws.path())
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .unwrap()
                .status
                .success()
        );
        let host = NativeProjectHost::new(home.path(), "0.2.0-test", Some(1)).unwrap();
        let (entry, prof) = host
            .bind_workspace(ws.path(), Some("WriteGuardBot"))
            .unwrap();
        let ws_id = entry.workspace_id.clone();
        let conv_id = host.logical_main(&prof).unwrap();
        host.ensure_lease(&ws_id).unwrap();
        host.submit_user_input(&ws_id, "in-wg-1", "Write task", None)
            .unwrap();
        let anchor: String = rusqlite::Connection::open_with_flags(
            home.path().join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
        .query_row(
            "SELECT input_ref FROM turn_attempts WHERE logical_conversation_id=? AND input_id=?",
            [&conv_id, "in-wg-1"],
            |r| r.get(0),
        )
        .unwrap();
        let spawned = host
            .supervisor()
            .spawn_session(
                SpawnSessionRequest {
                    workspace_id: ws_id.clone(),
                    workspace_path: ws.path().to_path_buf(),
                    parent_conversation_id: conv_id.clone(),
                    anchor_message_ids: vec![anchor],
                    input_id: "in-wg-1".into(),
                    surface: "desktop".into(),
                    title: "Modify files".into(),
                    brief: "Edit".into(),
                    kind: "code".into(),
                    read_only: false,
                    resource_tags: Vec::new(),
                    required_capabilities: vec!["local.file.write".into()],
                    success_criteria: vec![SpawnCriterion {
                        id: Some("c1".into()),
                        kind: "file-exists".into(),
                        description: "ok".into(),
                        command: None,
                        path: Some("README.md".into()),
                        expect: None,
                    }],
                    priority: "normal".into(),
                    depends_on: vec![],
                    supersedes: None,
                    objective_id: None,
                    isolation: "none".into(),
                    target_repo: None,
                    base_ref: None,
                    runtime_spec: None,
                    worker_model_selection: json!({}),
                },
                true,
            )
            .unwrap();
        let plan = host
            .supervisor()
            .find_plan_by_session(&ws_id, &spawned.session_id)
            .unwrap();
        let host_plan = super::super::host_resource_plan_from_plan(&plan).unwrap();
        let mut rstore = ExecutionResourceStore::initialize(home.path(), None).unwrap();
        rstore
            .reserve(
                &host_plan,
                ResourceReservation {
                    host_epoch: "epoch-wg",
                    scopes: &[],
                    record_conflict: false,
                },
                "2026-12-25T01:00:00.000Z",
            )
            .unwrap();
        rstore
            .activate(&host_plan, "epoch-wg", "2026-12-25T01:00:01.000Z")
            .unwrap();
        rstore
            .protect(
                &host_plan,
                Some("epoch-wg"),
                Some("op-wg"),
                "draining",
                &["call-wg-1".into()],
                "2026-12-25T01:00:02.000Z",
            )
            .unwrap();

        host.coordination()
            .append_event(
                &ws_id,
                json!({
                    "kind": "obligation_grant",
                    "minimumExecutorVersion": OBLIGATION_FORMAT_VERSION,
                    "grant": {
                        "grantId": "grant-real-write-claim",
                        "status": "pending",
                        "canonicalKey": Value::Null,
                        "items": [{
                            "sessionId": spawned.session_id,
                            "operationId": "op-wg",
                            "actions": ["close_claim", "acknowledge_unknown"],
                            "evidenceRevision": "rev-1",
                            "controlRevision": 1,
                            "claimRevision": 1,
                            "title": "Modify files",
                            "gaps": ["unknown_calls"]
                        }],
                        "principal": {
                            "workspaceId": ws_id,
                            "parentConversationId": conv_id
                        },
                        "revision": 1,
                        "updatedAt": "2026-12-25T01:00:05.000Z"
                    }
                }),
            )
            .unwrap();

        let retired = host
            .obligation_service()
            .auto_resolve_zero_effect_grants(&ws_id)
            .unwrap();
        assert!(
            retired.is_empty(),
            "active write claim must NOT auto-resolve"
        );

        let listed = list_persisted_obligation_grants_enriched(home.path(), &ws_id, Some(&conv_id));
        assert_eq!(listed["grants"].as_array().unwrap().len(), 1);
        assert_eq!(listed["grants"][0]["grantId"], "grant-real-write-claim");
    }
}
