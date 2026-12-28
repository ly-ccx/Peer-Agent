//! One transaction per collected wave. Only the actor may control its lifetime.
use super::*;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use std::panic::{AssertUnwindSafe, catch_unwind};

#[derive(Default)]
struct Fence {
    in_op: AtomicBool,
    denied: AtomicBool,
    rolled_back: AtomicBool,
    summary_write: AtomicBool,
}

// The rollback hook observes even SQLite's implicit outer rollback. The
// authorizer forbids closing/replacing that transaction from an operation.
// Veto implicit commits too (e.g. more SQL after a swallowed SQLITE_FULL).
struct Batch<'a> {
    db: &'a Connection,
    fence: Arc<Fence>,
}

impl<'a> Batch<'a> {
    fn begin(db: &'a Connection) -> Result<Self, ActorError> {
        db.execute_batch("BEGIN IMMEDIATE")
            .map_err(ActorError::from_sql)?;
        let fence = Arc::new(Fence::default());
        let auth = fence.clone();
        db.authorizer(Some(move |ctx: AuthContext<'_>| {
            if auth.in_op.load(Ordering::Relaxed)
                && (auth.rolled_back.load(Ordering::Relaxed)
                    || matches!(
                        ctx.action,
                        AuthAction::Transaction { .. } | AuthAction::Savepoint { .. }
                    ))
            {
                auth.denied.store(true, Ordering::Relaxed);
                return Authorization::Deny;
            }
            // This is only a conservative cache invalidation hint. Preparing
            // SQL is never evidence that a write happened or was committed.
            if matches!(
                ctx.action,
                AuthAction::Insert {
                    table_name: "matters" | "logical_conversations"
                } | AuthAction::Delete {
                    table_name: "matters" | "logical_conversations"
                } | AuthAction::Update {
                    table_name: "matters" | "logical_conversations",
                    ..
                } | AuthAction::DropTable { .. }
                    | AuthAction::AlterTable { .. }
            ) {
                auth.summary_write.store(true, Ordering::Relaxed);
            }
            Authorization::Allow
        }));
        let rollback = fence.clone();
        db.rollback_hook(Some(move || {
            rollback.rolled_back.store(true, Ordering::Relaxed)
        }));
        let commit = fence.clone();
        db.commit_hook(Some(move || commit.in_op.load(Ordering::Relaxed)));
        Ok(Self { db, fence })
    }

    fn intact(&self) -> bool {
        // Exactly the owner plus its three installed callbacks. A callback
        // displaced by a closure invalidates the proof, even with autoCommit=0.
        Arc::strong_count(&self.fence) == 4
    }

    fn check(&self) -> Result<(), ActorError> {
        if !self.intact()
            || self.db.is_autocommit()
            || self.fence.rolled_back.load(Ordering::Relaxed)
            || self.fence.denied.load(Ordering::Relaxed)
        {
            return Err(store_error("outer_transaction_lost"));
        }
        Ok(())
    }

    fn control(&self, sql: &str) -> Result<(), ActorError> {
        self.check()?;
        self.db
            .execute_batch(sql)
            .map_err(|e| store_error(format!("{sql}: {e}")))?;
        self.check()
    }

    fn apply(&self, op: WriteBox) -> Result<(AnyReply, bool), ActorError> {
        self.fence.in_op.store(true, Ordering::Relaxed);
        let result = catch_unwind(AssertUnwindSafe(|| op(self.db)));
        self.fence.in_op.store(false, Ordering::Relaxed);
        result.unwrap_or_else(|_| {
            self.fence.denied.store(true, Ordering::Relaxed);
            Err(store_error("writer_operation_panicked"))
        })
    }

    fn abort(&self) -> Result<(), ActorError> {
        if !self.intact() {
            return Err(store_error("writer_hooks_replaced"));
        }
        if !self.db.is_autocommit() && !self.fence.rolled_back.load(Ordering::Relaxed) {
            self.db
                .execute_batch("ROLLBACK")
                .map_err(ActorError::from_sql)?;
        }
        if self.db.is_autocommit() && self.fence.rolled_back.load(Ordering::Relaxed) {
            Ok(())
        } else {
            Err(store_error("rollback_unconfirmed"))
        }
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        self.db
            .authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
        self.db.commit_hook(None::<fn() -> bool>);
        self.db.rollback_hook(None::<fn()>);
    }
}

type Outcome = Result<(AnyReply, bool), ActorError>;

fn apply_all(
    tx: &Batch<'_>,
    publisher: &Publisher,
    ops: impl Iterator<Item = WriteBox>,
    multiple: bool,
    out: &mut Vec<Outcome>,
) -> Result<(), ActorError> {
    for op in ops {
        tx.check()?;
        if multiple {
            tx.control("SAVEPOINT actor_item")?;
        }
        out.push(tx.apply(op));
        tx.check()?;
        if multiple {
            if out.last().is_some_and(Result::is_err) {
                tx.control("ROLLBACK TO actor_item")?;
            }
            tx.control("RELEASE actor_item")?;
        }
    }
    tx.check()?;
    if out.iter().any(Result::is_ok) {
        let _section = publisher.readers.writer_section()?;
        #[cfg(test)]
        {
            let hook = COMMIT_GUARDED_HOOK.lock().unwrap().take();
            if let Some(f) = hook {
                f();
            }
        }
        tx.db
            .execute_batch("COMMIT")
            .map_err(ActorError::from_sql)?;
        if !tx.db.is_autocommit() || tx.fence.rolled_back.load(Ordering::Relaxed) {
            return Err(store_error("commit_unconfirmed"));
        }
    }
    Ok(())
}

pub(super) fn execute(
    db: &Connection,
    writes: &mut Vec<(WriteBox, ReplyTx)>,
    publisher: &Publisher,
) -> bool {
    let (ops, replies): (Vec<_>, Vec<_>) = writes.drain(..).unzip();
    let mut outcomes = Vec::with_capacity(ops.len());
    let mut reuse = true;
    let mut failure = None;
    let mut reload = false;
    match Batch::begin(db) {
        Err(e) => {
            reuse = db.is_autocommit();
            failure = Some(e);
        }
        Ok(tx) => {
            let attempt = apply_all(
                &tx,
                publisher,
                ops.into_iter(),
                replies.len() > 1,
                &mut outcomes,
            );
            reload = tx.fence.summary_write.load(Ordering::Relaxed);
            if attempt.is_err() || outcomes.iter().all(Result::is_err) {
                failure = match tx.abort() {
                    Ok(()) => attempt.err(),
                    Err(cleanup) => {
                        reuse = false;
                        let cause = attempt
                            .err()
                            .map_or_else(|| "rollback".into(), |e| e.message);
                        Some(store_error(format!(
                            "{cause}; cleanup: {}",
                            cleanup.message
                        )))
                    }
                };
            }
        }
    }
    let successful = outcomes.iter().filter(|r| r.is_ok()).count() as u64;
    let committed = failure.is_none() && successful > 0;
    if committed {
        let invalidate = outcomes.iter().any(|r| matches!(r, Ok((_, true))));
        if let Err(error) = publisher.publish(db, invalidate, reload) {
            reuse = false;
            failure = Some(store_error(format!(
                "committed_unpublished: {}",
                error.message
            )));
        }
    }
    if !reuse {
        publisher.invalidate();
    }
    let mut finished = Vec::with_capacity(replies.len());
    let mut results = outcomes.into_iter();
    for (index, reply) in replies.into_iter().enumerate() {
        let result = match (results.next(), &failure) {
            (Some(r), None) => r.map(|(value, _)| value),
            // A failed savepoint kept its own cause. A sibling's
            // committed_unpublished receipt does not apply to this item.
            (Some(Err(error)), Some(_)) if committed => Err(error),
            (Some(r), Some(cause)) => {
                let effect = if committed && r.is_ok() {
                    "committed"
                } else if reuse || committed {
                    "rolled_back"
                } else {
                    "effect_unknown"
                };
                let detail = r
                    .err()
                    .map(|e| format!("{}; ", e.message))
                    .unwrap_or_default();
                Err(store_error(format!(
                    "{effect} item={index}: {detail}{}",
                    cause.message
                )))
            }
            (None, Some(cause)) => Err(ActorError {
                kind: cause.kind,
                message: format!("not_attempted item={index}: {}", cause.message),
            }),
            (None, None) => unreachable!("each operation has one outcome"),
        };
        finished.push((reply, result));
    }
    let mut stats = publisher.stats.lock().unwrap_or_else(|p| p.into_inner());
    stats.batches_committed += u64::from(committed);
    let applied = if committed { successful } else { 0 };
    stats.ops_committed += applied;
    stats.ops_failed += finished.len() as u64 - applied;
    for (_, result) in &finished {
        if let Err(e) = result {
            match e.kind {
                ActorErrorKind::Busy => stats.busy_errors += 1,
                ActorErrorKind::Locked => stats.locked_errors += 1,
                _ => (),
            }
        }
    }
    drop(stats);
    for (reply, result) in finished {
        let _ = reply.send(result);
    }
    reuse
}
