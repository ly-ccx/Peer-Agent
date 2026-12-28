//! Synchronous loan to a non-'static kernel command. The actor waits for
//! return and publishes the committed WAL before acknowledging the caller.
use super::*;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization, Wal};
use std::{
    cell::{Cell, RefCell},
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
    veto: Option<ActorError>,
}

// rusqlite's WAL callback is a function pointer, invoked synchronously on
// the calling thread *after* the commit. Never share observations between
// nested loans, unrelated connections, or the actor's own write closures.
thread_local! {
    static WRITING: RefCell<Option<Weak<WriterQueue>>> = const { RefCell::new(None) };
    #[cfg(test)]
    pub(super) static LOSE_RETURN: Cell<bool> = const { Cell::new(false) };
    static COMMIT: Cell<Option<readers::WriterSection>> = const { Cell::new(None) };
    static VETO: Cell<Option<ActorError>> = const { Cell::new(None) };
    static WAL_PAGES: Cell<Option<i32>> = const { Cell::new(None) };
}

pub(super) fn check_entry() -> Result<(), ActorError> {
    if WRITING.with_borrow(Option::is_some) {
        Err(store_error("nested_actor_write"))
    } else {
        Ok(())
    }
}

pub(super) fn mark_actor_thread(queue: &Arc<WriterQueue>) {
    WRITING.set(Some(Arc::downgrade(queue)));
}

pub(super) fn owns_writer(queue: &Arc<WriterQueue>) -> bool {
    WRITING.with_borrow(|owner| {
        owner
            .as_ref()
            .is_some_and(|q| Weak::ptr_eq(q, &Arc::downgrade(queue)))
    })
}

// This callback only vetoes. Keep the permit until the original WAL hook,
// rollback, or return (a transaction with no WAL frames may have no hook).
fn veto_commit(readers: &HeldPool) -> bool {
    if let Some(error) = VETO.take() {
        VETO.set(Some(error));
        return true;
    }
    let admission = match COMMIT.take() {
        Some(section) => readers.verify_writer_source().map(|_| Some(section)),
        None => readers.writer_section(),
    };
    match admission {
        Ok(section) => {
            COMMIT.set(section);
            false
        }
        Err(error) => {
            VETO.set(Some(error));
            true
        }
    }
}

fn observe(wal: &Wal, pages: i32) -> rusqlite::Result<()> {
    if wal.name().to_bytes() == b"main" {
        WAL_PAGES.set(Some(pages));
        COMMIT.take();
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
            .map_err(|_| store_error("not_attempted: writer_unavailable"))?;
        let Loan { db, send, ack } = rx
            .recv()
            .map_err(|_| store_error("writer_loan_reply_unknown"))??;
        let mut kernel =
            MatterKernelV10::from_borrowed_conn(self.db_path.parent().unwrap().into(), db);
        let owner = std::thread::current().id();
        let guard = Arc::new(owner);
        let authorizer = Arc::downgrade(&guard);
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
        let readers = self.ro_pool.clone();
        let commit_owner = Arc::new(owner);
        let commit = Arc::downgrade(&commit_owner);
        kernel.db.commit_hook(Some(move || {
            // rusqlite defaults to allowing the commit if its callback
            // unwinds. A failed ownership check must instead veto it.
            std::thread::current().id() != *commit_owner
                || catch_unwind(AssertUnwindSafe(|| veto_commit(&readers))).unwrap_or_else(|_| {
                    VETO.set(Some(store_error("writer_check_panicked")));
                    true
                })
        }));
        let rollback_owner = Arc::new(owner);
        let rollback = Arc::downgrade(&rollback_owner);
        kernel.db.rollback_hook(Some(move || {
            if std::thread::current().id() == *rollback_owner {
                COMMIT.take();
            }
        }));
        kernel.db.wal_hook(Some(observe));
        mark_actor_thread(&self.tx);
        WAL_PAGES.set(None);
        let result = catch_unwind(AssertUnwindSafe(|| {
            self.ro_pool.verify_writer_source().map(|_| f(&mut kernel))
        }));
        WRITING.set(None);
        COMMIT.take();
        let veto = VETO.take();
        let pages = WAL_PAGES.take();
        let db = kernel.into_conn();
        // Each hook owns its own marker. All must still exist and all must
        // be released by removing callbacks from this exact connection.
        let hooks = [authorizer, commit, rollback];
        let installed = hooks.iter().all(|hook| hook.upgrade().is_some());
        db.commit_hook(None::<fn() -> bool>);
        db.rollback_hook(None::<fn()>);
        db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
        let intact = installed && hooks.iter().all(|hook| hook.upgrade().is_none());
        db.wal_hook(None);
        let unknown = |cause: &str| {
            let status = if intact && pages.is_some() {
                "committed_publication_unknown"
            } else {
                "effect_unknown"
            };
            store_error(format!("{status}: {cause}"))
        };
        #[cfg(test)]
        let send = if LOSE_RETURN.replace(false) {
            // Disconnect the real return lane, then exercise the failed
            // send with the original connection and original observations.
            drop(send);
            mpsc::sync_channel(1).0
        } else {
            send
        };
        let returned = send
            .send(Returned {
                db,
                pages,
                intact,
                veto,
            })
            .map_err(|_| unknown("writer_return_unknown"))
            .and_then(|_| ack.recv().map_err(|_| unknown("writer_ack_unknown"))?);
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
    if let Err(mpsc::SendError(Ok(loan))) = reply.send(Ok(Loan { db, send, ack })) {
        // The loan was never transferred. No closure could have run.
        return Some(loan.db);
    }
    let Ok(Returned {
        db,
        pages,
        intact,
        veto,
    }) = rx.recv()
    else {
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
        if let Some(error) = veto {
            return Err(error);
        }
        publisher.verify_writer_source()?;
        if committed {
            if checkpoint > 0 && pages.is_some_and(|n| i64::from(n) >= checkpoint) {
                // As with SQLite auto-checkpoint, a busy reader can defer
                // truncation and does not change the observed commit.
                let _section = publisher.readers.writer_section()?;
                db.execute_batch("PRAGMA main.wal_checkpoint(PASSIVE)")
                    .map_err(ActorError::from_sql)?;
            }
            // A raw loan has no typed per-operation authority change set.
            // Conservatively invalidate on any main commit, including Err.
            publisher.publish(&db, true, true)?;
        }
        Ok(())
    })();
    if let Err(e) = cleanup {
        drop(db);
        publisher.invalidate();
        let error = if !intact {
            store_error(format!("effect_unknown: {}", e.message))
        } else if committed {
            store_error(format!("committed_unpublished: {}", e.message))
        } else {
            e
        };
        let _ = ack_tx.send(Err(error));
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
