use super::*;
use db::DueKind::{Input, Mail};

#[derive(Default)]
struct Single {
    fail: bool,
    tokens: Vec<CancellationToken>,
}
impl Dispatcher for Single {
    fn single_concurrency(&self, _: &Bot) -> bool {
        true
    }
    fn claim(
        &mut self,
        _: &mut db::MatterKernelV10,
        _: db::DueItem,
        _: i64,
        token: CancellationToken,
    ) -> Result<Job> {
        if self.fail {
            return Err(Error::Conflict);
        }
        self.tokens.push(token.clone());
        Ok(Box::pin(async move {
            token.cancelled().await;
            Box::new(|_: &mut db::MatterKernelV10, _| Ok(())) as Commit
        }))
    }
}

#[tokio::test]
async fn duplicate_and_failed_claim_preserve_original_preemption_target() {
    let dir = tempfile::tempdir().unwrap();
    let mut k = db::MatterKernelV10::open_isolated(dir.path()).unwrap();
    let mut flight = InFlight::default();
    let mut d = Single {
        fail: true,
        ..Single::default()
    };
    let stop = CancellationToken::new();
    let due = |kind| db::DueItem {
        workspace_id: "w".into(),
        bot_id: "b".into(),
        key: "task".into(),
        kind,
        due_at_ms: 1,
    };
    assert_eq!(
        flight.dispatch(&mut k, &mut d, due(Mail), 1, &stop),
        Err(Error::Conflict)
    );
    assert!(
        flight.pending.is_empty()
            && flight.background.is_empty()
            && flight.slots.busy_background_bots.is_empty()
    );

    d.fail = false;
    assert!(
        flight
            .dispatch(&mut k, &mut d, due(Mail), 1, &stop)
            .unwrap()
    );
    assert!(
        !flight
            .dispatch(&mut k, &mut d, due(Mail), 1, &stop)
            .unwrap()
    );
    assert_eq!(d.tokens.len(), 1);
    tokio::task::yield_now().await;
    let original = d.tokens[0].clone();
    d.fail = true;
    assert_eq!(
        flight.dispatch(&mut k, &mut d, due(Input), 1, &stop),
        Err(Error::Conflict)
    );
    assert!(!original.is_cancelled());
    assert!(flight.slots.busy_foreground_bots.is_empty());
    assert_eq!(flight.pending.len(), 1);

    d.fail = false;
    assert!(
        flight
            .dispatch(&mut k, &mut d, due(Input), 1, &stop)
            .unwrap()
    );
    assert!(original.is_cancelled());
    assert!(!d.tokens[1].is_cancelled());
    assert!(
        !flight
            .dispatch(&mut k, &mut d, due(Input), 1, &stop)
            .unwrap()
    );
    assert_eq!(flight.jobs.len(), 2);
    let (key, commit) = tokio::time::timeout(Duration::from_secs(1), flight.jobs.join_next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(key.1, Lane::Background));
    flight.release(key);
    commit(&mut k, 1).unwrap();
    assert!(flight.slots.busy_background_bots.is_empty() && flight.background.is_empty());
    assert_eq!(flight.slots.busy_foreground_bots.len(), 1);
    assert!(
        !flight
            .dispatch(&mut k, &mut d, due(Mail), 1, &stop)
            .unwrap()
    );
}
