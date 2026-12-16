//! Durable intent for effects outside the Matter database. Never hold the
//! transaction while executing the effect. Only the first caller gets a ticket.
use super::*;
use serde_json::json;

#[derive(Debug)]
pub enum Admission {
    Execute(Ticket),
    Replay(Value),
    Unknown,
}
#[derive(Debug)]
pub struct Ticket {
    scope: String,
    principal: String,
    operation: String,
    fingerprint: String,
    method: String,
}

impl MatterStore {
    fn control_transaction<T>(
        &self,
        scope: &str,
        method: &str,
        command: impl FnOnce(&Connection) -> MatterStoreResult<T>,
    ) -> MatterStoreResult<T> {
        if matches!(
            method,
            "bus.send"
                | "bus.reply"
                | "host_lease_request"
                | "host_lease_release"
                | "bus_broadcast"
        ) {
            // These receipts refer exclusively to independently authorized bus
            // effects. They cannot touch Matter revisions or schedule a turn.
            self.kernel()?.bus_receipt(command)
        } else {
            self.write(scope, |tx| command(tx.db))
        }
    }

    pub fn admit_control(
        &self,
        scope: &str,
        principal: &str,
        operation: &str,
        method: &str,
        subject: Option<&str>,
        body: &Value,
    ) -> MatterStoreResult<Admission> {
        if [scope, principal, operation, method]
            .iter()
            .any(|s| s.is_empty())
            || operation.len() > 128
            || !operation
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(MatterStoreError::Invalid);
        }
        let hash = fingerprint(&json!([method, subject, body]))?
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        self.control_transaction(scope,method, |tx| {
            let inserted=tx.execute("INSERT INTO control_operations VALUES (?1,?2,?3,?4,?5,'pending',?6,NULL,?7) ON CONFLICT(scope,principal,operation_id) DO NOTHING",params![scope,principal,operation,method,hash,subject,chrono::Utc::now().timestamp_millis()])?;
            if inserted==1 {
                return Ok(Admission::Execute(Ticket{scope:scope.into(),method:method.into(),principal:principal.into(),operation:operation.into(),fingerprint:hash}))
            }
            let (existing, receipt):(String,Option<String>)=tx.query_row("SELECT fingerprint,receipt_json FROM control_operations WHERE scope=?1 AND principal=?2 AND operation_id=?3",params![scope,principal,operation],|r|Ok((r.get(0)?,r.get(1)?)))?;
            if existing!=hash {return Err(MatterStoreError::OperationConflict)}
            match receipt {
                Some(v)=>Ok(Admission::Replay(decode(&v)?)),
                None=>Ok(Admission::Unknown),
            }
        })
    }

    /// Release only a pending intent whose effect was definitively rejected.
    pub fn abort_control(&self, ticket: Ticket) -> MatterStoreResult<()> {
        self.control_transaction(&ticket.scope, &ticket.method, |tx| {
            let deleted = tx.execute(
                "DELETE FROM control_operations
                 WHERE scope=?1 AND principal=?2 AND operation_id=?3
                   AND fingerprint=?4 AND state='pending'",
                params![
                    ticket.scope,
                    ticket.principal,
                    ticket.operation,
                    ticket.fingerprint
                ],
            )?;
            if deleted != 1 {
                return Err(MatterStoreError::OperationConflict);
            }
            Ok(())
        })
    }

    pub fn settle_control(&self, ticket: Ticket, receipt: Option<&Value>) -> MatterStoreResult<()> {
        let state = if receipt.is_some() {
            "committed"
        } else {
            "unknown"
        };
        self.control_transaction(&ticket.scope,&ticket.method,|tx|{
            if tx.execute("UPDATE control_operations SET state=?5,receipt_json=?6,updated_at_ms=?7 WHERE scope=?1 AND principal=?2 AND operation_id=?3 AND fingerprint=?4 AND state='pending'",
                params![ticket.scope,ticket.principal,ticket.operation,ticket.fingerprint,state,receipt.map(encode).transpose()?,chrono::Utc::now().timestamp_millis()])?!=1{
                return Err(MatterStoreError::OperationConflict)
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_v0_and_missing_v5_read_fail_closed() {
        let home = tempfile::tempdir().unwrap();
        let store = MatterStore::new(home.path());
        let db = store.connect(true).unwrap().unwrap();
        assert_eq!(check_version(&db).unwrap(), SCHEMA_VERSION);
        db.execute_batch("DROP TABLE control_operations;").unwrap();
        assert!(matches!(
            store.connect(false),
            Err(MatterStoreError::Schema {
                found: SCHEMA_VERSION,
                ..
            })
        ));
        assert!(!db.table_exists(None, "control_operations").unwrap());
    }
    #[test]
    fn prefix_and_rollback() {
        for slots in [
            [None, Some((6, "sql"))],
            [Some((5, "  ")), None],
            [Some((6, "sql")), None],
        ] {
            assert!(std::panic::catch_unwind(|| last_version(&slots)).is_err());
        }
        let home = tempfile::tempdir().unwrap();
        let store = MatterStore::new(home.path());
        fs::create_dir_all(store.path.parent().unwrap()).unwrap();
        let db = Connection::open(&store.path).unwrap();
        db.execute_batch("CREATE TABLE control_operations(dummy TEXT); INSERT INTO control_operations VALUES ('before');").unwrap();
        assert!(store.connect(true).is_err());
        assert_eq!(check_version(&db).unwrap(), 0);
        assert_eq!(
            db.query_row("SELECT dummy FROM control_operations", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "before"
        );
        assert!(db.prepare("SELECT * FROM matters").is_err());
    }
    #[test]
    fn abort_only_releases_the_matching_pending_intent() {
        let home = tempfile::tempdir().unwrap();
        let store = super::super::tests::live(home.path(), &["ws"]);
        let start =
            |principal, body| store.admit_control("ws", principal, "op", "bus.send", None, &body);
        let ticket = |principal, body| {
            let Admission::Execute(t) = start(principal, body).unwrap() else {
                panic!()
            };
            t
        };
        let original = ticket("a", json!(1));
        let other = ticket("b", json!(1));
        let stale = Ticket {
            fingerprint: "wrong".into(),
            ..ticket("c", json!(2))
        };
        assert!(matches!(
            store.abort_control(stale),
            Err(MatterStoreError::OperationConflict)
        ));
        store.abort_control(original).unwrap();
        assert!(matches!(start("b", json!(1)), Ok(Admission::Unknown)));
        assert!(matches!(start("c", json!(2)), Ok(Admission::Unknown)));
        let retried = ticket("a", json!(3));
        for (t, receipt) in [(retried, Some(json!({"ok":true}))), (other, None)] {
            let late = Ticket {
                scope: t.scope.clone(),
                principal: t.principal.clone(),
                operation: t.operation.clone(),
                fingerprint: t.fingerprint.clone(),
                method: t.method.clone(),
            };
            store.settle_control(t, receipt.as_ref()).unwrap();
            assert!(matches!(
                store.abort_control(late),
                Err(MatterStoreError::OperationConflict)
            ));
        }
        assert!(matches!(start("a", json!(3)), Ok(Admission::Replay(_))));
        assert!(matches!(start("b", json!(1)), Ok(Admission::Unknown)));
    }

    #[test]
    fn scoped_replay_or_unknown_after_restart() {
        let home = tempfile::tempdir().unwrap();
        let store = super::super::tests::live(home.path(), &["a"]);
        let start = |who, body| {
            MatterStore::new(home.path()).admit_control("a", who, "k", "bus.send", None, &body)
        };
        let body = json!({"b":1,"a":2});
        for who in ["p", "q"] {
            let Admission::Execute(ticket) = start(who, body.clone()).unwrap() else {
                panic!()
            };
            assert!(matches!(start(who, body.clone()), Ok(Admission::Unknown)));
            store
                .settle_control(ticket, (who == "p").then_some(&json!({"sent":true})))
                .unwrap();
        }
        assert!(matches!(start("q", body.clone()), Ok(Admission::Unknown)));
        assert!(
            matches!(start("p",json!({"a":2,"b":1})),Ok(Admission::Replay(v)) if v["sent"]==true)
        );
        assert!(matches!(
            start("p", Value::Null),
            Err(MatterStoreError::OperationConflict)
        ));
    }
}
