//! Read-only, workspace-scoped, secret-redacted host self-diagnostics
//! (`matter_diagnostics`, r45f Fix 13).
use super::*;
use peer_store::matter::diagnostics::{
    read_run_diagnostics, read_workspace_diagnostics, redact_diagnostic_text, redact_json_value,
};
use std::fs;

const MAX_OBLIGATION_LINES: usize = 20;

fn read_scoped_obligation_anomalies(home: &Path, scope: &str, limit: usize) -> Vec<String> {
    let path = home.join("logs").join("obligation.log");
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut rows: Vec<String> = text
        .lines()
        .filter(|line| line.contains(scope))
        .map(redact_diagnostic_text)
        .collect();
    if rows.len() > limit {
        rows = rows.split_off(rows.len() - limit);
    }
    rows
}

impl MatterService {
    /// Returns a strictly workspace-scoped, secret-redacted diagnostics bundle
    /// covering target Matter runs, `control_operations`, fail-open
    /// `runs/<run_id>/diagnostics.jsonl`, persisted worktree status, and recent
    /// workspace anomalies. Never reads credentials/vault and never spawns slow `git`.
    pub fn matter_diagnostics(&self, scope: &str, args: &Value) -> Result<Value> {
        let raw_matter = args["matterId"]
            .as_str()
            .or_else(|| args["matter_id"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let requested_run = args["runId"]
            .as_str()
            .or_else(|| args["run_id"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let limit = args["limit"].as_u64().unwrap_or(20).clamp(1, 50) as usize;

        let resolved_matter_id = match raw_matter {
            Some(raw) => Some(self.resolve_matter_id(scope, raw)?),
            None => None,
        };

        let matter_summary = if let Some(mid) = resolved_matter_id.as_deref() {
            let detail = self.get_detail(
                scope,
                mid,
                &DetailPage {
                    run_limit: Some(limit as u32),
                    activity_limit: Some(10),
                    ..Default::default()
                },
                true,
            )?;
            let m = &detail["matter"];
            let runs_summary: Vec<Value> = detail["runs"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| {
                    json!({
                        "runId": r["runId"],
                        "sessionId": r["sessionId"],
                        "epoch": r["epoch"],
                        "attemptNo": r["attemptNo"],
                        "state": r["state"],
                        "executionMode": r["executionMode"],
                        "isolation": r["isolation"],
                        "startedAt": r["startedAt"],
                        "endedAt": r["endedAt"],
                        "settlementReason": r.get("settlementReason").cloned().unwrap_or(Value::Null),
                        "failureReasonCode": r.get("failureReasonCode").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect();
            Some(json!({
                "matterId": mid,
                "number": m["number"],
                "title": m["title"],
                "status": m["status"],
                "lifecycleState": m["lifecycleState"],
                "revision": m["revision"],
                "activeRunId": m["activeRunId"],
                "runs": runs_summary,
            }))
        } else {
            None
        };

        let kernel_diag = peer_store::matter::v10::MatterKernelV10::open_live_readonly(&self.home)
            .and_then(|k| k.read_diagnostics_snapshot(scope, resolved_matter_id.as_deref(), limit))
            .unwrap_or_else(|_| {
                json!({
                    "runs": [],
                    "worktrees": [],
                    "controlOperations": [],
                    "turnAttempts": [],
                })
            });

        let mut run_diagnostics: Vec<Value> = Vec::new();
        if let Some(mid) = resolved_matter_id.as_deref() {
            if let Some(rid) = requested_run {
                for rec in read_run_diagnostics(&self.home, mid, rid, limit) {
                    if rec.workspace_id == scope || rec.workspace_id == "unknown" {
                        run_diagnostics.push(json!(rec));
                    }
                }
            } else {
                let mut seen_runs = std::collections::HashSet::new();
                if let Some(runs) = kernel_diag["runs"].as_array() {
                    for run in runs {
                        for key in ["runId", "sessionId"] {
                            if let Some(rid) = run[key].as_str().filter(|s| !s.is_empty())
                                && seen_runs.insert(rid.to_owned())
                            {
                                for rec in read_run_diagnostics(&self.home, mid, rid, limit) {
                                    if rec.workspace_id == scope || rec.workspace_id == "unknown" {
                                        run_diagnostics.push(json!(rec));
                                    }
                                }
                            }
                        }
                    }
                }
                if run_diagnostics.len() > limit {
                    run_diagnostics = run_diagnostics.split_off(run_diagnostics.len() - limit);
                }
            }
        }

        let workspace_diagnostics: Vec<Value> =
            read_workspace_diagnostics(&self.home, scope, limit)
                .into_iter()
                .map(|r| json!(r))
                .collect();
        let obligation_anomalies =
            read_scoped_obligation_anomalies(&self.home, scope, MAX_OBLIGATION_LINES.min(limit));

        let payload = json!({
            "ok": true,
            "trustBoundary": "redacted_host_diagnostics",
            "workspaceId": scope,
            "matter": matter_summary,
            "kernelRuns": kernel_diag["runs"],
            "controlOperations": kernel_diag["controlOperations"],
            "turnAttempts": kernel_diag["turnAttempts"],
            "runDiagnostics": run_diagnostics,
            "worktreeSnapshot": kernel_diag["worktrees"],
            "workspaceDiagnostics": workspace_diagnostics,
            "obligationAnomalies": obligation_anomalies,
            "workspaceAnomalyCount": workspace_diagnostics.len() + obligation_anomalies.len(),
        });
        Ok(redact_json_value(payload))
    }
}
