//! Synchronous loan to a non-'static kernel command. The actor waits for
//! return and publishes the committed WAL before acknowledging the caller.
use super::*;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization, Wal};
use std::{
    cell::Cell,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
};

pub(super) struct Loan {
    db: Connection,
    send: mpsc::SyncSender<Returned>,
    ack: mpsc::Receiver<Result<(), ActorError>>,
}

struct Returned {
    db: Connection,
    pages: Option<i32>,
    intact: bool,
}

// rusqlite's WAL callback is a function pointer, invoked synchronously on
// the calling thread *after* the commit. Never share observations between
// nested loans, unrelated connections, or the actor's own write closures.
thread_local! {
    static WRITING: Cell<bool> = const { Cell::new(false) };
    static WAL_PAGES: Cell<Option<i32>> = const { Cell::new(None) };
}

pub(super) fn check_entry() -> Result<(), ActorError> {
    if WRITING.get() {
        Err(store_error("nested_actor_write"))
    } else {
        Ok(())
    }
}

pub(super) fn mark_actor_thread() {
    WRITING.set(true);
}

fn observe(wal: &Wal, pages: i32) -> rusqlite::Result<()> {
    if wal.name().to_bytes() == b"main" {
        WAL_PAGES.set(Some(pages));
    }
    Ok(())
}

impl MatterActor {
    pub(super) fn loan<T>(
        &self,
        f: impl FnOnce(&mut MatterKernelV10) -> T,
    ) -> Result<(T, bool), ActorError> {
        check_entry()?;
        self.ro_pool.verify()?;
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(ActorCmd::BorrowWriter { reply })
            .map_err(|_| store_error("writer_unavailable"))?;
        let Loan { db, send, ack } = rx.recv().map_err(|_| store_error("writer_unavailable"))??;
        let mut kernel =
            MatterKernelV10::from_borrowed_conn(self.db_path.parent().unwrap().into(), db);
        let owner = std::thread::current().id();
        let token = Arc::new(owner);
        let guard = token.clone();
        kernel.db.authorizer(Some(move |ctx: AuthContext<'_>| {
            let changes_wal = match ctx.action {
                AuthAction::Pragma {
                    pragma_name,
                    pragma_value: Some(_),
                } => ["wal_autocheckpoint", "journal_mode", "synchronous"]
                    .iter()
                    .any(|p| pragma_name.eq_ignore_ascii_case(p)),
                _ => false,
            };
            if std::thread::current().id() != *guard || changes_wal {
                Authorization::Deny
            } else {
                Authorization::Allow
            }
        }));
        kernel.db.wal_hook(Some(observe));
        WRITING.set(true);
        WAL_PAGES.set(None);
        let result = catch_unwind(AssertUnwindSafe(|| {
            self.ro_pool.verify().map(|_| f(&mut kernel))
        }));
        WRITING.set(false);
        let pages = WAL_PAGES.take();
        let db = kernel.into_conn();
        // The exact connection must still own this loan's callback, and
        // removing it here must release the callback (detect a swapped handle).
        let installed = Arc::strong_count(&token) == 2;
        db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
        let intact = installed && Arc::strong_count(&token) == 1;
        db.wal_hook(None);
        let returned = send
            .send(Returned { db, pages, intact })
            .map_err(|_| store_error("writer_return_unknown"))
            .and_then(|_| ack.recv().map_err(|_| store_error("writer_ack_unknown"))?);
        match result {
            Err(panic) => resume_unwind(panic),
            Ok(value) => returned.and_then(|()| value.map(|v| (v, pages.is_some()))),
        }
    }
}

pub(super) fn serve(
    db: Connection,
    reply: mpsc::SyncSender<Result<Loan, ActorError>>,
    publisher: &Publisher,
) -> Option<Connection> {
    let checkpoint: i64 = match db.query_row("PRAGMA wal_autocheckpoint", [], |r| r.get(0)) {
        Ok(limit) => limit,
        Err(e) => {
            let _ = reply.send(Err(ActorError::from_sql(e)));
            return Some(db);
        }
    };
    let (send, rx) = mpsc::sync_channel(1);
    let (ack_tx, ack) = mpsc::sync_channel(1);
    reply.send(Ok(Loan { db, send, ack })).ok()?;
    let Ok(Returned { db, pages, intact }) = rx.recv() else {
        publisher.invalidate();
        return None;
    };
    let committed = pages.is_some();
    let dangling = !db.is_autocommit();
    let cleanup = (|| {
        if !intact {
            return Err(store_error("writer_identity_unknown"));
        }
        if dangling {
            db.execute_batch("ROLLBACK")
                .map_err(|e| store_error(format!("writer_rollback_unknown: {e}")))?;
            if !db.is_autocommit() {
                return Err(store_error("writer_rollback_unknown"));
            }
        }
        // Installing a WAL hook replaces SQLite's automatic checkpoint.
        db.pragma_update(None, "wal_autocheckpoint", checkpoint)
            .map_err(|e| store_error(format!("writer_restore_failed: {e}")))?;
        publisher.readers.verify_source()?;
        if committed {
            if checkpoint > 0 && pages.is_some_and(|n| i64::from(n) >= checkpoint) {
                // As with SQLite auto-checkpoint, a busy reader can defer
                // truncation and does not change the observed commit.
                let _ = db.execute_batch("PRAGMA main.wal_checkpoint(PASSIVE)");
            }
            // A raw loan has no typed per-operation authority change set.
            // Conservatively invalidate on any main commit, including Err.
            publisher
                .publish(&db, true, true)
                .map_err(|e| store_error(format!("committed_unpublished: {}", e.message)))?;
        }
        Ok(())
    })();
    if let Err(e) = cleanup {
        drop(db);
        publisher.invalidate();
        let _ = ack_tx.send(Err(e));
        return None;
    }
    let _ = ack_tx.send(if dangling {
        Err(store_error(if committed {
            "committed_with_unfinished_transaction"
        } else {
            "unfinished_transaction_rolled_back"
        }))
    } else {
        Ok(())
    });
    Some(db)
}
