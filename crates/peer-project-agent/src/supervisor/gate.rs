use super::*;
use peer_protocol::verification::*;
use sha2::{Digest, Sha256};

pub(crate) fn error_envelope(body: &str) -> bool {
    let s = body.trim();
    if s.is_empty() {
        return false;
    }
    if let Some(warning) = s.strip_prefix("⚠").and_then(|w| w.strip_suffix(')'))
        && !warning.contains(['\n', '\r'])
        && let Some((msg, code)) = warning.rsplit_once(" (code ")
    {
        return !msg.trim().is_empty()
            && code.parse::<u16>().is_ok_and(|v| (400..600).contains(&v));
    }
    let Ok(Value::Object(obj)) = serde_json::from_str(s) else {
        return false;
    };
    obj.keys()
        .all(|k| matches!(k.as_str(), "error" | "code" | "message"))
        && (obj
            .get("error")
            .is_some_and(|e| e.is_object() || e.is_string())
            || (obj.get("message").is_some_and(Value::is_string)
                && obj
                    .get("code")
                    .is_some_and(|v| v.is_string() || v.is_number())))
}

pub(crate) fn verdict(report: &Value) -> SemanticVerification {
    let list = |key: &str| {
        report[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().or_else(|| v["reason"].as_str()))
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    if report["error"].is_null() {
        let failed_criteria = list("failedCriteria");
        let missing_evidence = list("missingEvidence");
        if report["passed"] == true && failed_criteria.is_empty() && missing_evidence.is_empty() {
            return SemanticVerification::Passed;
        }
        if report["passed"] == false
            && (!failed_criteria.is_empty() || !missing_evidence.is_empty())
            && let Some(summary) = report["summary"].as_str().filter(|s| !s.trim().is_empty())
        {
            return SemanticVerification::Rejected {
                failed_criteria,
                missing_evidence,
                summary: summary.into(),
                risks: list("risks"),
            };
        }
    }
    let code = report["error"]
        .as_str()
        .filter(|s| s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .unwrap_or("invalid_verifier_report");
    SemanticVerification::InfraUnavailable {
        stage: "verifier".into(),
        error_code: code.into(),
        retryable: true,
        sanitized_detail: "核验服务暂未完成，尚未评判代码质量".into(),
    }
}

impl SessionSupervisor {
    pub(super) fn inspect_candidate(&self, p: &Value) -> Option<VerificationV2> {
        let o = &p["delegationOrigin"];
        let id = o["matterId"].as_str()?;
        let run = crate::matter::spec_files::canonical_matter_run_id(p).unwrap_or_default();
        let scope = o["workspaceId"].as_str().unwrap_or_default();
        let mut codes = vec![];
        let mut manifest = Ok(Value::Null);
        let mut validity = DeliveryValidity::Missing;
        let rows = peer_store::matter::MatterStore::new(&self.data_home)
            .latest_matter_artifacts(scope, id)
            .unwrap_or_default();
        let report = rows
            .iter()
            .filter(|r| r.kind == "report" && r.run_id == run)
            .max_by_key(|r| r.version);
        if let Some(row) = report {
            validity = DeliveryValidity::Incomplete;
            if let Ok(file) = peer_store::MatterFiles::new(&self.data_home).read_artifact_slice(
                id,
                &row.relative_path,
                0,
                row.bytes as u64,
            ) && file.total_bytes == row.bytes as u64
                && o["reportVersion"].as_i64().is_none_or(|v| v == row.version)
                && !run.is_empty()
                && row.version > 0
                && format!("{:x}", Sha256::digest(&file.bytes)) == row.sha256
                && let Ok(body) = std::str::from_utf8(&file.bytes)
                && !body.trim().is_empty()
            {
                manifest = report_manifest(body);
                validity = if error_envelope(body) {
                    DeliveryValidity::ErrorStubRejected
                } else {
                    DeliveryValidity::Valid
                };
            }
        }
        let binding = &p["deliveryBinding"];
        let frozen =
            peer_store::matter::MatterStore::new(&self.data_home).read(scope, |read| match read {
                Some(r) => r.execution_contract(run),
                None => Ok(None),
            });
        let frozen = match frozen {
            Ok(value) => value.unwrap_or_default(),
            Err(_) => {
                codes.push("contract_unavailable".into());
                Value::Null
            }
        };
        let read_only = frozen["read_only"]
            .as_bool()
            .unwrap_or(o["readOnly"] == true);
        let delivery = match frozen.get("deliveryContract") {
            Some(value) => serde_json::from_value(value.clone()).unwrap_or_else(|_| {
                codes.push("invalid_contract".into());
                DeliveryContract::CodePatch
            }),
            None if read_only => DeliveryContract::ResearchReport,
            None => DeliveryContract::CodePatch,
        };
        if frozen["base_ref"].is_string()
            && binding["worktreePath"].is_string()
            && frozen["base_ref"] != binding["baselineCommit"]
        {
            codes.push("baseline_mismatch".into());
        }
        let snapshot = if validity != DeliveryValidity::Valid {
            codes.push("invalid_report".into());
            None
        } else {
            let managed = binding["worktreePath"].is_string() || frozen["isolation"] == "worktree";
            let head = if managed {
                crate::worktree::candidate_gate_head(binding)
            } else {
                crate::worktree::report_checkout(binding, &frozen)
            };
            match manifest.and_then(|m| delivery_gate(delivery, read_only, &m, head)) {
                Ok(head) => head,
                Err(code) => {
                    codes.push(code.into());
                    None
                }
            }
        };
        if let Some(commit) = &snapshot {
            if frozen["deliveryContract"].is_string()
                && self.indexed_evidence_refs_for_plan(p).is_empty()
            {
                codes.push("patch_evidence_required".into());
            }
            let diff = rows
                .iter()
                .filter(|r| r.kind == "diff" && r.run_id == run)
                .max_by_key(|r| r.version);
            let matched =
                diff.is_some_and(|row| {
                    let Ok(file) = peer_store::MatterFiles::new(&self.data_home)
                        .read_artifact_slice(id, &row.relative_path, 0, row.bytes as u64)
                    else {
                        return false;
                    };
                    file.total_bytes == row.bytes as u64
                        && format!("{:x}", Sha256::digest(&file.bytes)) == row.sha256
                        && serde_json::from_slice::<crate::worktree::StructuredWorktreeDiff>(
                            &file.bytes,
                        )
                        .is_ok_and(|d| {
                            d.diff_status == "ready"
                                && d.head_sha == *commit
                                && binding["baselineCommit"] == d.base_sha
                                && d.files_changed > 0
                        })
                });
            if !matched {
                codes.push("host_diff_mismatch".into())
            }
        }
        let mut evidence = Vec::new();
        for criterion in p["criterionResults"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["hostToolProvenance"].is_array())
        {
            let refs = criterion["evidenceRefs"].as_array();
            if criterion["passed"] != true
                || refs.is_none_or(|refs| {
                    refs.is_empty()
                        || refs.iter().any(|r| {
                            !r.is_string()
                                || !criterion["hostToolProvenance"]
                                    .as_array()
                                    .is_some_and(|rows| {
                                        rows.iter().any(|row| row["evidenceRef"] == *r)
                                    })
                        })
                })
            {
                codes.push("criterion_evidence_required".into());
            }
            evidence.push(json!([criterion["criterionId"], criterion["passed"], refs]));
        }
        let revision = crate::sha256_json(&json!([
            scope,
            id,
            run,
            o["followUpEpoch"],
            o["matterBriefRevision"],
            binding["repoKey"],
            binding["baselineCommit"],
            delivery,
            snapshot,
            report.map(|r| (r.version, &r.sha256)),
            p["successCriteria"],
            evidence,
            o["workerEvidenceRefs"]
        ]));
        Some(VerificationV2 {
            revision,
            execution_status: ExecutionStatus::Completed,
            delivery_validity: validity,
            deterministic_gate: if codes.is_empty() {
                DeterministicGate::Passed
            } else {
                DeterministicGate::Blocked { codes }
            },
            semantic_verification: None,
        })
    }
    pub(super) fn admit_review(&self, p: &mut Value) -> bool {
        let Some(g) = self.inspect_candidate(p) else {
            return true;
        };
        let passed = g.deterministic_gate == DeterministicGate::Passed;
        p["verificationV2"] = json!(g);
        p["verificationReport"] = Value::Null;
        if !passed {
            p["delegationOrigin"]["independentVerifier"] = json!("blocked");
        }
        passed
    }
    pub(super) fn current_write_verdict(&self, p: &Value) -> bool {
        let Some(g) = self.inspect_candidate(p) else {
            return true;
        };
        g.deterministic_gate == DeterministicGate::Passed
            && serde_json::from_value::<VerificationV2>(p["verificationV2"].clone())
                .is_ok_and(|v| v.allows_write(&g.revision))
    }
}

#[test]
fn envelopes_and_host_failures() {
    for code in [
        "BACKGROUND_HISTORY_LIMIT",
        "STORE_LOCK_BUSY",
        "verifier_timeout",
        "runtime_spawn_failed",
        "model_unavailable",
        "invalid_verifier_json",
        "verifier_report_invalid",
    ] {
        let report =
            json!({"passed":false,"error":code,"failedCriteria":["legacy"],"summary":"failed"});
        assert!(
            matches!(verdict(&report),SemanticVerification::InfraUnavailable{error_code,retryable:true,..} if error_code==code)
        );
    }
    assert!(matches!(
        verdict(&Value::Null),
        SemanticVerification::InfraUnavailable { .. }
    ));
    assert!(error_envelope(" ⚠ NOT_FOUND (code 404) "));
    assert!(error_envelope(r#"{"error":"unavailable","code":404}"#));
    assert!(!error_envelope("修复 HTTP 404，回归通过。"));
    assert!(matches!(
        verdict(&json!({"passed":false,"error":"BACKGROUND_HISTORY_LIMIT"})),
        SemanticVerification::InfraUnavailable { .. }
    ));
    assert!(matches!(
        verdict(&json!({"passed":false,"failedCriteria":["test"],"summary":"missing"})),
        SemanticVerification::Rejected { .. }
    ));
}

#[test]
fn index_only_and_empty_commits_are_not_candidates() {
    use crate::supervisor::isolation_tests::{Fixture, commit, git, init, tree};
    use crate::worktree::candidate_gate_head;
    let f = Fixture::new();
    init(f.workspace.path());
    let (_, plan) = f.spawn("auto", None, None);
    let binding = &plan["deliveryBinding"];
    let path = tree(binding);
    std::fs::write(path.join("file"), "edit").unwrap();
    git(path, &["add", "file"]);
    assert_eq!(candidate_gate_head(binding), Err("dirty_worktree"));
    std::fs::write(path.join("file"), "initial").unwrap();
    assert_eq!(candidate_gate_head(binding), Err("dirty_worktree"));
    git(path, &["restore", "--staged", "file"]);
    assert_eq!(candidate_gate_head(binding), Err("no_code_changes"));
    commit(path, "empty");
    assert_eq!(candidate_gate_head(binding), Err("invalid_or_dirty_commit"));
}

#[test]
fn small_candidate_l1() {
    use crate::supervisor::isolation_tests::{Fixture, commit, git, init, tree};
    let f = Fixture::new();
    init(f.workspace.path());
    let (_, mut plan) = f.spawn("auto", None, None);
    let sup = f.host.supervisor();
    let service = crate::matter::MatterService::new(&sup.data_home);
    let id=service.create_user(&f.scope,"gate-test",serde_json::from_value(json!({"title":"Gate","goal":"Check ten files","constraints":[],"doneMeans":"Commit"})).unwrap()).unwrap().receipt["matterId"].clone();
    plan["delegationOrigin"]["matterId"] = id;
    crate::matter::record_worker_delivery(&sup.data_home, &mut plan, &"x".repeat(65536));
    let path = tree(&plan["deliveryBinding"]).to_owned();
    assert!(!sup.admit_review(&mut plan));
    for i in 0..10 {
        std::fs::write(path.join(format!("file-{i}")), "test").unwrap()
    }
    assert!(!sup.admit_review(&mut plan));
    std::fs::write(path.join("file-0"), "edit").unwrap();
    assert!(!sup.admit_review(&mut plan));
    #[cfg(unix)]
    {
        let link = path.join("alias");
        std::os::unix::fs::symlink("file-0", &link).unwrap();
        assert!(!sup.admit_review(&mut plan));
        std::fs::remove_file(link).unwrap();
    }
    let marker = git2::Repository::open(&path)
        .unwrap()
        .path()
        .join("MERGE_HEAD");
    std::fs::write(&marker, "unfinished").unwrap();
    assert!(!sup.admit_review(&mut plan));
    std::fs::remove_file(marker).unwrap();
    git(&path, &["add", "."]);
    commit(&path, "ten files");
    crate::matter::record_worker_delivery(
        &sup.data_home,
        &mut plan,
        "# Changes\nUpdated ten files. Git checks passed.",
    );
    std::fs::write(path.join("untracked"), "dirty").unwrap();
    assert!(!sup.admit_review(&mut plan));
    std::fs::remove_file(path.join("untracked")).unwrap();
    let mut timings = vec![];
    let measure = std::env::var_os("PEER_MEASURE_L1").is_some();
    for _ in 0..if measure { 1100 } else { 1 } {
        let start = std::time::Instant::now();
        assert!(sup.admit_review(&mut plan), "{}", plan["verificationV2"]);
        timings.push(start.elapsed().as_micros());
    }
    if measure {
        let samples = &mut timings[100..];
        samples.sort_unstable();
        eprintln!(
            "L1 us p50={} p95={} p99={} max={}",
            samples[499], samples[949], samples[989], samples[999]
        );
        assert!(samples[949] < 100000);
    }
    plan["verificationV2"]["semantic_verification"] = json!({"state":"passed"});
    assert!(sup.current_write_verdict(&plan));
    plan["delegationOrigin"]["followUpEpoch"] = json!(7);
    assert!(!sup.current_write_verdict(&plan));
}

#[tokio::test]
async fn blocked_candidates_never_send_verifier_http() {
    use crate::supervisor::isolation_tests::{Fixture, commit, git, init, tree};
    use crate::test_model::{mock_model, sse_text, start_mock_server};
    let server = start_mock_server(vec![Box::new(|_| sse_text("{}"))]);
    let model = mock_model(&server.endpoint);
    for case in ["missing", "stub", "no_commit", "dirty"] {
        let f = Fixture::new();
        init(f.workspace.path());
        let sup = f.host.supervisor();
        let service = crate::matter::MatterService::new(&sup.data_home);
        let parent = f
            .host
            .logical_main(&f.host.profiles().read(&f.scope).unwrap())
            .unwrap();
        let opened=service.dispatch_supervised(sup,&crate::matter::LiveDispatch{scope:&f.scope,workspace:f.workspace.path(),conversation_id:&parent,anchors:&["input".to_string()],holds_lease:true},&json!({"operationId":"gate-test","title":"Gate","goal":"Check files","doneMeans":"Commit","specBody":"Verify worktree changes","deliveryContract":"code_patch","isolation":"worktree"})).unwrap();
        let session = opened["runId"].as_str().unwrap();
        let lease = peer_store::matter::MatterStore::new(&sup.data_home)
            .acquire_worker_run_lease(
                &f.scope,
                opened["matterId"].as_str().unwrap(),
                session,
                0,
                chrono::Utc::now().timestamp_millis(),
            )
            .unwrap();
        let mut plan = sup.find_plan_by_session(&f.scope, session).unwrap();
        plan["status"] = json!("completed");
        plan["delegationOrigin"]["phase"] = json!("completed");
        let path = tree(&plan["deliveryBinding"]).to_owned();
        match case {
            "stub" => crate::matter::record_worker_delivery(
                &sup.data_home,
                &mut plan,
                &format!(
                    "⚠ NOT_FOUND (code 404){}",
                    " ".repeat(59 - "⚠ NOT_FOUND (code 404)".len())
                ),
            ),
            "no_commit" => crate::matter::record_worker_delivery(
                &sup.data_home,
                &mut plan,
                "Fixed HTTP 404. Evidence: test passed.",
            ),
            "dirty" => {
                crate::matter::record_worker_delivery(
                    &sup.data_home,
                    &mut plan,
                    "Fixed HTTP 404. Evidence: test passed.",
                );
                std::fs::write(path.join("change"), "test").unwrap();
                git(&path, &["add", "."]);
                commit(&path, "change");
                std::fs::write(path.join("untracked"), "dirty").unwrap();
            }
            _ => {}
        }
        let mut copy = plan.clone();
        assert!(!sup.admit_review(&mut copy), "{case}");
        let code = if matches!(case, "stub" | "missing") {
            "invalid_report"
        } else if case == "no_commit" {
            assert_eq!(
                crate::worktree::candidate_gate_head(&json!({})),
                Err("invalid_worktree_binding")
            );
            "no_code_changes"
        } else {
            "dirty_worktree"
        };
        assert_eq!(
            copy["verificationV2"]["deterministic_gate"]["codes"][0], code,
            "{case}"
        );
        let err = sup
            .reverify_session(
                plan.clone(),
                None,
                &model,
                &CancellationToken::new(),
                || true,
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, "UPGRADE_REQUIRED");
        sup.persist_matter_terminal(&mut copy, Some(lease.fencing_token))
            .unwrap();
        if case == "missing" {
            assert_eq!(copy["delegationOrigin"]["runtimeOutcome"], "unknown");
        } else {
            let persisted = sup.find_plan_by_session(&f.scope, session).unwrap();
            let error = sup
                .verify_requested_session(
                    persisted,
                    None,
                    Some(&model),
                    &CancellationToken::new(),
                    || true,
                    Some("verify"),
                    Some(2),
                )
                .await
                .unwrap_err();
            assert_eq!(error.code, "candidate_changed", "{case}");
        }
        assert!(server.requests.lock().unwrap().is_empty());
    }
}

use peer_protocol::projection::DeliveryContract;
pub(crate) fn report_manifest(body: &str) -> Result<Value, &'static str> {
    if let Ok(v @ Value::Object(_)) = serde_json::from_str(body) {
        return Ok(v);
    }
    let mut fenced = None;
    let mut inline = None;
    let mut lines = body.lines();
    while let Some(line) = lines.next() {
        let line = line.trim();
        let (candidate, slot) = if let Some(tag) = line.strip_prefix("```") {
            let mut block = String::new();
            let recognized = matches!(tag.trim(), "peer-delivery" | "json");
            for inner in lines.by_ref() {
                if inner.trim() == "```" {
                    break;
                }
                if recognized {
                    block.push_str(inner);
                    block.push('\n');
                }
            }
            if !recognized {
                continue;
            }
            (serde_json::from_str::<Value>(&block), &mut fenced)
        } else if line.starts_with('{') {
            (serde_json::from_str::<Value>(line), &mut inline)
        } else {
            continue;
        };
        let Ok(object @ Value::Object(_)) = candidate else {
            continue;
        };
        if ![
            "scope",
            "method",
            "evidence",
            "counterexamples",
            "uncovered",
            "reproduction",
            "conclusion",
            "commit",
        ]
        .iter()
        .any(|key| object.get(*key).is_some())
        {
            continue;
        }
        if slot.as_ref().is_some_and(|old| old != &object) {
            return Err("incomplete_manifest");
        }
        *slot = Some(object);
    }
    if fenced.is_some() && inline.is_some() && fenced != inline {
        return Err("incomplete_manifest");
    }
    Ok(fenced.or(inline).unwrap_or_default())
}
pub(crate) fn delivery_gate(
    delivery: DeliveryContract,
    read_only: bool,
    m: &Value,
    head: Result<String, &'static str>,
) -> Result<Option<String>, &'static str> {
    use worktree_gate::*;
    let require = |fields: &[&str]| {
        if fields
            .iter()
            .all(|k| m[*k].as_str().is_some_and(|v| !v.trim().is_empty()))
        {
            Ok(())
        } else {
            Err("incomplete_manifest")
        }
    };
    let unchanged = || match &head {
        Err(code) if *code == NO_CODE_CHANGES => Ok(None),
        Err(code) => Err(*code),
        Ok(_) => Err("unexpected_changes"),
    };
    match delivery {
        DeliveryContract::ResearchReport => {
            require(&[
                "scope",
                "method",
                "evidence",
                "counterexamples",
                "uncovered",
            ])?;
            return unchanged();
        }
        DeliveryContract::ConditionalFix => {
            require(&[
                "reproduction",
                "environment",
                "expected",
                "actual",
                "evidence",
                "conclusion",
            ])?;
            match m["conclusion"].as_str() {
                Some("no_defect") => return unchanged(),
                Some("defect_fixed") => {}
                Some("defect_blocked") => {
                    require(&["blocker", "nextAction"])?;
                    return Err("defect_blocked");
                }
                _ => return Err("incomplete"),
            }
        }
        DeliveryContract::CodePatch => {}
    }
    if read_only {
        return Err("upgrade_required");
    }
    let commit = head?;
    if m.get("commit").is_some_and(|claimed| *claimed != commit) {
        return Err("commit_mismatch");
    }
    Ok(Some(commit))
}
#[test]
fn conditional_branches_and_hidden_changes() {
    let mut m = json!({"reproduction":"run","environment":"env","expected":"a","actual":"a","evidence":"log","conclusion":"no_defect","blocker":"permission","nextAction":"request"});
    let check = |m: &Value, h| delivery_gate(DeliveryContract::ConditionalFix, false, m, h);
    let clean = Err(worktree_gate::NO_CODE_CHANGES);
    assert_eq!(check(&m, clean.clone()), Ok(None));
    assert!(check(&m, Ok("abc".into())).is_err());
    assert!(check(&m, Err(worktree_gate::DIRTY_WORKTREE)).is_err());
    for reason in ["defect_blocked", "incomplete"] {
        m["conclusion"] = json!(reason);
        assert_eq!(check(&m, clean.clone()), Err(reason));
    }
    m["conclusion"] = json!("defect_fixed");
    assert!(check(&m, clean).is_err());
    assert!(check(&m, Ok("abc".into())).is_ok());
}

#[test]
fn research_manifest_requires_counterevidence_and_unchanged_checkout() {
    let mut report = json!({"scope":"src","method":"read_file","evidence":"src/lib.rs:1","counterexamples":"none","uncovered":"none"});
    for read_only in [true, false] {
        let check = |m: &Value, h| delivery_gate(DeliveryContract::ResearchReport, read_only, m, h);
        assert_eq!(
            check(&report, Err(worktree_gate::NO_CODE_CHANGES)),
            Ok(None)
        );
        assert!(check(&report, Err(worktree_gate::DIRTY_WORKTREE)).is_err());
        assert!(check(&report, Ok("unexpected".into())).is_err());
    }
    report["counterexamples"] = Value::Null;
    assert_eq!(
        delivery_gate(
            DeliveryContract::ResearchReport,
            true,
            &report,
            Err(worktree_gate::NO_CODE_CHANGES)
        ),
        Err("incomplete_manifest")
    );
}

#[test]
fn markdown_patch_uses_host_commit_and_rejects_forgery() {
    let check = |body| {
        report_manifest(body)
            .and_then(|m| delivery_gate(DeliveryContract::CodePatch, false, &m, Ok("abc".into())))
    };
    assert_eq!(check("# Changes\nTests passed."), Ok(Some("abc".into())));
    assert_eq!(check(r#"{"commit":"abc"}"#), Ok(Some("abc".into())));
    assert_eq!(
        check(
            r#"Changes
```peer-delivery
{"commit":"fake"}
```"#
        ),
        Err("commit_mismatch")
    );
    assert_eq!(
        check("Changes\n{\"commit\":\"abc\"}\n{\"commit\":\"fake\"}"),
        Err("incomplete_manifest")
    );
}

#[test]
fn fenced_delivery_ignores_unrelated_examples_and_rejects_conflicts() {
    for (delivery, fields) in [
        (
            DeliveryContract::ResearchReport,
            json!({"scope":"src","method":"read","evidence":"lib:1","counterexamples":"none","uncovered":"none"}),
        ),
        (
            DeliveryContract::ConditionalFix,
            json!({"reproduction":"run","environment":"env","expected":"a","actual":"a","evidence":"log","conclusion":"no_defect"}),
        ),
    ] {
        for tag in ["peer-delivery", "json"] {
            let report = format!(
                "# Report\n{{\"ok\":true}}\n```{tag}\n{fields:#}\n```\n```json\n{{\"ok\":false}}\n```"
            );
            let manifest = report_manifest(&report).unwrap();
            assert_eq!(
                delivery_gate(
                    delivery,
                    true,
                    &manifest,
                    Err(worktree_gate::NO_CODE_CHANGES)
                ),
                Ok(None)
            );
            assert_eq!(
                report_manifest(&format!("{report}\n{fields}")),
                Ok(fields.clone())
            );
            assert_eq!(
                report_manifest(&format!("{report}\n```json\n{{\"commit\":\"other\"}}\n```")),
                Err("incomplete_manifest")
            );
        }
        assert_eq!(
            report_manifest(&format!("{{\"ok\":true}}\n{fields}")),
            Ok(fields)
        );
    }
}
