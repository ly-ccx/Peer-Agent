use super::*;
use peer_store::matter::{
    MATTER_DATABASE,
    v10::{Fence, ForegroundExecution, MatterKernelV10},
};

pub(super) struct InspectRead(pub std::path::PathBuf);
impl PermissionInput for InspectRead {
    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        _: &'a CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = LocalPermissionDecision> + 'a>> {
        Box::pin(async move {
            if prompt["secondaryRead"] == true {
                let row = &prompt["approval"];
                let source = rusqlite::Connection::open(self.0.join(MATTER_DATABASE)).unwrap();
                for case in ["consumed", "surrender", "takeover", "expired"] {
                    probe(&source, row, case);
                }
            }
            LocalPermissionDecision::Approve
        })
    }
}

fn probe(source: &rusqlite::Connection, row: &Value, case: &str) {
    let home = tempdir().unwrap();
    let path = home.path().join(MATTER_DATABASE);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    source
        .execute("VACUUM INTO ?", [path.to_str().unwrap()])
        .unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    // VACUUM INTO creates a rollback-journal image. Finish provisioning
    // this fixture before presenting it to the WAL-only live reader.
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    let id = row["approvalId"].as_str().unwrap();
    let w = row["workspaceId"].as_str().unwrap();
    let l = row["conversationId"].as_str().unwrap();
    let turn = row["turnId"].as_str().unwrap();
    let (owner, writer, until): (String, i64, i64) = db
        .query_row(
            "SELECT owner,generation,lease_until FROM workspace_writer WHERE workspace_id=?",
            [w],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    let (bot,attempt,generation,lease):(String,String,i64,i64)=db.query_row("SELECT p.bot_id,p.attempt_id,p.generation,p.lease_epoch FROM secondary_read_approvals p JOIN turn_attempts a USING(attempt_id) WHERE p.phase='open' AND a.state='running' AND p.approval_id=?",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
    let now = peer_project_agent::parse_iso_ms(&peer_project_agent::now_iso()).unwrap();
    let fence = Fence {
        workspace: w,
        owner: &owner,
        generation: writer,
        now,
    };
    let mut execution = ForegroundExecution {
        fence,
        bot: &bot,
        logical: l,
        generation,
        attempt: &attempt,
        turn,
        lease_generation: lease,
    };
    let mut k = MatterKernelV10::open_live(home.path()).unwrap();
    assert!(k.approval_live(w, l, turn, id, now).unwrap());
    assert!(!k.foreground_lent(l).unwrap());
    assert!(k.erase_workspace(fence, false).is_err());
    let mut forged = row.clone();
    forged["approvalScope"]["kind"] = json!("file-write");
    forged["approvalId"] = json!("write");
    assert!(k.open_secondary_read(execution, &forged).is_err());
    forged = row.clone();
    forged["approvalScope"]["path"] = json!("/different");
    assert!(k.consume_secondary_read(execution, &forged, true).is_err());
    match case {
        "consumed" => k.consume_secondary_read(execution, row, false).unwrap(),
        "expired" => {
            execution.fence.now = until + 1;
        }
        "surrender" => k.yield_approvals(fence).unwrap(),
        _ => {
            k.acquire_or_renew_workspace_lease(w, "other", Some(writer), until + 1, 1000)
                .unwrap();
        }
    }
    assert!(
        !k.approval_live(w, l, turn, id, execution.fence.now)
            .unwrap()
    );
    assert!(k.consume_secondary_read(execution, row, true).is_err());
    if matches!(case, "takeover" | "surrender") {
        assert_eq!(db.query_row("SELECT count(*) FROM secondary_read_approvals p JOIN turn_attempts a USING(attempt_id) WHERE p.phase='unknown' AND a.state='effect_unknown' AND a.retryable=0 AND approval_id=?",[id],|r|r.get::<_,i64>(0)).unwrap(),1);
    }
}

pub(super) struct DenyRead;
impl PermissionInput for DenyRead {
    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        _: &'a CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = LocalPermissionDecision> + 'a>> {
        Box::pin(async move {
            if prompt["secondaryRead"] == true {
                LocalPermissionDecision::Deny
            } else {
                LocalPermissionDecision::Approve
            }
        })
    }
}
