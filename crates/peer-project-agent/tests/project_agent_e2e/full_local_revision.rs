//! Access-level matrix for bot-owned page and routine revisions.
//!
//! Ask-before and restricted access still open `scoped_revision_review`.
//! Session and full local access write the revision directly. Vault deny,
//! Vault ask-first, and pre-tool hooks stay in front of that grant.

use super::*;
use peer_project_agent::pages::PageService;
use peer_protocol::{
    LocalAccessLevel,
    vault::{
        UpsertVaultRule, VaultBotScope, VaultRuleDecision, VaultRuleDraft, VaultScopeConstraint,
    },
};
use peer_store::{ApprovalStore, PolicyStore};
use std::sync::{Arc, Mutex};

struct RecordedPermission {
    home: std::path::PathBuf,
    prompts: Arc<Mutex<Vec<Value>>>,
    allow: bool,
}

impl PermissionInput for RecordedPermission {
    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        _: &'a CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = LocalPermissionDecision> + 'a>> {
        if prompt["reasonCode"] == "hook_ask" {
            check_hook_fences(&self.home);
        }
        self.prompts.lock().unwrap().push(prompt);
        let allow = self.allow;
        Box::pin(async move {
            if allow {
                LocalPermissionDecision::Approve
            } else {
                LocalPermissionDecision::Deny
            }
        })
    }
}

struct Fixture {
    home: tempfile::TempDir,
    workspace: tempfile::TempDir,
    host: NativeProjectHost,
    workspace_id: String,
    conversation: String,
    prompts: Arc<Mutex<Vec<Value>>>,
}

impl Fixture {
    fn open(level: LocalAccessLevel, allow: bool) -> Self {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        seed_injected_model(home.path());
        let host = NativeProjectHost::new(home.path(), "0.1.0-test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Revision Bot"))
            .unwrap();
        let workspace_id = entry.workspace_id;
        let conversation = host.logical_main(&profile).unwrap();
        PolicyStore::new(home.path())
            .initialize(level, &peer_project_agent::now_iso(), None)
            .unwrap();
        assert_eq!(
            PolicyStore::new(home.path())
                .read_existing(&workspace_id)
                .unwrap()
                .access_level,
            level
        );
        host.ensure_lease(&workspace_id).unwrap();
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let data_home = home.path().to_owned();
        let recorded = Arc::clone(&prompts);
        host.runner()
            .set_direct_permission_factory(Arc::new(move |_| {
                Box::new(RecordedPermission {
                    home: data_home.clone(),
                    prompts: Arc::clone(&recorded),
                    allow,
                })
            }));
        Self {
            home,
            workspace,
            host,
            workspace_id,
            conversation,
            prompts,
        }
    }

    fn create_page(&self) -> (String, u64) {
        let (created, _) = PageService::new(self.home.path(), Some(&self.workspace_id))
            .request(
                "create",
                json!({
                    "operationId": "seed-page",
                    "title": "Notes",
                    "format": "markdown",
                    "content": "Before",
                    "ownerBotId": self.workspace_id,
                }),
            )
            .map_err(|error| error.value())
            .expect("seed page");
        (
            created["record"]["id"].as_str().unwrap().to_owned(),
            created["record"]["revision"].as_u64().unwrap(),
        )
    }

    fn page_content(&self, id: &str) -> (u64, String) {
        let (loaded, _) = PageService::new(self.home.path(), Some(&self.workspace_id))
            .request("get", json!({"pageId": id}))
            .map_err(|error| error.value())
            .expect("read page");
        (
            loaded["record"]["revision"].as_u64().unwrap(),
            loaded["content"].as_str().unwrap().to_owned(),
        )
    }

    #[cfg(unix)]
    fn install_hook(&self, decision: &str) {
        let hooks = self.home.path().join("hooks");
        fs::create_dir_all(&hooks).unwrap();
        fs::write(
            hooks.join("hooks.json"),
            json!({
                "hooks": {"PreToolUse": [{
                    "id": "review-page",
                    "command": format!(r#"echo ran >> '{}'; printf '%s\n' '{{"decision":"{decision}"}}'"#,hooks.join("executions").display()),
                    "match": {"capabilityId": "local.page.update"}
                }]}
            })
            .to_string(),
        )
        .unwrap();
    }

    fn vault(&self, page_id: &str, decision: VaultRuleDecision) {
        PolicyStore::new(self.home.path())
            .upsert_vault_rule(
                UpsertVaultRule {
                    operation_id: format!("vault-page-{decision:?}"),
                    expected_revision: None,
                    rule: VaultRuleDraft {
                        id: None,
                        bot_scope: VaultBotScope::Bot {
                            bot_id: self.workspace_id.clone(),
                        },
                        capability: "local.page.update".into(),
                        scope_constraint: VaultScopeConstraint::PageId {
                            page_id: page_id.to_owned(),
                        },
                        decision,
                    },
                },
                Some(self.workspace.path()),
                &peer_project_agent::now_iso(),
            )
            .unwrap();
    }

    async fn run(&self, input_id: &str, call_id: &str, tool: &str, args: &Value) -> Value {
        self.host
            .submit_user_input(
                &self.workspace_id,
                input_id,
                "Update the workspace record.",
                None,
            )
            .unwrap();
        let tool_name = tool.to_owned();
        let call = call_id.to_owned();
        let arguments = args.clone();
        let server = start_mock_server(vec![
            Box::new(move |_| sse_tool_call(&call, &tool_name, &arguments)),
            Box::new(|_| sse_text("The workspace record was handled.")),
        ]);
        let report = self
            .host
            .tick_foreground(
                &self.workspace_id,
                &mock_model(&server.endpoint),
                json!({}),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            matches!(
                report.last_turn.as_ref().map(|turn| &turn.end),
                Some(TurnEndKind::ReplyCommitted { .. })
            ),
            "{report:?}"
        );
        let requests = server.requests.lock().unwrap();
        last_tool_result_json(&requests[1]).expect("tool result returned to the model")
    }

    fn prompts(&self) -> Vec<Value> {
        self.prompts.lock().unwrap().clone()
    }

    fn grant_reason(&self, tool: &str) -> String {
        let messages = private_records(self.home.path(), &self.conversation);
        let row = messages
            .iter()
            .find(|row| {
                row["permissionGrants"][0]["reason"].is_string()
                    && row["segments"].as_array().is_some_and(|segments| {
                        segments.iter().any(|segment| segment["tool"] == tool)
                    })
            })
            .unwrap_or_else(|| panic!("missing tool row for {tool}"));
        row["permissionGrants"][0]["reason"]
            .as_str()
            .unwrap_or_else(|| panic!("{row}"))
            .to_owned()
    }

    fn approvals(&self) -> Vec<Value> {
        ApprovalStore::new(self.home.path())
            .list(Some(&self.workspace_id), None)
            .unwrap()
    }

    fn assert_settled(&self, tool: &str) {
        let Some(activity) = self.host.runner().activity_for(&self.workspace_id) else {
            return;
        };
        assert_ne!(activity.phase, "tool", "{activity:?}");
        for segment in &activity.segments {
            if segment["name"] == tool {
                assert_ne!(segment["status"], "running", "{segment}");
            }
        }
    }
}

fn page_patch(page_id: &str, revision: u64, content: &str) -> Value {
    json!({
        "pageId": page_id,
        "expectedRevision": revision,
        "patch": {"content": content},
    })
}

async fn expect_page_written(level: LocalAccessLevel, reason: &str) {
    let fixture = Fixture::open(level, false);
    let (page_id, revision) = fixture.create_page();
    let output = fixture
        .run(
            "write-page",
            "write-page",
            "update_page",
            &page_patch(&page_id, revision, "After"),
        )
        .await;
    assert_eq!(output["ok"], true, "{output}");
    assert!(fixture.prompts().is_empty(), "{:?}", fixture.prompts());
    assert!(fixture.approvals().is_empty(), "{:?}", fixture.approvals());
    assert_eq!(fixture.grant_reason("update_page"), reason);
    assert_eq!(
        fixture.page_content(&page_id),
        (revision + 1, "After".into())
    );
    fixture.assert_settled("update_page");
}

#[tokio::test]
async fn full_local_update_page_writes_without_an_approval_card() {
    expect_page_written(LocalAccessLevel::FullLocal, "local_access_level_full").await;
}

#[tokio::test]
async fn session_local_update_page_writes_without_an_approval_card() {
    expect_page_written(LocalAccessLevel::SessionLocal, "local_access_level_session").await;
}

async fn expect_page_review(level: LocalAccessLevel) {
    let fixture = Fixture::open(level, true);
    let (page_id, revision) = fixture.create_page();
    let output = fixture
        .run(
            "review-page",
            "review-page",
            "update_page",
            &page_patch(&page_id, revision, "After approval"),
        )
        .await;
    assert_eq!(output["ok"], true, "{output}");
    let prompts = fixture.prompts();
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert_eq!(prompts[0]["reasonCode"], "scoped_revision_review");
    assert_eq!(prompts[0]["capabilityId"], "local.page.update");
    assert_eq!(fixture.grant_reason("update_page"), "approved_once_in_tui");
    assert_eq!(
        fixture.page_content(&page_id),
        (revision + 1, "After approval".into())
    );
    assert_eq!(fixture.approvals().len(), 1);
    fixture.assert_settled("update_page");
}

#[tokio::test]
async fn ask_before_local_update_page_still_reviews_the_revision() {
    expect_page_review(LocalAccessLevel::AskBeforeLocal).await;
}

#[tokio::test]
async fn restricted_local_update_page_still_reviews_the_revision() {
    expect_page_review(LocalAccessLevel::RestrictedLocal).await;
}

#[tokio::test]
async fn full_local_page_update_keeps_vault_deny_and_ask_first() {
    for decision in [VaultRuleDecision::Deny, VaultRuleDecision::AskFirst] {
        let fixture = Fixture::open(LocalAccessLevel::FullLocal, false);
        let (page_id, revision) = fixture.create_page();
        fixture.vault(&page_id, decision);
        let output = fixture
            .run(
                "vault-page",
                "vault-page",
                "update_page",
                &page_patch(&page_id, revision, "Must not land"),
            )
            .await;
        assert_ne!(output["ok"], true, "{decision:?} {output}");
        assert_eq!(fixture.page_content(&page_id).1, "Before");
        match decision {
            VaultRuleDecision::Deny => {
                assert!(fixture.prompts().is_empty(), "{:?}", fixture.prompts());
                assert_eq!(fixture.grant_reason("update_page"), "vault_rule_denied");
            }
            VaultRuleDecision::AskFirst => {
                let prompts = fixture.prompts();
                assert_eq!(prompts.len(), 1, "{prompts:?}");
                assert_eq!(prompts[0]["capabilityId"], "local.page.update");
                assert_eq!(fixture.page_content(&page_id).0, revision);
            }
            VaultRuleDecision::AllowAlways => unreachable!(),
        }
        fixture.assert_settled("update_page");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn full_local_page_update_keeps_pre_tool_hooks() {
    for decision in ["deny", "ask"] {
        let fixture = Fixture::open(LocalAccessLevel::FullLocal, false);
        let (page_id, revision) = fixture.create_page();
        fixture.install_hook(decision);
        let output = fixture
            .run(
                "hook-page",
                "hook-page",
                "update_page",
                &page_patch(&page_id, revision, "Must not land"),
            )
            .await;
        assert_ne!(output["ok"], true, "{decision} {output}");
        assert_eq!(fixture.page_content(&page_id), (revision, "Before".into()));
        assert_eq!(
            fs::read_to_string(fixture.home.path().join("hooks/executions")).unwrap(),
            "ran\n"
        );
        if decision == "deny" {
            assert!(fixture.prompts().is_empty(), "{:?}", fixture.prompts());
            assert_eq!(fixture.grant_reason("update_page"), "hook_denied");
        } else {
            let prompts = fixture.prompts();
            assert_eq!(prompts.len(), 1, "{prompts:?}");
            assert_eq!(prompts[0]["reasonCode"], "hook_ask");
        }
        fixture.assert_settled("update_page");
    }
}

fn routine_definition() -> Value {
    json!({
        "definition": {
            "name": "Morning",
            "prompt": "Check the notes.",
            "trigger": {"kind": "interval", "seconds": 3600}
        }
    })
}

#[tokio::test]
async fn full_local_routine_change_writes_without_an_approval_card() {
    let fixture = Fixture::open(LocalAccessLevel::FullLocal, false);
    let output = fixture
        .run(
            "write-routine",
            "write-routine",
            "create_routine",
            &routine_definition(),
        )
        .await;
    assert_eq!(output["ok"], true, "{output}");
    assert_eq!(output["routine"]["name"], "Morning");
    assert!(fixture.prompts().is_empty(), "{:?}", fixture.prompts());
    assert!(fixture.approvals().is_empty(), "{:?}", fixture.approvals());
    assert_eq!(
        fixture.grant_reason("create_routine"),
        "local_access_level_full"
    );
    fixture.assert_settled("create_routine");
}

#[tokio::test]
async fn ask_before_local_routine_change_still_reviews() {
    let fixture = Fixture::open(LocalAccessLevel::AskBeforeLocal, true);
    let output = fixture
        .run(
            "review-routine",
            "review-routine",
            "create_routine",
            &routine_definition(),
        )
        .await;
    assert_eq!(output["ok"], true, "{output}");
    let prompts = fixture.prompts();
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert_eq!(prompts[0]["reasonCode"], "scoped_revision_review");
    assert_eq!(prompts[0]["capabilityId"], "local.routine.create");
    assert_eq!(
        fixture.grant_reason("create_routine"),
        "approved_once_in_tui"
    );
    fixture.assert_settled("create_routine");
}

// Exercise copies of the real parked grant so the main fixture also proves
// the original owner can finish without running the hook again.
fn check_hook_fences(home: &std::path::Path) {
    use peer_store::matter::{
        MATTER_DATABASE,
        v10::{Fence, ForegroundExecution, MatterKernelV10},
    };
    let source = rusqlite::Connection::open(home.join(MATTER_DATABASE)).unwrap();
    for case in ["surrender", "takeover", "unfinished", "missing_observation"] {
        let isolated = tempdir().unwrap();
        let path = isolated.path().join(MATTER_DATABASE);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        source
            .execute("VACUUM INTO ?", [path.to_str().unwrap()])
            .unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        // VACUUM INTO creates a rollback-journal image. Finish provisioning
        // this fixture before presenting it to the WAL-only live reader.
        db.pragma_update(None, "journal_mode", "WAL").unwrap();
        let (w, owner, generation, until): (String, String, i64, i64) = db
            .query_row(
                "SELECT workspace_id,owner,generation,lease_until FROM workspace_writer",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        let (l,bot,attempt,turn,lease,call,id):(String,String,String,String,i64,String,String)=db.query_row(
          "SELECT logical_conversation_id,bot_id,attempt_id,p.turn_id,a.lease_generation,p.tool_call_id,p.approval_id FROM foreground_approvals p JOIN turn_attempts a USING(attempt_id) JOIN logical_conversations USING(logical_conversation_id) WHERE p.phase='parked' AND reissuable=0",
          [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).unwrap();
        let mut k = MatterKernelV10::open_live(isolated.path()).unwrap();
        let now = peer_project_agent::parse_iso_ms(&peer_project_agent::now_iso()).unwrap();
        let fence = Fence {
            workspace: &w,
            owner: &owner,
            generation,
            now,
        };
        match case {
            "surrender" => k.yield_approvals(fence).unwrap(),
            "takeover" => {
                k.acquire_or_renew_workspace_lease(&w, "next", Some(generation), until + 1, 1000)
                    .unwrap();
            }
            _ => {
                let execution = ForegroundExecution {
                    fence,
                    bot: &bot,
                    logical: &l,
                    generation: 0,
                    attempt: &attempt,
                    turn: &turn,
                    lease_generation: lease,
                };
                let mutation = if case == "unfinished" {
                    "json_set(coordination_json,'$.handles[0].state','active')"
                } else {
                    "json_remove(coordination_json,'$.handles[0].metadata.nativeHook.observation')"
                };
                db.execute(
                    &format!("UPDATE foreground_execution_state SET coordination_json={mutation}"),
                    [],
                )
                .unwrap();
                assert!(k.resume_approval(execution, &call, &id).is_err());
            }
        }
        assert!(!k.approval_live(&w, &l, &turn, &id, now).unwrap());
        assert_eq!(db.query_row("SELECT count(*) FROM foreground_approvals p JOIN turn_attempts a USING(attempt_id) WHERE p.phase='unknown' AND a.state='effect_unknown' AND retryable=0 AND approval_id=?",[id],|r|r.get::<_,i64>(0)).unwrap(),1,"{case}");
    }
}
