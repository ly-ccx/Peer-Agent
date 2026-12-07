use super::*;
use crate::effect_admission::AdmissionRequest;
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
struct Observation {
    elapsed: Duration,
    scans: usize,
    checks: usize,
    scopes: usize,
    interrupted_at: Option<Instant>,
    interrupt_latency: Option<Duration>,
    stop: Option<HostError>,
}

struct ProbeConfig {
    conversation: String,
    observation: Rc<RefCell<Observation>>,
    interrupt: Option<Box<dyn FnOnce()>>,
}

thread_local! {
    static NEXT_PROBE: RefCell<Option<ProbeConfig>> = const { RefCell::new(None) };
}

pub(in crate::conversation_host) struct LaunchProbe<ScanHook> {
    start: Instant,
    observation: Rc<RefCell<Observation>>,
    interrupt: Option<Box<dyn FnOnce()>>,
    _scan_hook: ScanHook,
}

pub(in crate::conversation_host) fn observe_launch(
    capability: &str,
) -> Option<LaunchProbe<impl Sized + use<>>> {
    if capability != "local.search.aggregate" {
        return None;
    }
    let config = NEXT_PROBE.with(|slot| slot.borrow_mut().take())?;
    let observation = config.observation.clone();
    let hook = ConversationStore::fixture_sample_hook(move |id, phase| {
        if id == config.conversation && phase == "body_scan" {
            observation.borrow_mut().scans += 1;
        }
    });
    Some(LaunchProbe {
        start: Instant::now(),
        observation: config.observation,
        interrupt: config.interrupt,
        _scan_hook: hook,
    })
}

impl<ScanHook> LaunchProbe<ScanHook> {
    pub(in crate::conversation_host) fn record_stop(&self, stop: Option<HostError>) {
        self.observation.borrow_mut().stop = stop;
    }

    pub(in crate::conversation_host) fn admission(&mut self, request: Option<&AdmissionRequest>) {
        let mut observation = self.observation.borrow_mut();
        match request {
            Some(AdmissionRequest::ReadScope { .. }) => observation.scopes += 1,
            Some(AdmissionRequest::Check(_)) => {
                observation.checks += 1;
                if observation.scopes > 0
                    && observation.checks >= 4
                    && let Some(interrupt) = self.interrupt.take()
                {
                    observation.interrupted_at = Some(Instant::now());
                    drop(observation);
                    interrupt();
                }
            }
            _ => {}
        }
    }
}

impl<ScanHook> Drop for LaunchProbe<ScanHook> {
    fn drop(&mut self) {
        let mut observation = self.observation.borrow_mut();
        observation.elapsed = self.start.elapsed();
        observation.interrupt_latency = observation.interrupted_at.map(|at| at.elapsed());
    }
}

struct Fixture {
    home: tempfile::TempDir,
    workspace: tempfile::TempDir,
    conversation: String,
}

impl Fixture {
    fn new(repositories: usize, files_per_repository: usize, padding: usize) -> Self {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        for repo in 0..repositories {
            let path = workspace.path().join(format!("repo-{repo}"));
            std::fs::create_dir_all(path.join(".git")).unwrap();
            std::fs::write(path.join(".git/hidden"), "needle").unwrap();
            for file in 0..files_per_repository {
                let dir = path.join(format!("src-{:02}", file / 64));
                if file % 64 == 0 {
                    std::fs::create_dir(&dir).unwrap();
                }
                let content = if file + 1 == files_per_repository {
                    "needle"
                } else {
                    "ordinary content"
                };
                std::fs::write(dir.join(format!("{file:04}.txt")), content).unwrap();
            }
        }
        let conversation = create_conversation(home.path(), workspace.path());
        let store_dir = home.path().join("conversations");
        let mut body =
            std::fs::File::create(store_dir.join(format!("{conversation}.jsonl"))).unwrap();
        let rows = 20;
        for i in 0..rows {
            let row = json!({
                "id":format!("seed-{i}"), "role":"user", "content":"Prior turn",
                "fixturePadding":"a".repeat(padding / rows),
            });
            writeln!(body, "{row}").unwrap();
        }
        assert!(body.metadata().unwrap().len() >= padding as u64);
        let fixture = Self {
            home,
            workspace,
            conversation,
        };
        fixture.edit_metadata(|row| {
            row["messageCount"] = json!(rows);
            row["contentRevision"] = json!(rows);
        });
        fixture
    }

    fn edit_metadata(&self, edit: impl FnOnce(&mut Value)) {
        Self::edit_index(self.index(), edit);
    }

    fn index(&self) -> PathBuf {
        self.home.path().join("conversations/index.jsonl")
    }

    fn edit_index(path: PathBuf, edit: impl FnOnce(&mut Value)) {
        let mut row: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        edit(&mut row);
        std::fs::write(path, format!("{row}\n")).unwrap();
    }

    async fn run(
        &self,
        paths: &[&str],
        cancel: &CancellationToken,
        interrupt: Option<Box<dyn FnOnce()>>,
        continue_turn: bool,
    ) -> (ConversationOutcome, Rc<RefCell<Observation>>) {
        let observation = Rc::new(RefCell::new(Observation::default()));
        NEXT_PROBE.with(|slot| {
            assert!(slot.borrow().is_none());
            *slot.borrow_mut() = Some(ProbeConfig {
                conversation: self.conversation.clone(),
                observation: observation.clone(),
                interrupt,
            });
        });
        let queries: Vec<_> = paths
            .iter()
            .map(|path| json!({"query":"needle","path":path,"case_sensitive":true}))
            .collect();
        let tool = tool_stream("batch_search", json!({"queries":queries}));
        let (endpoint, served) = server(if continue_turn {
            vec![tool, stream("text")]
        } else {
            vec![tool]
        });
        let allowlist = ["local.search.aggregate".into()];
        let mut options = read_scope_options(self.workspace.path(), &allowlist);
        options.conversation_id = Some(&self.conversation);
        let result = read_only_bot_at_level(&self.home, LocalAccessLevel::RestrictedLocal)
            .execute_delegated(&options, &model(endpoint), &mut NoInput, cancel)
            .await;
        assert!(
            NEXT_PROBE.with(|slot| slot.borrow_mut().take().is_none()),
            "batch effect was never launched: {:?}",
            result.as_ref().map(|outcome| outcome.error)
        );
        served.join().unwrap();
        (result.unwrap(), observation)
    }
}

#[tokio::test]
#[cfg(unix)]
async fn item199_batch_search_large_history() {
    let fixture = Fixture::new(3, 704, 5 * 1024 * 1024);
    let (outcome, stats) = fixture
        .run(
            &["repo-0", "repo-1", "repo-2"],
            &CancellationToken::new(),
            None,
            true,
        )
        .await;
    assert_eq!(outcome.error, None);
    let facts = canonical_tool(fixture.home.path(), &fixture.conversation);
    let result = &facts["segments"][0]["result"];
    assert_eq!(result["status"], "success", "{result}");
    assert_eq!(result["output"]["aggregated"]["totalUniqueMatches"], 3);
    let stats = stats.borrow();
    eprintln!(
        "item199 5 MiB history / 2,112 files: {:?}, {} full history scans, {} admission checks, {} read scopes",
        stats.elapsed, stats.scans, stats.checks, stats.scopes
    );
    assert_eq!(stats.scopes, 3);
    assert!(stats.checks < 100, "admission checks: {}", stats.checks);
    // CI runners are slower than local SSD hosts; keep the bound tight enough to
    // catch algorithmic regressions without flaking on shared macOS agents.
    assert!(
        stats.elapsed < Duration::from_secs(5),
        "elapsed={:?}",
        stats.elapsed
    );
    assert!(stats.scans <= 1);
}

#[tokio::test]
async fn item199_batch_search_stops_during_its_walk() {
    let fixture = Fixture::new(3, 704, 5 * 1024 * 1024);
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let (outcome, stats) = fixture
        .run(
            &["repo-0", "repo-1", "repo-2"],
            &cancel,
            Some(Box::new(move || stop.cancel())),
            false,
        )
        .await;
    assert_eq!(outcome.error, Some("CANCELLED"));
    let stats = stats.borrow();
    assert_eq!(stats.stop, Some(HostError("CANCELLED")));
    let stop_latency = stats.interrupt_latency.unwrap();
    eprintln!("item199 Stop to owned batch completion: {stop_latency:?}");
    assert!(stop_latency < Duration::from_millis(200));
}

#[tokio::test]
async fn item199_batch_search_rejects_changed_conversation_metadata_mid_effect() {
    let fixture = Fixture::new(1, 256, 4096);
    let index = fixture.index();
    let (outcome, stats) = fixture
        .run(
            &["repo-0"],
            &CancellationToken::new(),
            Some(Box::new(move || {
                Fixture::edit_index(index, |row| row["foreignField"] = json!(true));
            })),
            false,
        )
        .await;
    assert!(stats.borrow().interrupted_at.is_some());
    assert_eq!(
        stats.borrow().stop,
        Some(HostError("CONTEXT_SNAPSHOT_CHANGED"))
    );
    assert!(outcome.error.is_some());
}

#[tokio::test]
async fn item199_batch_search_rechecks_saved_bot_policy_mid_effect() {
    let fixture = Fixture::new(1, 256, 4096);
    let policy = peer_store::PolicyStore::new(fixture.home.path());
    let (_, stats) = fixture
        .run(
            &["repo-0"],
            &CancellationToken::new(),
            Some(Box::new(move || {
                policy
                    .update_existing(
                        "ws-read-scope",
                        1,
                        LocalAccessLevel::AskBeforeLocal,
                        POLICY_AT,
                    )
                    .unwrap();
            })),
            false,
        )
        .await;
    assert_eq!(
        stats.borrow().stop,
        Some(HostError("permission_policy_changed"))
    );
}

#[tokio::test]
async fn item199_batch_search_denies_an_outside_lane_without_approval() {
    let fixture = Fixture::new(1, 1, 4096);
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("private.txt"), "needle outside").unwrap();
    let (_, stats) = fixture
        .run(
            &[outside.path().to_str().unwrap()],
            &CancellationToken::new(),
            None,
            false,
        )
        .await;
    assert_eq!(stats.borrow().scopes, 1);
    let facts = canonical_tool(fixture.home.path(), &fixture.conversation);
    let result = &facts["segments"][0]["result"];
    assert_eq!(
        result["evidence"]["readScopeDecisions"][0]["granted"], false,
        "{result}"
    );
    assert!(!result.to_string().contains("needle outside"));
}

#[cfg(unix)]
#[tokio::test]
async fn item199_batch_search_cannot_follow_an_ancestor_replaced_after_enumeration() {
    let fixture = Fixture::new(1, 256, 4096);
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("0000.txt"), "needle outside").unwrap();
    let directory = fixture.workspace.path().join("repo-0/src-00");
    let outside_path = outside.path().to_owned();
    let (outcome, _) = fixture
        .run(
            &["repo-0"],
            &CancellationToken::new(),
            Some(Box::new(move || {
                std::fs::rename(&directory, directory.with_extension("old")).unwrap();
                std::os::unix::fs::symlink(outside_path, directory).unwrap();
            })),
            true,
        )
        .await;
    assert!(outcome.error.is_none());
    let facts = canonical_tool(fixture.home.path(), &fixture.conversation);
    let output = &facts["segments"][0]["result"]["output"];
    assert_eq!(output["aggregated"]["totalUniqueMatches"], 1, "{output}");
    assert_eq!(output["aggregated"]["matches"][0]["text"], "needle");
}
