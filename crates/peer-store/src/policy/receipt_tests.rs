use super::*;
use LocalAccessLevel::{AskBeforeLocal as Ask, RestrictedLocal as Restricted};
use std::{cell::Cell, fs, sync::mpsc};

thread_local! {
    pub(super) static AFTER_COMMIT: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
    pub(super) static FAIL_CLOSE: Cell<bool> = const { Cell::new(false) };
    pub(super) static ABORT_COMMIT: Cell<bool> = const { Cell::new(false) };
}

fn profile(home: &Path, conversation: &str) {
    let dir = home.join("projects/ws");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("profile.json"),
        serde_json::json!({
            "workspaceId":"ws","displayName":"Test","agentConversationId":conversation,"avatar":{}
        })
        .to_string(),
    )
    .unwrap();
}

fn rows(home: &Path) -> Vec<BotAccessPolicy> {
    let conn = Connection::open_with_flags(
        home.join("project-runtime/bot-access.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut q=conn.prepare("SELECT workspaceId,conversationId,revision,accessLevel,updatedAt,source FROM access_policy ORDER BY revision").unwrap();
    q.query_map([], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
        ))
    })
    .unwrap()
    .map(|row| decode_policy_row("ws", row.unwrap()).unwrap())
    .collect()
}

#[test]
fn later_writer_can_reply_first_but_never_sign_an_earlier_receipt() {
    for case in ["update", "register", "existing", "unchanged"] {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let a = PolicyStore::new(home);
        a.initialize(Ask, "initial", None).unwrap();
        profile(home, "conv");
        if case != "register" {
            a.read_or_register("ws", "seed").unwrap();
        }
        let watch = crate::subscribe_auth_epoch(home, "ws");
        let (reached, hold) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let (first, second) = std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                AFTER_COMMIT.set(Some(Box::new(move || {
                    reached.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                })));
                match case {
                    "register" | "existing" => a.read_or_register("ws", "register").unwrap(),
                    "unchanged" => a.update_existing("ws", 1, Ask, "unchanged").unwrap(),
                    _ => a.update_existing("ws", 1, Restricted, "a").unwrap(),
                }
            });
            hold.recv_timeout(Duration::from_secs(5)).unwrap();
            let expected = if case == "update" { 2 } else { 1 };
            let before = rows(home);
            let b = PolicyStore::new(home).update_existing(
                "ws",
                expected,
                if expected == 2 { Ask } else { Restricted },
                "b",
            );
            release.send(()).unwrap();
            let first = worker.join().unwrap();
            assert_eq!(before.last(), Some(&first));
            (first, b.unwrap())
        });
        let all = rows(home);
        assert_eq!(all.len(), second.revision as usize);
        assert_eq!(all.last(), Some(&second));
        assert_eq!(second.revision, first.revision + 1);
        assert_eq!(PolicyStore::new(home).read_existing("ws").unwrap(), second);
        assert_eq!(watch.borrow().revision, second.revision - 1);
        eprintln!("{case} A={first:?} B={second:?} epoch={:?}", watch.borrow());
    }
}

#[test]
fn post_commit_checkpoint_failure_never_reclassifies_a_success() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    let store = PolicyStore::new(home);
    let watch = crate::subscribe_auth_epoch(home, "ws");
    FAIL_CLOSE.set(true);
    assert!(
        store
            .initialize(Ask, "initial", None)
            .unwrap()
            .created_authority
    );
    assert!(!FAIL_CLOSE.get());
    profile(home, "conv");
    for when in ["first", "existing"] {
        FAIL_CLOSE.set(true);
        let receipt = store.read_or_register("ws", when).unwrap();
        assert_eq!(receipt.updated_at, "first");
        assert_eq!(receipt.source, "new_bot");
        assert!(!FAIL_CLOSE.get());
        assert_eq!(rows(home), vec![receipt]);
    }
    assert_eq!(watch.borrow().revision, 0);
    FAIL_CLOSE.set(true);
    let receipt = store
        .update_existing("ws", 1, Restricted, "downgrade")
        .unwrap();
    assert!(!FAIL_CLOSE.get());
    assert_eq!(watch.borrow().revision, 1);
    assert_eq!(store.read_existing("ws").unwrap(), receipt);
    assert_eq!(rows(home).len(), 2);
}

#[test]
fn commit_veto_rolls_back_and_subject_replacement_blocks_disclosure_after_commit() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    let store = PolicyStore::new(home);
    store.initialize(Ask, "initial", None).unwrap();
    profile(home, "conv");
    let watch = crate::subscribe_auth_epoch(home, "ws");
    ABORT_COMMIT.set(true);
    assert!(store.read_or_register("ws", "veto").is_err());
    assert!(rows(home).is_empty());
    let before = store.read_or_register("ws", "registered").unwrap();
    ABORT_COMMIT.set(true);
    assert!(store.update_existing("ws", 1, Restricted, "veto").is_err());
    assert_eq!(rows(home), vec![before]);
    assert_eq!(watch.borrow().revision, 0);
    let dir = home.to_owned();
    AFTER_COMMIT.set(Some(Box::new(move || profile(&dir, "different"))));
    assert!(matches!(
        store.update_existing("ws", 1, Restricted, "committed"),
        Err(PolicyUpdateError::Store(StoreError::VersionChanged))
    ));
    assert_eq!(watch.borrow().revision, 1);
    let all = rows(home);
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].conversation_id, "conv");
    assert_eq!(all[1].access_level, Restricted);
    assert_eq!(store.read_existing("ws"), Err(StoreError::OutOfScope));
    assert_eq!(
        store.read_or_register("ws", "again"),
        Err(StoreError::OutOfScope)
    );
    assert_eq!(rows(home), all);
}

#[test]
fn append_requires_one_decodable_matching_row_before_commit() {
    // Directly exercise the append invariant. Live admission separately rejects triggers.
    for action in [
        "BEFORE INSERT ON access_policy BEGIN SELECT RAISE(IGNORE); END",
        "AFTER INSERT ON access_policy BEGIN UPDATE access_policy SET source='new_bot'; END",
        "AFTER INSERT ON access_policy BEGIN UPDATE access_policy SET updatedAt=x'FF'; END",
    ] {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE access_policy(workspaceId,conversationId,revision,accessLevel,updatedAt,source)").unwrap();
        db.execute_batch(&format!("CREATE TRIGGER inject {action}"))
            .unwrap();
        let tx = db.transaction().unwrap();
        assert_eq!(
            append_policy(
                &tx,
                BotAccessPolicy {
                    workspace_id: "ws".into(),
                    conversation_id: "conv".into(),
                    revision: 2,
                    access_level: Restricted,
                    updated_at: "a".into(),
                    source: "local_ui".into()
                }
            ),
            Err(StoreError::PolicyUnavailable)
        );
        drop(tx);
        assert_eq!(current_optional(&db, "ws").unwrap(), None);
    }
}
