#![forbid(unsafe_code)]

use peer_store::matter::{Activity, MatterStore, MatterStoreError, MatterVersions};
use peer_store::{ConversationStore, NewConversation, StoreError};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::fs;

const AT: &str = "2026-11-14T04:00:00.000Z";

// B2. Generate genuine display-only versions once, then compare the original
// source against arbitrary persisted combinations of display and foreign data.
#[test]
fn property_io_execution_source_checks_display_and_authority() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConversationStore::new(dir.path());
    let id = store
        .create(
            &NewConversation {
                title: "original",
                workspace_path: None,
                mode: "chat",
                created_at: AT,
            },
            None,
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = dir.path().join("conversations/index.jsonl");
    let before = store.read_execution_history(&id).unwrap();
    let mut versions = Vec::new();
    for title in ["renamed", "  界🙂  ", &"word ".repeat(24)] {
        store
            .update_title(&id, title, Some("manual"))
            .unwrap()
            .unwrap();
        versions.push(serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap());
    }
    let before_pin = store.read_execution_history(&id).unwrap();
    store.pin_conversation(&id).unwrap().unwrap();
    versions.push(serde_json::from_slice(&fs::read(&path).unwrap()).unwrap());
    let before_unpin = store.read_execution_history(&id).unwrap();
    store.unpin_conversation(&id).unwrap().unwrap();
    versions.push(serde_json::from_slice(&fs::read(&path).unwrap()).unwrap());
    proptest!(|(variant in 0usize..5, nested in any::<bool>(), field in 0usize..3, tag in "[a-z]{1,10}", alter in any::<bool>())| {
        let mut meta = versions[variant].clone();
        if alter {
            let target = if nested {
                &mut meta["preview"]
            } else {
                &mut meta
            };
            let unknown = format!("future_{tag}");
            let key = ["updatedAt", "runtimeExecution", &unknown][field];
            target[key] = if field == 0 && variant < 3 {
                json!("2000-01-01T00:00:00Z")
            } else {
                json!("foreign")
            };
        }
        fs::write(&path, format!("{meta}\n")).unwrap();
        let source = match variant {
            3 => &before_pin,
            4 => &before_unpin,
            _ => &before,
        };
        prop_assert_eq!(
            store
                .read_execution_history(&id)
                .unwrap()
                .same_execution_source(source),
            !alter
        );
    });
}

proptest! {
    // B3/K1. Materialize the durable byte states on either side of body
    // publication and index publication. Retry from a freshly opened store.
    #[test]
    fn property_io_append_recovery_preserves_prefix_and_revision(
        n in 1usize..6,
        phase in 0u8..4,
        content in "[a-z界🙂]{1,12}",
    ) {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("conversations");
        fs::create_dir(&logs).unwrap();
        let body = logs.join("chat.jsonl");
        let index = logs.join("index.jsonl");
        let prefix: String = (0..n)
            .map(|i| {
                format!(
                    "{}\n",
                    json!({"id":format!("row-{i}"),"role":"user","content":"old"})
                )
            })
            .collect();
        let next = json!({"id":"new","role":"user","content":content});
        let mut bytes = prefix.clone().into_bytes();
        let new_line = format!("{next}\n");
        match phase {
            1 => bytes.extend_from_slice(&new_line.as_bytes()[..new_line.len() - 1]),
            2 | 3 => bytes.extend_from_slice(new_line.as_bytes()),
            _ => (),
        }
        let index_count = n + usize::from(phase == 3);
        let original_index = format!(
            "{}\n",
            json!({"id":"chat","messageCount":index_count,"contentRevision":index_count})
        );
        fs::write(&body, &bytes).unwrap();
        fs::write(&index, &original_index).unwrap();
        let append = || {
            ConversationStore::new(dir.path()).append_message_idempotent("chat", &next, AT, None)
        };
        if phase == 1 {
            prop_assert_eq!(append().unwrap_err(), StoreError::HistoryCorrupt);
            prop_assert_eq!(fs::read(&body).unwrap(), bytes);
            prop_assert_eq!(fs::read_to_string(&index).unwrap(), original_index);
        } else {
            let result = append().unwrap();
            prop_assert_eq!(result.already_committed, phase >= 2);
            let after = fs::read(&body).unwrap();
            prop_assert!(after.starts_with(prefix.as_bytes()));
            prop_assert_eq!(after.iter().filter(|b| **b == b'\n').count(), n + 1);
            let saved_index = fs::read(&index).unwrap();
            let retry = append().unwrap();
            prop_assert!(retry.already_committed);
            prop_assert_eq!(retry.snapshot.history.content_revision, (n + 1) as u64);
            prop_assert_eq!(
                retry.snapshot.source_revision,
                result.snapshot.source_revision
            );
            prop_assert_eq!(fs::read(&body).unwrap(), after);
            prop_assert_eq!(fs::read(&index).unwrap(), saved_index);
        }
    }

    #[test]
    fn property_io_matter_receipts_and_transaction_rollback(
        title in "[A-Z]{1,8}",
        selected in 0usize..2,
        stale in 1u64..4,
    ) {
        let dir = tempfile::tempdir().unwrap();
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let home = dir.path();
        let mut kernel = peer_store::matter::v10::MatterKernelV10::open_live(home).unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let host = peer_store::HostIdentity::new("test-host",peer_store::HostSurface::Tui,std::process::id(),"fixture").unwrap();
        peer_store::HostLeaseStore::new(home).acquire("scope",&host,now).unwrap();
        kernel.register_bot("scope",BOT).unwrap();
        let state = kernel.workspace_writer_state("scope").unwrap().unwrap();
        kernel.acquire_or_renew_workspace_lease("scope",host.host_id(),Some(state.generation),now,600_000).unwrap();
        drop(kernel);
        let open = || MatterStore::new(home).with_registration(|_, _| Some(BOT.to_owned()));
        let store = open();
        let ids = ["first", "second"];
        store.write("scope", |tx| {
            for id in ids {
                let doc = json!({"revision":1,"briefRevision":1,"status":"pending","title":id,"goal":"goal","doneMeans":"done","origin":{"kind":"explicit_user","ref":"op"},"needsYou":false,"cancelSettling":false,"deliveryHistory":[],"createdAt":AT,"updatedAt":AT,"lastEffectiveChangeAt":AT});
                tx.create(id, doc)?;
            }
            Ok::<_, MatterStoreError>(())
        }).unwrap();
        let id = ids[selected];
        let req = json!({"id":id,"title":title});
        let updated = store
            .mutate("scope", "edit", &req, |tx| {
                let mut doc = tx.get(id)?;
                doc["revision"] = json!(2);
                doc["title"] = json!(title);
                tx.replace(
                    id,
                    MatterVersions {
                        revision: 1,
                        brief_revision: Some(1),
                    },
                    &doc,
                )?;
                tx.activity(
                    id,
                    &mut Activity {
                        activity_id: "edit".into(),
                        seq: 0,
                        kind: "comment".into(),
                        actor_kind: "user".into(),
                        body: title.clone(),
                        payload: Value::Null,
                        operation_id: "edit".into(),
                        created_at: AT.into(),
                    },
                )?;
                tx.publish_card(id, "edit", "delivery", &req)?;
                Ok::<_, MatterStoreError>(doc)
            })
            .unwrap();
        let again = open();
        let replay = again
            .mutate::<MatterStoreError>("scope", "edit", &req, |_| panic!("replay ran command"))
            .unwrap();
        prop_assert!(replay.replay);
        prop_assert_eq!(&replay.receipt, &updated.receipt);
        let conflict = again
            .mutate::<MatterStoreError>("scope", "edit", &json!({"title":"different"}), |_| {
                panic!("conflict ran command")
            })
            .unwrap_err();
        prop_assert!(matches!(conflict, MatterStoreError::OperationConflict));
        let failed = again
            .write("scope", |tx| {
                tx.publish_card(id, "edit", "decision_gate", &req)?;
                tx.replace(
                    id,
                    MatterVersions {
                        revision: 2 + stale,
                        brief_revision: None,
                    },
                    &updated.receipt,
                )
            })
            .unwrap_err();
        let rejected = matches!(
            failed,
            MatterStoreError::RevisionConflict { revision: 2, .. }
        );
        prop_assert!(rejected);
        let (edited, other) = again
            .read("scope", |r| {
                let r = r.unwrap();
                Ok::<_, MatterStoreError>((r.get(id)?, r.get(ids[1 - selected])?))
            })
            .unwrap();
        prop_assert_eq!(edited, updated.receipt);
        prop_assert_eq!(&other["revision"], &json!(1));
        let db = rusqlite::Connection::open_with_flags(home.join(peer_store::matter::MATTER_DATABASE),rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let (count,kind,activity,body):(i64,String,String,String)=db.query_row(
            "SELECT count(*),entity_kind,entity_id,json_extract(payload_json,'$.card') FROM timeline_outbox",[],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
        prop_assert_eq!((count,kind.as_str(),activity.as_str()),(1,"delivery","edit"));
        prop_assert_eq!(serde_json::from_str::<Value>(&body).unwrap(),req);
    }
}

// INV-16. Build one immutable receipt history, then sample archived and live
// receipts. All successful replays must leave the current page unchanged.
#[test]
fn property_io_pin_replays_first_receipt() {
    use peer_protocol::pages::PinPage;
    use peer_store::pages::{DocumentPages, PageError};
    let dir = tempfile::tempdir().unwrap();
    let pages = DocumentPages::new(dir.path());
    let request = |n: u64, pinned| PinPage {
        page_id: "p".into(),
        operation_id: format!("op-{n}"),
        group_chat_id: None,
        expected_revision: n,
        pinned,
    };
    for revision in 0..5 {
        let (receipt, changed) = pages.pin(request(revision, revision % 2 == 0)).unwrap();
        assert!(changed);
        assert_eq!(receipt.revision, revision + 1);
    }
    let snapshot = dir.path().join("pages/pins.json");
    let mtime = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    fs::OpenOptions::new()
        .write(true)
        .open(&snapshot)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let published = fs::metadata(&snapshot).unwrap().modified().unwrap();
    proptest!(|(revision in 0u64..5, different in any::<bool>())| {
        let reopened = DocumentPages::new(dir.path());
        let pinned = revision % 2 == 0;
        let result = reopened.pin(request(revision, pinned != different));
        if different {
            prop_assert!(matches!(result, Err(PageError::OperationConflict)));
        } else {
            let (receipt, changed) = result.unwrap();
            prop_assert!(!changed);
            prop_assert_eq!(receipt.pinned, pinned);
            prop_assert_eq!(receipt.revision, revision + 1);
        }
        prop_assert_eq!(reopened.pins().unwrap()["p"].revision, 5);
        prop_assert_eq!(
            fs::metadata(&snapshot).unwrap().modified().unwrap(),
            published
        );
    });
}

proptest! {
    // D1. Each row carries its independently known relation to the target:
    // parent, direct parent, exact leaf, or neighboring component.
    #[test]
    #[ignore = "Nightly permutes and updates complete rule sets"]
    fn property_nightly_vault_rule_precedence(
        ranks in prop::collection::vec((0usize..3,0usize..4,any::<bool>(),any::<u16>()),3..7),
    ) {
        use peer_protocol::{LocalAccessLevel, vault::*};
        use peer_store::PolicyStore;
        use std::cmp::Reverse;
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let project = home.path().join("projects/bot");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("profile.json"),json!({"workspaceId":"bot","displayName":"local","avatar":{},"agentConversationId":"chat"}).to_string()).unwrap();
        let policy = PolicyStore::new(home.path());
        policy
            .initialize(LocalAccessLevel::AskBeforeLocal, AT, None)
            .unwrap();
        let parent = root.path().canonicalize().unwrap();
        let child = parent.join("doc");
        let sibling = parent.join("docs");
        fs::create_dir(&child).unwrap();
        fs::create_dir(&sibling).unwrap();
        let leaf = child.join("x");
        fs::write(&leaf, "x").unwrap();
        let scope = |relation: usize| match relation {
            0 => VaultScopeConstraint::Subtree {
                path: parent.to_str().unwrap().into(),
            },
            1 => VaultScopeConstraint::Subtree {
                path: child.to_str().unwrap().into(),
            },
            2 => VaultScopeConstraint::ExactPath {
                path: leaf.to_str().unwrap().into(),
            },
            _ => VaultScopeConstraint::Subtree {
                path: sibling.to_str().unwrap().into(),
            },
        };
        let mut entries = ranks;
        entries.sort_by_key(|r| r.3);
        let mut candidates = Vec::new();
        let mut updates = Vec::new();
        for (i, (rank, relation, bot, _)) in entries.into_iter().enumerate() {
            let bot = bot || rank == 0;
            let rule = VaultRuleDraft {
                id: None,
                bot_scope: if bot {
                    VaultBotScope::Bot {
                        bot_id: "bot".into(),
                    }
                } else {
                    VaultBotScope::Global
                },
                capability: "local.file.read".into(),
                scope_constraint: scope(relation),
                decision: [
                    VaultRuleDecision::AllowAlways,
                    VaultRuleDecision::AskFirst,
                    VaultRuleDecision::Deny,
                ][rank],
            };
            let (saved, _) = policy
                .upsert_vault_rule(
                    UpsertVaultRule {
                        operation_id: format!("op-{i}"),
                        expected_revision: None,
                        rule: rule.clone(),
                    },
                    Some(&parent),
                    AT,
                )
                .unwrap();
            let mut update = rule;
            update.id = Some(saved.id.clone());
            updates.push((saved.revision, update));
            if relation != 3 {
                candidates.push((rank, relation, bot, Reverse(saved.id)));
            }
        }
        let expected = candidates.into_iter().max().map(|r| r.3.0);
        let actual = policy
            .match_vault_rule("bot", "local.file.read", &scope(2))
            .unwrap();
        prop_assert_eq!(actual.map(|r| r.id), expected.clone());
        // Replay updates in reverse order, retaining the exact same rule IDs.
        for (index, (revision, rule)) in updates.into_iter().rev().enumerate() {
            policy
                .upsert_vault_rule(
                    UpsertVaultRule {
                        operation_id: format!("reverse-{index}"),
                        expected_revision: Some(revision),
                        rule,
                    },
                    Some(&parent),
                    AT,
                )
                .unwrap();
        }
        let reversed = policy
            .match_vault_rule("bot", "local.file.read", &scope(2))
            .unwrap();
        prop_assert_eq!(reversed.map(|r| r.id), expected);
    }
}

// Each generated path chooses its matching subset from the same real rule
// database. Nightly separately mutates whole rule sets and their update order.
#[test]
fn property_io_vault_component_match_and_precedence() {
    use peer_protocol::{LocalAccessLevel, vault::*};
    use peer_store::PolicyStore;
    use std::cmp::Reverse;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().canonicalize().unwrap();
    let project = home.path().join("projects/bot");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("profile.json"),
        json!({"workspaceId":"bot","displayName":"Bot","avatar":{},"agentConversationId":"chat"})
            .to_string(),
    )
    .unwrap();
    let store = PolicyStore::new(home.path());
    store
        .initialize(LocalAccessLevel::AskBeforeLocal, AT, None)
        .unwrap();
    let mut rules = Vec::new();
    for (index, (relative, exact, priority, bot)) in [
        ("doc", false, 0, true),
        ("doc/child", false, 1, false),
        ("doc/child", false, 1, true),
        ("doc/child", false, 1, true),
        ("doc/child/leaf", true, 1, false),
        ("deny", false, 2, false),
        ("deny/child", false, 0, true),
    ]
    .into_iter()
    .enumerate()
    {
        let path = root.join(relative);
        if exact {
            fs::write(&path, "sample").unwrap();
        } else {
            fs::create_dir_all(&path).unwrap();
        }
        let location = path.to_str().unwrap().to_owned();
        let scope = if exact {
            VaultScopeConstraint::ExactPath { path: location }
        } else {
            VaultScopeConstraint::Subtree { path: location }
        };
        let (saved, _) = store
            .upsert_vault_rule(
                UpsertVaultRule {
                    operation_id: format!("install-{index}"),
                    expected_revision: None,
                    rule: VaultRuleDraft {
                        id: None,
                        bot_scope: if bot {
                            VaultBotScope::Bot {
                                bot_id: "bot".into(),
                            }
                        } else {
                            VaultBotScope::Global
                        },
                        capability: "local.file.read".into(),
                        scope_constraint: scope,
                        decision: [
                            VaultRuleDecision::AllowAlways,
                            VaultRuleDecision::AskFirst,
                            VaultRuleDecision::Deny,
                        ][priority],
                    },
                },
                Some(&root),
                AT,
            )
            .unwrap();
        rules.push((path, exact, priority, bot, saved.id));
    }
    proptest!(|(parent in 0usize..4, depth in 0usize..4, bot in any::<bool>(), tail in "[a-z]{1,8}")| {
        let mut path = root.join(["doc", "docs", "deny", "denying"][parent]);
        if depth >= 1 {
            path.push("child");
        }
        if depth >= 2 {
            path.push("leaf");
        }
        if depth == 3 {
            path.push(tail);
        }
        let expected = rules
            .iter()
            .filter(|(r, exact, _, for_bot, _)| {
                (!for_bot || bot)
                    && if *exact {
                        r == &path
                    } else {
                        path.starts_with(r)
                    }
            })
            .max_by_key(|(r, exact, rank, for_bot, id)| {
                (*rank, *exact, r.components().count(), *for_bot, Reverse(id))
            })
            .map(|row| row.4.as_str());
        let actual = store
            .match_vault_rule(
                if bot { "bot" } else { "other" },
                "local.file.read",
                &VaultScopeConstraint::ExactPath {
                    path: path.to_str().unwrap().into(),
                },
            )
            .unwrap();
        prop_assert_eq!(actual.as_ref().map(|r| r.id.as_str()), expected);
    });
}
