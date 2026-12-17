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
            let has_worktree = binding["worktreePath"].is_string();
            let managed = has_worktree || frozen["isolation"] == "worktree";
            let head = match delivery {
                DeliveryContract::ResearchReport => {
                    if has_worktree {
                        crate::worktree::candidate_gate_head(binding)
                    } else {
                        Err(worktree_gate::NO_CODE_CHANGES)
                    }
                }
                DeliveryContract::ConditionalFix => {
                    if managed {
                        crate::worktree::candidate_gate_head(binding)
                    } else {
                        Err(worktree_gate::NO_CODE_CHANGES)
                    }
                }
                DeliveryContract::CodePatch => {
                    if managed {
                        crate::worktree::candidate_gate_head(binding)
                    } else {
                        Err(worktree_gate::INVALID_BINDING)
                    }
                }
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
    let trimmed = body.trim();
    if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(trimmed) {
        return Ok(if v.get("commit").is_some() {
            v
        } else {
            Value::Null
        });
    }
    let mut declared: Option<Value> = None;
    let mut lines = body.lines();
    while let Some(line) = lines.next() {
        let Some(tag) = line.trim().strip_prefix("```") else {
            continue;
        };
        let is_delivery = tag.trim() == "peer-delivery";
        let mut block = String::new();
        for inner in lines.by_ref() {
            if inner.trim() == "```" {
                break;
            }
            if is_delivery {
                block.push_str(inner);
                block.push('\n');
            }
        }
        if !is_delivery {
            continue;
        }
        let Ok(object @ Value::Object(_)) = serde_json::from_str::<Value>(&block) else {
            continue;
        };
        if object.get("commit").is_none() {
            continue;
        }
        if declared.as_ref().is_some_and(|old| old != &object) {
            return Err("commit_mismatch");
        }
        declared = Some(object);
    }
    Ok(declared.unwrap_or(Value::Null))
}
pub(crate) fn delivery_gate(
    delivery: DeliveryContract,
    read_only: bool,
    m: &Value,
    head: Result<String, &'static str>,
) -> Result<Option<String>, &'static str> {
    use worktree_gate::*;
    match delivery {
        DeliveryContract::ResearchReport => match head {
            Err(NO_CODE_CHANGES) => Ok(None),
            Err(code) => Err(code),
            Ok(_) => Err("unexpected_changes"),
        },
        DeliveryContract::ConditionalFix => match head {
            Err(NO_CODE_CHANGES) => Ok(None),
            Err(code) => Err(code),
            Ok(commit) => {
                if read_only {
                    return Err("upgrade_required");
                }
                if m.get("commit").is_some_and(|claimed| *claimed != commit) {
                    return Err("commit_mismatch");
                }
                Ok(Some(commit))
            }
        },
        DeliveryContract::CodePatch => {
            if read_only {
                return Err("upgrade_required");
            }
            let commit = head?;
            if m.get("commit").is_some_and(|claimed| *claimed != commit) {
                return Err("commit_mismatch");
            }
            Ok(Some(commit))
        }
    }
}
#[test]
fn conditional_branches_accept_clean_markdown_and_guard_worktree_facts() {
    let check =
        |read_only, m: &Value, h| delivery_gate(DeliveryContract::ConditionalFix, read_only, m, h);
    let clean = Err(worktree_gate::NO_CODE_CHANGES);
    // Natural Markdown with no JSON manifest passes when no code changes were needed.
    assert_eq!(check(false, &Value::Null, clean.clone()), Ok(None));
    assert_eq!(check(true, &Value::Null, clean.clone()), Ok(None));
    // Managed worktree with clean new commit passes for write runs and rejects read-only / forgery.
    assert_eq!(
        check(false, &Value::Null, Ok("abc".into())),
        Ok(Some("abc".into()))
    );
    assert_eq!(
        check(true, &Value::Null, Ok("abc".into())),
        Err("upgrade_required")
    );
    assert_eq!(
        check(false, &json!({"commit": "fake"}), Ok("abc".into())),
        Err("commit_mismatch")
    );
    // Dirty managed worktree or invalid binding still blocks honestly.
    assert_eq!(
        check(false, &Value::Null, Err(worktree_gate::DIRTY_WORKTREE)),
        Err(worktree_gate::DIRTY_WORKTREE)
    );
    assert_eq!(
        check(false, &Value::Null, Err(worktree_gate::INVALID_BINDING)),
        Err(worktree_gate::INVALID_BINDING)
    );
}

#[test]
fn research_report_accepts_plain_markdown_and_guards_managed_worktree() {
    for read_only in [true, false] {
        let check = |m: &Value, h| delivery_gate(DeliveryContract::ResearchReport, read_only, m, h);
        assert_eq!(
            check(&Value::Null, Err(worktree_gate::NO_CODE_CHANGES)),
            Ok(None)
        );
        // Legacy JSON manifests still pass without error.
        let legacy = json!({"scope":"src","method":"read_file","evidence":"src/lib.rs:1","counterexamples":"none","uncovered":"none"});
        assert_eq!(
            check(&legacy, Err(worktree_gate::NO_CODE_CHANGES)),
            Ok(None)
        );
        // Managed worktree dirty or unexpected commit still blocks.
        assert_eq!(
            check(&Value::Null, Err(worktree_gate::DIRTY_WORKTREE)),
            Err(worktree_gate::DIRTY_WORKTREE)
        );
        assert_eq!(
            check(&Value::Null, Ok("unexpected".into())),
            Err("unexpected_changes")
        );
    }
}

#[test]
fn markdown_patch_uses_host_commit_and_rejects_forgery_without_false_positives() {
    let check = |body| {
        report_manifest(body)
            .and_then(|m| delivery_gate(DeliveryContract::CodePatch, false, &m, Ok("abc".into())))
    };
    assert_eq!(check("# Changes\nTests passed."), Ok(Some("abc".into())));
    assert_eq!(check(r#"{"commit":"abc"}"#), Ok(Some("abc".into())));
    // Ordinary JSON example blocks (even containing "commit" or malformed JSON) must never false-trigger.
    assert_eq!(
        check(
            "# Report\nExample API payload:\n```json\n{\"commit\":\"example-sha\",\"ok\":true}\n```\nInline {\"commit\":\"other\"}\n```json\n{not-valid-json\n```"
        ),
        Ok(Some("abc".into()))
    );
    // Explicit peer-delivery commit declaration still catches forgery and conflicts.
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
        check(
            "Changes\n```peer-delivery\n{\"commit\":\"abc\"}\n```\n```peer-delivery\n{\"commit\":\"fake\"}\n```"
        ),
        Err("commit_mismatch")
    );
    // Read-only code_patch is still rejected.
    assert_eq!(
        delivery_gate(
            DeliveryContract::CodePatch,
            true,
            &Value::Null,
            Ok("abc".into())
        ),
        Err("upgrade_required")
    );
}

#[test]
fn research_report_passes_on_dirty_main_repo_with_plain_markdown_and_blocks_error_stub() {
    use crate::supervisor::isolation_tests::{Fixture, commit, git, init};
    let f = Fixture::new();
    init(f.workspace.path());
    // Create a second branch commit AND uncommitted dirty files in the user's main workspace.
    git(f.workspace.path(), &["checkout", "-b", "feature/wip"]);
    std::fs::write(f.workspace.path().join("wip.txt"), "user commit\n").unwrap();
    git(f.workspace.path(), &["add", "wip.txt"]);
    commit(f.workspace.path(), "user local work");
    std::fs::write(
        f.workspace.path().join("uncommitted.txt"),
        "dirty main repo",
    )
    .unwrap();

    let sup = f.host.supervisor();
    let service = crate::matter::MatterService::new(&sup.data_home);
    let parent = f
        .host
        .logical_main(&f.host.profiles().read(&f.scope).unwrap())
        .unwrap();
    let opened = service
        .dispatch_supervised(
            sup,
            &crate::matter::LiveDispatch {
                scope: &f.scope,
                workspace: f.workspace.path(),
                conversation_id: &parent,
                anchors: &["input".to_string()],
                holds_lease: true,
            },
            &json!({
                "operationId": "research-dirty-main",
                "title": "Research on dirty main repo",
                "goal": "Summarize codebase architecture",
                "doneMeans": "Plain Markdown report",
                "specBody": "Investigate module boundaries.",
                "deliveryContract": "research_report",
                "workspaceMode": "read_only",
                "isolation": "none"
            }),
        )
        .unwrap();
    let session = opened["runId"].as_str().unwrap();
    let mut plan = sup.find_plan_by_session(&f.scope, session).unwrap();
    plan["status"] = json!("completed");
    plan["delegationOrigin"]["phase"] = json!("completed");

    // 1. Plain natural Markdown (plus an example ```json block) passes L1 on a dirty main repo!
    let report = "# 调研结论\n\n已核对核心模块边界，无需改动代码。\n\n```json\n{\"commit\": \"example-only\", \"ok\": true}\n```\n";
    crate::matter::record_worker_delivery(&sup.data_home, &mut plan, report);
    assert!(sup.admit_review(&mut plan), "{}", plan["verificationV2"]);
    assert_eq!(
        plan["verificationV2"]["deterministic_gate"],
        json!({"state": "passed"})
    );
    assert_eq!(plan["verificationV2"]["delivery_validity"], json!("valid"));

    // 2. Error envelope stub is still strictly blocked.
    let mut stub_plan = plan.clone();
    crate::matter::record_worker_delivery(&sup.data_home, &mut stub_plan, "⚠ NOT_FOUND (code 404)");
    assert!(!sup.admit_review(&mut stub_plan));
    assert_eq!(
        stub_plan["verificationV2"]["delivery_validity"],
        json!("error_stub_rejected")
    );
    assert_eq!(
        stub_plan["verificationV2"]["deterministic_gate"]["codes"][0],
        json!("invalid_report")
    );
}

#[test]
fn default_research_and_code_patch_settle_without_independent_verifier() {
    use crate::supervisor::isolation_tests::{Fixture, commit, git, init, tree};
    let f = Fixture::new();
    init(f.workspace.path());
    // Dirty the main repository checkout to prove research_report ignores main repo state.
    std::fs::write(f.workspace.path().join("local-dirty.txt"), "uncommitted").unwrap();

    let sup = f.host.supervisor();
    let service = crate::matter::MatterService::new(&sup.data_home);
    let parent = f
        .host
        .logical_main(&f.host.profiles().read(&f.scope).unwrap())
        .unwrap();

    // 1. Plain Markdown research_report on dirty main repo -> skipped verification, never verification_failed.
    let opened_research = service
        .dispatch_supervised(
            sup,
            &crate::matter::LiveDispatch {
                scope: &f.scope,
                workspace: f.workspace.path(),
                conversation_id: &parent,
                anchors: &["input-r".to_string()],
                holds_lease: true,
            },
            &json!({
                "operationId": "e2e-research-clean",
                "title": "Research dirty main",
                "goal": "Inspect repo structure",
                "doneMeans": "Natural Markdown report",
                "specBody": "Summarize project layout.",
                "deliveryContract": "research_report",
                "workspaceMode": "read_only",
                "isolation": "none"
            }),
        )
        .unwrap();
    let r_session = opened_research["runId"].as_str().unwrap();
    let r_lease = peer_store::matter::MatterStore::new(&sup.data_home)
        .acquire_worker_run_lease(
            &f.scope,
            opened_research["matterId"].as_str().unwrap(),
            r_session,
            0,
            chrono::Utc::now().timestamp_millis(),
        )
        .unwrap();
    let mut r_plan = sup.find_plan_by_session(&f.scope, r_session).unwrap();
    assert!(crate::acceptance::independent_verifier_not_required(
        &r_plan
    ));
    r_plan["status"] = json!("completed");
    r_plan["delegationOrigin"]["phase"] = json!("completed");
    crate::matter::record_worker_delivery(
        &sup.data_home,
        &mut r_plan,
        "# 架构调研结论\n\n已核对核心模块边界，主仓本地改动未受影响。",
    );
    assert!(
        sup.admit_review(&mut r_plan),
        "{}",
        r_plan["verificationV2"]
    );
    r_plan["delegationOrigin"]["independentVerifier"] = json!("not_required");
    r_plan["verificationV2"]["semantic_verification"] =
        json!({"state": "skipped", "reason": "read_only_web_evidence"});
    sup.persist_matter_terminal(&mut r_plan, Some(r_lease.fencing_token))
        .unwrap();
    assert!(!crate::session_projection::plan_verification_failed(
        &r_plan
    ));

    // 2. Clean code_patch commit in managed worktree without Peer ToolProvenance (like external engine) passes L1!
    let opened_code = service
        .dispatch_supervised(
            sup,
            &crate::matter::LiveDispatch {
                scope: &f.scope,
                workspace: f.workspace.path(),
                conversation_id: &parent,
                anchors: &["input-c".to_string()],
                holds_lease: true,
            },
            &json!({
                "operationId": "e2e-code-clean",
                "title": "Code patch managed worktree",
                "goal": "Add feature file",
                "doneMeans": "Clean commit in managed worktree",
                "specBody": "Write feature.txt and commit.",
                "deliveryContract": "code_patch",
                "isolation": "worktree"
            }),
        )
        .unwrap();
    let c_session = opened_code["runId"].as_str().unwrap();
    let mut c_plan = sup.find_plan_by_session(&f.scope, c_session).unwrap();
    assert!(crate::acceptance::independent_verifier_not_required(
        &c_plan
    ));
    let wt = tree(&c_plan["deliveryBinding"]).to_owned();
    std::fs::write(wt.join("feature.txt"), "implemented\n").unwrap();
    git(&wt, &["add", "feature.txt"]);
    commit(&wt, "add feature");
    c_plan["status"] = json!("completed");
    c_plan["delegationOrigin"]["phase"] = json!("completed");
    crate::matter::record_worker_delivery(
        &sup.data_home,
        &mut c_plan,
        "# 改动说明\n\n已新增 `feature.txt` 并完成提交。",
    );
    assert!(
        sup.admit_review(&mut c_plan),
        "{}",
        c_plan["verificationV2"]
    );
    assert_eq!(
        c_plan["verificationV2"]["deterministic_gate"],
        json!({"state": "passed"})
    );
}
