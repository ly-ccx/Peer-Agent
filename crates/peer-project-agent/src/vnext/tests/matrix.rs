use super::*;
use peer_protocol::verification::worktree_gate::*;
use std::collections::HashSet;
struct Native {
    ids: HashSet<String>,
    report: String,
    bad: u8,
}
impl SessionTransport for Native {
    fn open_new(
        &mut self,
        s: &Session,
        rules: &str,
        facts: &[String],
        emit: &mut dyn FnMut(Event),
    ) -> Result<()> {
        assert!(self.ids.insert(s.native_session_id.clone()));
        assert_ne!(s.native_session_id, "foreground");
        assert_eq!(rules, "host rules");
        assert!(facts.join("").contains("sentinel-m"));
        use Event::*;
        emit(Started(if self.bad == 7 {
            "foreground".into()
        } else {
            s.native_session_id.clone()
        }));
        emit(Handoff(self.report.clone()));
        match self.bad {
            1 => return Ok(()),
            2 => emit(AcpStop {
                reason: "refusal".into(),
            }),
            3 => emit(AcpStop {
                reason: "unknown".into(),
            }),
            4 => emit(ProtocolError),
            _ => emit(match s.engine_id {
                Engine::PeerCore => PeerCompleted,
                Engine::Codex => CodexCompleted {
                    error: self.bad == 8,
                },
                Engine::ClaudeCode => ClaudeResult {
                    success: self.bad != 8,
                },
                Engine::AcpOpenCode | Engine::AcpGemini => AcpStop {
                    reason: "end_turn".into(),
                },
            }),
        }
        if self.bad != 6 {
            emit(Exit(i32::from(self.bad == 5)))
        }
        Ok(())
    }
}
#[test]
fn r07_orthogonal_contracts_5_engines() {
    use DeliveryContract::*;
    use Engine::*;
    use ReviewState::*;
    let mut native = ProtocolAdapter(Native {
        ids: HashSet::new(),
        report: String::new(),
        bad: 0,
    });
    let research =
        "# Research Report\n\nChecked core module boundaries; no code changes required.\n";
    let conditional_markdown = "# Investigation\n\nChecked behavior; no defect found.\n";
    let clean = Err(NO_CODE_CHANGES);
    let dirty = Err(DIRTY_WORKTREE);
    let patch = Ok("a".repeat(40));
    let mut combos = 0;
    for (engine, id) in [
        (PeerCore, "peer"),
        (Codex, "codex"),
        (ClaudeCode, "claude_code"),
        (AcpOpenCode, "opencode"),
        (AcpGemini, "gemini_cli"),
    ] {
        let (_dir, mut k, l) = fixture(id);
        let result_id = k.settle_run(op("settle"), R, evidence()).unwrap();
        let ctx = claim(&mut k, &l, 100);
        for contract in [ResearchReport, ConditionalFix, CodePatch] {
            for read_only in [true, false] {
                for worktree in [true, false] {
                    combos += 1;
                    let d = Delivery {
                        contract,
                        read_only,
                        worktree,
                    };
                    let write = !read_only && worktree;
                    let cases = match contract {
                        ResearchReport => vec![
                            (research.to_string(), clean.clone(), true),
                            // Dirty main repo never blocks non-worktree research_report; dirty managed worktree does.
                            (research.to_string(), dirty.clone(), !worktree),
                            (String::new(), clean.clone(), false),
                            (json!({"error":"stub"}).to_string(), clean.clone(), false),
                        ],
                        ConditionalFix => vec![
                            // Clean markdown with no code changes passes when admitted (read_only or worktree).
                            (
                                conditional_markdown.to_string(),
                                clean.clone(),
                                read_only || worktree,
                            ),
                            // Clean commit in managed worktree passes for write runs; non-worktree read-only ignores git head.
                            (
                                conditional_markdown.to_string(),
                                patch.clone(),
                                write || (read_only && !worktree),
                            ),
                            // Dirty managed worktree blocks; non-worktree read-only ignores main repo dirty state.
                            (
                                conditional_markdown.to_string(),
                                dirty.clone(),
                                read_only && !worktree,
                            ),
                            // Forged explicit peer-delivery commit blocks when a managed worktree commit exists;
                            // non-worktree read-only never inspects git commits.
                            (
                                "# Fix\n```peer-delivery\n{\"commit\":\"forged\"}\n```".to_string(),
                                patch.clone(),
                                read_only && !worktree,
                            ),
                        ],
                        CodePatch => vec![
                            ("patch".into(), clean.clone(), false),
                            ("patch".into(), dirty.clone(), false),
                            ("untracked".into(), dirty.clone(), false),
                            ("tested".into(), patch.clone(), write),
                        ],
                    };
                    for (report, head, pass) in cases {
                        native.0.report = report;
                        let c = execute(engine, &mut native, &ctx).unwrap();
                        assert_eq!(c.session.manifest_id, id);
                        for review in [Passed, Rejected, InfraUnavailable, Skipped] {
                            let mut calls = 0;
                            let v = c.inspect(d, head.clone(), |_| {
                                calls += 1;
                                review
                            });
                            assert_eq!(calls, usize::from(pass));
                            assert_eq!(v.l2, pass.then_some(review));
                            assert_eq!(v.l1 == GateState::Blocked, !pass);
                            if contract == CodePatch && write && head == clean {
                                assert_eq!(v.reason_codes, [NO_CODE_CHANGES]);
                            }
                        }
                        if contract == ResearchReport && pass {
                            assert_eq!(
                                c.inspect(
                                    Delivery {
                                        contract: CodePatch,
                                        read_only: false,
                                        worktree: true
                                    },
                                    clean.clone(),
                                    |_| panic!()
                                )
                                .l1,
                                GateState::Blocked
                            )
                        }
                    }
                }
            }
        }
        for bad in 1..=7 {
            native.0.bad = bad;
            assert!(execute(engine, &mut native, &ctx).is_err());
        }
        if matches!(engine, Codex | ClaudeCode) {
            native.0.bad = 8;
            assert!(execute(engine, &mut native, &ctx).is_err());
        }
        native.0.bad = 0;
        let candidate = execute(engine, &mut native, &ctx).unwrap();
        let mut h = VNextHost {
            kernel: k,
            hook: (),
        };
        for (i, verdict) in [Passed, Rejected, InfraUnavailable, Skipped]
            .into_iter()
            .enumerate()
        {
            let review = candidate.inspect(
                Delivery {
                    contract: CodePatch,
                    read_only: false,
                    worktree: true,
                },
                patch.clone(),
                |_| verdict,
            );
            let version = snap(&h.kernel, &l).results[0].version;
            h.record_review(
                op(&format!("review-{i}")),
                SETTLED,
                &result_id,
                version,
                &review,
            )
            .unwrap();
            assert_eq!(
                projection(&h.kernel, &l).items[0].verification.l2,
                Some(verdict)
            );
        }
        assert_eq!(
            ctx.revalidate(&h.kernel, target(), &Files, 100),
            Err(VNextError::Conflict)
        );
        let s = candidate.session;
        println!(
            "R07 seed=7 {engine:?} manifest={} v{} isolation={} invalid streams=7 rejected",
            s.manifest_id, s.manifest_version, s.isolation_mode
        );
    }
    assert_eq!(combos, 60);
    println!(
        "R07 combinations={combos}, fresh sessions={}, blocked L2 calls=0",
        native.0.ids.len()
    );
}
