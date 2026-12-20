#![forbid(unsafe_code)]

use peer_protocol::{
    ExecutionResourceOwner, ExecutionResourceScope, JsonLimits, decode_json_bounded,
};
use peer_runtime::model::{ModelError, SameProviderRetryPolicy};
use peer_runtime::system_context::{assemble_work_context, instructions::ProjectInstructions};
use peer_store::{ExecutionResourceStore, OwnedResourceClaim, ResourceAcquire, ResourceError};
use proptest::prelude::*;
use serde_json::json;
use std::{fs, time::Duration};
const AT: &str = "2026-12-04T00:00:00Z";

fn take(outcome: ResourceAcquire) -> OwnedResourceClaim {
    match outcome {
        ResourceAcquire::Acquired(claim) => claim,
        ResourceAcquire::Blocked(blocker) => panic!("unexpected blocker {blocker:?}"),
    }
}

proptest! {
    // A3/C3. Two owners can hold disjoint directories. Late callbacks on the
    // retired epoch may not release its successor. A retained row with no live
    // process is reaped on the next acquire and keeps its close receipt.
    #[test]
    fn property_io_claim_epochs_and_unknown_recovery(
        swapped in any::<bool>(),
        stale in prop::collection::vec(any::<bool>(),1..4),
        epoch in 1u32..1000,
    ) {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("store");
        fs::create_dir(&home).unwrap();
        let scopes = ["left", "right"].map(|name| {
            let path = root.path().join(name);
            fs::create_dir(&path).unwrap();
            ExecutionResourceScope::Directory {
                path: path.to_str().unwrap().into(),
            }
        });
        let owner = |repo: usize, rev: u32| ExecutionResourceOwner::DirectTurn {
            workspace_id: format!("ws-{repo}"),
            conversation_id: "chat".into(),
            turn_id: format!("t-{rev}"),
            tool_call_id: "tool".into(),
            host_epoch: format!("owner-{rev}"),
        };
        let a = usize::from(swapped);
        let b = 1 - a;
        let mut store = ExecutionResourceStore::open_or_initialize(&home).unwrap();
        let first = take(
            store
                .acquire_owned(owner(a, epoch), std::slice::from_ref(&scopes[a]), None, AT)
                .unwrap(),
        );
        let parallel = take(
            store
                .acquire_owned(owner(b, epoch), std::slice::from_ref(&scopes[b]), None, AT)
                .unwrap(),
        );
        store.finish_owned(&first, AT).unwrap();
        let next = take(
            store
                .acquire_owned(
                    owner(a, epoch + 1),
                    std::slice::from_ref(&scopes[a]),
                    None,
                    AT,
                )
                .unwrap(),
        );
        for cancel in stale {
            let late = if cancel {
                store.finish_owned(&first, AT)
            } else {
                store.retain_owned_unknown(&first, AT)
            };
            prop_assert_eq!(late, Err(ResourceError::ReceiptStale));
            store.admit_owned(&next).unwrap();
            store.admit_owned(&parallel).unwrap();
        }
        store.dispatch_owned(&next, AT).unwrap();
        store.retain_owned_unknown(&next, AT).unwrap();
        store.finish_owned(&parallel, AT).unwrap();
        drop(store);
        for _ in 0..2 {
            let mut reopened = ExecutionResourceStore::open_or_initialize(&home).unwrap();
            let attempted = reopened
                .acquire_owned(
                    owner(a, epoch + 2),
                    std::slice::from_ref(&scopes[a]),
                    None,
                    AT,
                )
                .unwrap();
            let ResourceAcquire::Acquired(fresh) = attempted else {
                panic!("dead retained claim must be reaped before it blocks")
            };
            let audit = reopened.stored_release(next.id()).unwrap().unwrap();
            prop_assert_eq!(
                audit["releaseReason"].as_str(),
                Some("owner_dead_auto_reaped")
            );
            prop_assert_eq!(audit["state"].as_str(), Some("released"));
            reopened.finish_owned(&fresh, AT).unwrap();
        }
    }

    #[test]
    fn property_same_provider_retry_bounds(
        elapsed in 0u64..61_000,
        retry_after in prop::option::of(0u64..16_000),
        permanent in any::<bool>(),
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async {
                let mut policy = SameProviderRetryPolicy::with_jitter(vec![500, 1500, 3000], || 0);
                let mut error = ModelError::new("model_timeout");
                let start = tokio::time::Instant::now();
                let first = policy.next_retry(&error).unwrap();
                prop_assert_eq!(first.deadline, start + Duration::from_secs(60));
                tokio::time::advance(Duration::from_millis(elapsed)).await;
                if permanent {
                    error = ModelError::new(ModelError::AUTH_REJECTED);
                }
                error.retry_after_ms = retry_after;
                for (index, base) in [1500, 3000].into_iter().enumerate() {
                    let delay = retry_after.unwrap_or(base);
                    let permitted = !permanent && delay <= 15_000 && elapsed + delay < 60_000;
                    let proposal = policy.next_retry(&error);
                    prop_assert_eq!(proposal.is_some(), permitted);
                    if let Some(proposal) = proposal {
                        prop_assert_eq!(proposal.notice.delay_ms, delay);
                        prop_assert_eq!(proposal.notice.attempt, index as u32 + 3);
                        prop_assert_eq!(proposal.deadline, first.deadline);
                    } else {
                        break;
                    }
                }
                prop_assert!(policy.next_retry(&ModelError::new("CANCELLED")).is_none());
                Ok(())
            })?;
    }

    #[test]
    fn property_context_sources_isolate_factual_output(
        label in "[a-z界]{1,16}",
    ) {
        let fact = format!("fact-{label}");
        let assemble = |output: &str| {
            assemble_work_context(
                "workspace",
                "openai",
                "model",
                &json!({"planId":"p","output":output}),
                AT,
                &ProjectInstructions::default(),
            )
            .unwrap()
        };
        let old = assemble("old");
        let new = assemble(&fact);
        let sections = new["sections"].as_array().unwrap();
        prop_assert_eq!(
            sections
                .iter()
                .filter(|section| section["id"] == "native.goal-execution")
                .count(),
            1
        );
        prop_assert_eq!(sections.len(), old["sections"].as_array().unwrap().len());
        for (section, previous) in sections.iter().zip(old["sections"].as_array().unwrap()) {
            if section["id"] == "native.goal-execution" {
                prop_assert_eq!(&section["layer"], "L7_CONTINUITY");
                prop_assert!(section["content"].as_str().unwrap().contains(&fact));
                prop_assert_eq!(&section["source"], &previous["source"]);
            } else {
                prop_assert_eq!(section, previous);
            }
        }
    }

    #[test]
    fn property_bounded_json_bytes_and_nodes(
        count in 1usize..14,
        text in "[a-z界🙂]{1,8}",
        delta in -1isize..=1,
        bytes_first in any::<bool>(),
    ) {
        let encoded = serde_json::to_vec(&vec![text; count]).unwrap();
        let bytes = if bytes_first {
            encoded.len().saturating_add_signed(delta)
        } else {
            encoded.len()
        };
        let nodes = if bytes_first {
            1 + count
        } else {
            (1 + count).saturating_add_signed(delta)
        };
        let decoded = decode_json_bounded(
            &encoded,
            JsonLimits {
                bytes,
                nodes,
                depth: 4,
                string_bytes: encoded.len(),
            },
        );
        prop_assert_eq!(decoded.is_ok(), delta >= 0);
    }
}

proptest! {
    // G1. Each observation has a stable ID and amount. Reordering and
    // replay through a reopened ledger must agree with the unique-ID sum.
    #[test]
    #[ignore = "Nightly builds and replays both orderings of a fresh usage ledger"]
    fn property_nightly_usage_replay_counts_unique_requests(
        first in 1u64..32,
        second in 1u64..32,
        order in any::<bool>(),
    ) {
        use peer_protocol::{RuntimeTurnUsage, UsageAmounts};
        use peer_store::ConversationStore;
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("conversations");
        fs::create_dir(&logs).unwrap();
        fs::write(logs.join("index.jsonl"), b"{\"id\":\"chat\"}\n").unwrap();
        let mut seen = std::collections::BTreeMap::new();
        for k in [order, !order, order] {
            let tokens = if k { first } else { second };
            let id = if k { "one" } else { "two" };
            let usage = RuntimeTurnUsage {
                provider_request_count: 1,
                amounts: UsageAmounts {
                    input_tokens: tokens,
                    total_tokens: tokens,
                    ..Default::default()
                },
                request_breakdown: vec![],
            };
            let result = ConversationStore::new(dir.path())
                .record_runtime_turn_usage("chat", &usage, &json!({"id":id,"at":AT}), None)
                .unwrap()
                .unwrap();
            seen.insert(id, tokens);
            prop_assert!(result["pending"] == true);
            let result = pending_totals(dir.path());
            prop_assert_eq!(
                &result["lifetimeUsage"]["totalTokens"],
                &json!(seen.values().sum::<u64>())
            );
            prop_assert_eq!(
                &result["lifetimeUsage"]["runtimeTurnCount"],
                &json!(seen.len())
            );
        }
    }
}

proptest! {
    #[test]
    fn property_cancellation_is_generation_scoped(
        epoch in 1u32..1024,
        reverse in any::<bool>(),
        confirmed in any::<bool>(),
    ) {
        use peer_protocol::SessionExecutionIdentity;
        use peer_runtime::live_execution::{ExecutionRegistry, Ownership};
        let registry = ExecutionRegistry::default();
        let identity = |n| SessionExecutionIdentity {
            plan_id: "p".into(),
            session_id: "s".into(),
            execution_epoch: format!("epoch-{n}"),
            goal_revision: None,
            generation: None,
        };
        let old = identity(epoch);
        let new = identity(epoch + 1);
        let first = registry.begin(&old).unwrap();
        let second = registry.begin(&new).unwrap();
        let (stopped, live, target, survivor) = if reverse {
            (&new, &old, second, first)
        } else {
            (&old, &new, first, second)
        };
        registry.close_admission(stopped).unwrap();
        prop_assert!(target.cancellation().is_cancelled());
        prop_assert!(!survivor.cancellation().is_cancelled());
        if confirmed {
            target.finish();
        } else {
            drop(target);
        }
        for _ in 0..2 {
            prop_assert_eq!(
                registry.ownership(stopped).unwrap(),
                if confirmed {
                    Ownership::Ended
                } else {
                    Ownership::Unknown
                }
            );
            prop_assert!(registry.begin(stopped).is_err());
            prop_assert!(registry.admission_open(live).unwrap());
        }
        survivor.finish();
    }
}

/// The provider counts every prepare. An excluded alias cannot reach its first
/// instruction, even when the model supplies a well-formed call by that name.
struct CountPrepare(std::rc::Rc<std::cell::Cell<usize>>);

impl peer_runtime::providers::CapabilityProvider for CountPrepare {
    fn manifests(&self) -> Vec<(String, serde_json::Value)> {
        ["alpha", "beta", "gamma"]
            .map(|name| {
                (
                    name.into(),
                    json!({"capabilityId":format!("fixture.{name}"),"modeScopes":["chat"]}),
                )
            })
            .into()
    }

    fn prepare(
        &mut self,
        _: &str,
        _: serde_json::Value,
        _: &std::path::Path,
        _: &std::path::Path,
    ) -> Result<
        Box<dyn peer_runtime::providers::PreparedEffect>,
        peer_runtime::capability::CapabilityError,
    > {
        self.0.set(self.0.get() + 1);
        Err(peer_runtime::capability::CapabilityError(
            "fixture_observed_prepare",
        ))
    }
}

proptest! {
    #[test]
    fn property_projection_subset_precedes_provider(
        mask in 0u8..8,
        chat in any::<bool>(),
        which in 0usize..3,
    ) {
        use peer_runtime::providers::{ProviderRegistry, RuntimeMode};
        let attempts = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut providers = ProviderRegistry::default();
        providers.register(Box::new(CountPrepare(attempts.clone())));
        let names = ["alpha", "beta", "gamma"];
        let allowed: Vec<_> = names
            .iter()
            .enumerate()
            .filter(|(bit, _)| mask & (1 << bit) != 0)
            .map(|(_, name)| format!("fixture.{name}"))
            .collect();
        let mode = if chat {
            RuntimeMode::Chat
        } else {
            RuntimeMode::Plan
        };
        let projection = providers.project_for_mode(mode, Some(&allowed)).unwrap();
        let expected = chat && mask & (1 << which) != 0;
        let path = std::path::Path::new(".");
        let result = providers.prepare(&projection, names[which], json!({}), path, path);
        prop_assert_eq!(attempts.get(), usize::from(expected));
        prop_assert_eq!(
            result.err().unwrap().0,
            if expected {
                "fixture_observed_prepare"
            } else {
                "tool_not_projected"
            }
        );
    }
}

// G1. Snapshot five published identities once, then issue a sixth request
// through the store against an independent copy for each generated case.
#[test]
fn property_io_five_plus_one_counts_unique_matter() {
    use peer_store::matter::{MATTER_DATABASE, MatterGroup, MatterStore, MatterStoreError};
    use peer_store::{HostIdentity, HostLeaseStore, HostSurface, matter::v10::MatterKernelV10};
    const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
    let admit = |home: &std::path::Path| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let host = HostIdentity::new("test-host", HostSurface::Tui, std::process::id(), "fixture")
            .unwrap();
        HostLeaseStore::new(home)
            .acquire("scope", &host, now)
            .unwrap();
        let mut kernel = MatterKernelV10::open_live(home).unwrap();
        kernel.register_bot("scope", BOT).unwrap();
        let state = kernel.workspace_writer_state("scope").unwrap().unwrap();
        kernel
            .acquire_or_renew_workspace_lease(
                "scope",
                host.host_id(),
                Some(state.generation),
                now,
                600_000,
            )
            .unwrap();
    };
    let store = |home: &std::path::Path| {
        MatterStore::new(home).with_registration(|_, _| Some(BOT.to_owned()))
    };
    let initial = tempfile::tempdir().unwrap();
    admit(initial.path());
    let create = |home: &std::path::Path, id: &str| {
        store(home).mutate("scope",id,&json!({"title":id}),|tx| {
            tx.create(id,json!({"revision":1,"briefRevision":1,"status":"pending","title":id,
                "goal":"goal","doneMeans":"done","origin":{"kind":"explicit_user","ref":"request"},"cancelSettling":false,"deliveryHistory":[],
                "needsYou":false,"createdAt":AT,"updatedAt":AT,"lastEffectiveChangeAt":AT}))
        }).unwrap()
    };
    let ids = ["id-0", "id-1", "id-2", "id-3", "id-4"];
    for id in ids {
        assert!(!create(initial.path(), id).replay);
    }
    // The store uses NO_CKPT_ON_CLOSE. A quiescent snapshot includes its WAL.
    let source = initial.path().join(MATTER_DATABASE);
    let wal = source.with_extension("sqlite-wal");
    proptest!(|(alias in 0usize..5, distinct in any::<bool>(), suffix in "[a-z]{1,8}")| {
        let home = tempfile::tempdir().unwrap();
        let db = home.path().join(MATTER_DATABASE);
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        fs::copy(&source, &db).unwrap();
        if wal.exists() {
            fs::copy(&wal, db.with_extension("sqlite-wal")).unwrap();
        }
        admit(home.path());
        let fresh = format!("id-5-{suffix}");
        let sixth = if distinct { fresh.as_str() } else { ids[alias] };
        let mut unique: std::collections::BTreeSet<_> = ids.into_iter().collect();
        let existed = !unique.insert(sixth);
        prop_assert_eq!(create(home.path(), sixth).replay, existed);
        let (counts, preview, full) = store(home.path())
            .read("scope", |read| {
                let read = read.unwrap();
                Ok::<_, MatterStoreError>((
                    read.counts()?,
                    read.list(MatterGroup::Active, None, 5)?,
                    read.list(MatterGroup::Active, None, 6)?,
                ))
            })
            .unwrap();
        let expected: Vec<_> = unique.iter().rev().copied().collect();
        let observed: Vec<_> = full
            .iter()
            .map(|row| row["matterId"].as_str().unwrap())
            .collect();
        prop_assert_eq!(observed, expected);
        prop_assert_eq!(counts.0 as usize, unique.len());
        prop_assert_eq!(preview.as_slice(), &full[..5]);
        prop_assert_eq!(counts.0 as usize - preview.len(), usize::from(distinct));
    });
}

// G1. Seed real accounting receipts and assert the independently computed sum
// after any replay. The Nightly companion also generates fresh writes per case.
#[test]
fn property_io_usage_replay_after_history_compaction() {
    use peer_protocol::{RuntimeTurnUsage, UsageAmounts};
    use peer_store::ConversationStore;
    let home = tempfile::tempdir().unwrap();
    let logs = home.path().join("conversations");
    fs::create_dir(&logs).unwrap();
    fs::write(logs.join("index.jsonl"), b"{\"id\":\"chat\"}\n").unwrap();
    let charges = [2, 3, 5, 7, 11];
    let record = |index: usize| {
        let amount = charges[index];
        let usage = RuntimeTurnUsage {
            provider_request_count: 1,
            amounts: UsageAmounts {
                input_tokens: amount,
                total_tokens: amount,
                ..Default::default()
            },
            request_breakdown: vec![],
        };
        ConversationStore::new(home.path())
            .record_runtime_turn_usage(
                "chat",
                &usage,
                &json!({"id":format!("turn-{index}"),"at":AT}),
                None,
            )
            .unwrap()
            .unwrap()
    };
    for index in 0..charges.len() {
        assert_eq!(
            {
                record(index);
                pending_totals(home.path())["lifetimeUsage"]["totalTokens"].clone()
            },
            charges[..=index].iter().sum::<u64>()
        );
    }
    proptest!(|(index in 0usize..5, summary in "[a-z界🙂]{1,15}")| {
        let compact = json!({"id":"summary","role":"user","_compaction":{"summary":summary}});
        fs::write(logs.join("chat.jsonl"), format!("{compact}\n")).unwrap();
        let result = record(index);
        prop_assert_eq!(&pending_totals(home.path())["lifetimeUsage"]["totalTokens"], &json!(28));
        prop_assert_eq!(&pending_totals(home.path())["lifetimeUsage"]["runtimeTurnCount"], &json!(5));
        prop_assert_eq!(&result["ledgerRow"]["totalTokens"], &json!(charges[index]));
    });
}

// Send individual HTTP chunks, including chunks ending inside a UTF-8 scalar.
// The transport receives opaque bytes until a complete SSE event is available.
async fn reply_with_chunks(listener: &tokio::net::TcpListener, body: &[u8], sizes: &[usize]) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let (socket, _) = listener.accept().await.unwrap();
    let mut reader = BufReader::new(socket);
    let mut content_length = None;
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).await.unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        if let Some((header, value)) = line.split_once(':')
            && header.eq_ignore_ascii_case("content-length")
        {
            content_length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let mut request = vec![0; content_length.unwrap()];
    reader.read_exact(&mut request).await.unwrap();
    let mut socket = reader.into_inner();
    let mut response = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
    let mut offset = 0;
    for size in sizes.iter().cycle() {
        if offset == body.len() {
            break;
        }
        let end = offset.saturating_add(*size).min(body.len());
        response.extend_from_slice(format!("{:x}\r\n", end - offset).as_bytes());
        response.extend_from_slice(&body[offset..end]);
        response.extend_from_slice(b"\r\n");
        offset = end;
    }
    response.extend_from_slice(b"0\r\n\r\n");
    socket.write_all(&response).await.unwrap();
}

proptest! {
    #[test]
    fn property_model_stream_http_chunks_and_truncated_eof(
        text in "[a-z界🙂]{1,12}",
        widths in prop::collection::vec(1usize..24,1..9),
        cut in any::<usize>(),
    ) {
        use peer_runtime::model::{ModelConfig, NativeModel, wire::Wire};
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        executor.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let model = NativeModel::new(ModelConfig {
                endpoint: format!("http://{}/chat/completions", listener.local_addr().unwrap()),
                model:"model".into(), provider:"openai".into(), wire:Wire::Chat, generation:Default::default(),
            }, None, Duration::from_secs(5)).unwrap();
            let content = format!("界🙂{text}");
            let args = json!({"text":content});
            let delta = json!({"choices":[{"index":0,"delta":{"content":content,"tool_calls":[{"index":0,"id":"call","type":"function","function":{"name":"lookup","arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]});
            let stream = format!("data: {delta}\r\n\r\ndata: [DONE]\n\n");
            let bytes = stream.as_bytes();
            let history = json!({"messages":[{"role":"user","content":"sample"}]});
            let tools = json!([]);
            let cancel = peer_runtime::CancellationToken::new();
            for (body, chunks) in [(bytes, &[usize::MAX][..]), (bytes, &widths), (&bytes[..cut % bytes.len()], &widths)] {
                let roundtrip = async {
                    tokio::join!(reply_with_chunks(&listener, body, chunks), model.turn("context", &history, &tools, &cancel)).1
                };
                let result = tokio::time::timeout(Duration::from_secs(8), roundtrip).await.unwrap();
                if body.len() < bytes.len() {
                    prop_assert!(result.is_err());
                } else {
                    let turn = result.unwrap();
                    prop_assert_eq!(&turn.content, &content);
                    prop_assert_eq!(turn.calls.len(), 1);
                    prop_assert_eq!(&turn.calls[0].arguments, &args);
                    prop_assert_eq!(&turn.calls[0].name, "lookup");
                }
            }
            Ok(())
        })?;
    }
}

proptest! {
    // A3. A receipt belongs to exactly one (repository, generation). Retired
    // receipts remain in the harness so that a late release is a real call.
    #[test]
    #[ignore = "Nightly verifies both resource owners after each transition"]
    fn property_nightly_claim_ledger(
        actions in prop::collection::vec((0usize..2,0usize..2,any::<bool>()),3..15),
    ) {
        let home = tempfile::tempdir().unwrap();
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let scopes = dirs
            .each_ref()
            .map(|dir| ExecutionResourceScope::Directory {
                path: dir.path().to_str().unwrap().into(),
            });
        let mut store = ExecutionResourceStore::open_or_initialize(home.path()).unwrap();
        let mut owners = [None; 2];
        let mut receipts = std::collections::BTreeMap::new();
        for (repo, epoch, release) in actions {
            let key = (repo, epoch);
            if release {
                if let Some(receipt) = receipts.get(&key) {
                    let ended = store.finish_owned(receipt, AT);
                    if owners[repo] == Some(epoch) {
                        ended.unwrap();
                        owners[repo] = None;
                    } else {
                        prop_assert_eq!(ended, Err(ResourceError::ReceiptStale));
                    }
                }
            } else {
                let owner = ExecutionResourceOwner::DirectTurn {
                    workspace_id: format!("repo-{repo}"),
                    conversation_id: "chat".into(),
                    turn_id: format!("turn-{epoch}"),
                    tool_call_id: "test".into(),
                    host_epoch: format!("epoch-{epoch}"),
                };
                let actual = store
                    .acquire_owned(owner, std::slice::from_ref(&scopes[repo]), None, AT)
                    .unwrap();
                if owners[repo].is_some() {
                    prop_assert!(matches!(actual, ResourceAcquire::Blocked(_)));
                } else {
                    receipts.insert(key, take(actual));
                    owners[repo] = Some(epoch);
                }
            }
            for (index, scope) in scopes.iter().enumerate() {
                let observed = store
                    .inspect_owned_resources(std::slice::from_ref(scope))
                    .unwrap();
                let expected = owners[index].map(|generation| receipts[&(index, generation)].id());
                prop_assert_eq!(
                    observed.as_ref().map(|fact| fact.claim_id.as_str()),
                    expected
                );
            }
        }
    }
}

proptest! {
    #[test]
    fn property_cancelled_backoff_admits_no_retry(
        delay in 1u64..2000,
        cutoff in any::<u16>(),
    ) {
        use peer_runtime::model::{ModelConfig, NativeModel, wire::Wire};
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        executor.block_on(async {
            let model = NativeModel::new(
                ModelConfig {
                    endpoint: "http://127.0.0.1/".into(),
                    model: "test".into(),
                    provider: "fixture".into(),
                    wire: Wire::Chat,
                    generation: Default::default(),
                },
                None,
                Duration::from_secs(1),
            )
            .unwrap();
            let mut policy = SameProviderRetryPolicy::with_jitter(vec![delay], || 0);
            let ready = policy
                .next_retry(&ModelError::new("model_timeout"))
                .unwrap();
            let cancel = peer_runtime::CancellationToken::new();
            let waiting = model.wait_for_retry(&ready, &cancel);
            tokio::pin!(waiting);
            let at = Duration::from_millis(u64::from(cutoff) % delay);
            tokio::select! {
                biased;
                _ = &mut waiting => return Err(TestCaseError::fail("admitted before its delay")),
                _ = tokio::time::sleep(at) => cancel.cancel(),
            }
            prop_assert_eq!(waiting.await.unwrap_err().code, "CANCELLED");
            prop_assert!(
                policy
                    .next_retry(&ModelError::new(ModelError::AUTH_REJECTED))
                    .is_none()
            );
            Ok(())
        })?;
    }
}

proptest! {
    // I1. Resolve a versioned channel with model-level overrides, then feed the
    // normalized declaration back through the public resolver.
    #[test]
    fn property_model_configuration_normalization_preserves_explicit_fields(
        effort in "[a-z]{1,12}",
        tokens in 1u32..32_768,
        vision in any::<bool>(),
        privacy in any::<bool>(),
        fast in any::<bool>(),
    ) {
        use peer_runtime::model_config::resolve_model;
        let mut config = json!({"version":2,
            "channels":[{"id":"group","provider":"openai","channelId":"openai","authMethod":"api_key","supportsVision":!vision}],
            "models":[{"id":"group::model","groupId":"group","model":"gpt-4o","maxOutputTokens":tokens,"supportsVision":vision,
                "privacyMode":privacy,"reasoningEffortMap":{" high ":format!("  {effort}  "),"medium":2,"invalid":false}}]});
        let selected = json!({"providerId":"group","modelProviderId":"group::model","modelId":"gpt-4o",
            "family":"openai","reasoningEffort":"high","fastMode":fast});
        let first = resolve_model(&config, &selected).unwrap();
        let expected = json!({"high":effort,"medium":2});
        prop_assert_eq!(
            first.generation.reasoning_effort_map.as_ref(),
            Some(&expected)
        );
        prop_assert_eq!(first.generation.max_output_tokens, Some(f64::from(tokens)));
        prop_assert_eq!(first.generation.supports_vision, vision);
        prop_assert_eq!(first.generation.privacy_mode, privacy);
        prop_assert_eq!(first.generation.fast_mode, fast);
        config["models"][0]["reasoningEffortMap"] =
            first.generation.reasoning_effort_map.clone().unwrap();
        let again = resolve_model(&config, &selected).unwrap();
        prop_assert_eq!(first.generation, again.generation);
        prop_assert_eq!(first.endpoint, again.endpoint);
        prop_assert_eq!(first.model, again.model);
    }
}

fn pending_totals(home: &std::path::Path) -> serde_json::Value {
    let rows = pending::pending_rows(home);
    let sum = rows
        .lines()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line).unwrap()["totalTokens"]
                .as_u64()
                .unwrap()
        })
        .sum::<u64>();
    json!({"lifetimeUsage":{"totalTokens":sum,"runtimeTurnCount":rows.lines().count()}})
}

#[path = "../../peer-store/tests/support/pending.rs"]
mod pending;
