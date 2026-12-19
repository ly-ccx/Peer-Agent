use serde_json::json;
use std::{fs, path::Path};
use tempfile::TempDir;
pub fn probe(source: &rusqlite::Connection, root: &Path, w: &str, l: &str, id: &str) {
    use peer_store::matter::{
        MATTER_DATABASE,
        v10::{Fence, ForegroundExecution, MatterKernelV10},
    };
    for case in [
        "surrender",
        "takeover",
        "protocol",
        "challenge",
        "scope",
        "wrong_id",
        "replay",
        "revoked",
    ] {
        let home = TempDir::new().unwrap();
        let path = home.path().join(MATTER_DATABASE);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        source
            .execute("VACUUM INTO ?", [path.to_str().unwrap()])
            .unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        // VACUUM INTO creates a rollback-journal image. Finish provisioning
        // this fixture before presenting it to the WAL-only live reader.
        db.pragma_update(None, "journal_mode", "WAL").unwrap();
        let (bot,attempt,generation,lease,turn,owner,writer,until):(String,String,i64,i64,String,String,i64,i64)=db.query_row("SELECT p.bot_id,p.attempt_id,p.generation,p.lease_epoch,p.turn_id,p.host_owner,p.writer_generation,w.lease_until FROM external_protocol_approvals p JOIN workspace_writer w USING(workspace_id) WHERE p.phase='open' AND p.approval_id=?",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))).unwrap();
        let mut row = peer_store::ApprovalStore::new(root)
            .list_project_turn(w, l, &turn)
            .unwrap()
            .into_iter()
            .find(|a| a["approvalId"] == id)
            .unwrap();
        let fence = Fence {
            workspace: w,
            owner: &owner,
            generation: writer,
            now: chrono::Utc::now().timestamp_millis(),
        };
        let c = ForegroundExecution {
            fence,
            bot: &bot,
            logical: l,
            generation,
            attempt: &attempt,
            turn: &turn,
            lease_generation: lease,
        };
        let mut k = MatterKernelV10::open_live(home.path()).unwrap();
        assert!(k.approval_live(w, l, &turn, id, fence.now).unwrap());
        assert!(!k.foreground_lent(l).unwrap());
        assert!(k.erase_workspace(fence, false).is_err());
        match case {
            "surrender" => k.yield_approvals(fence).unwrap(),
            "takeover" => {
                k.acquire_or_renew_workspace_lease(w, "other", Some(writer), until + 1, 1000)
                    .unwrap();
            }
            "protocol" => {
                db.execute("UPDATE external_protocol_approvals SET protocol=CASE protocol WHEN 'acp' THEN 'codex' ELSE 'acp' END,request_digest=CASE protocol WHEN 'acp' THEN 'codex:' ELSE 'acp:' END||substr(request_digest,length(protocol)+2) WHERE approval_id=?",[id]).unwrap();
                assert!(!k.approval_live(w, l, &turn, id, fence.now).unwrap());
            }
            "challenge" => {
                db.execute("UPDATE external_protocol_approvals SET request_digest=protocol||':'||lower(hex(zeroblob(32))) WHERE approval_id=?",[id]).unwrap();
            }
            "scope" => row["approvalScope"] = json!({"path":"elsewhere"}),
            "wrong_id" => row["approvalId"] = json!("forged"),
            "replay" => k
                .external_permission(c, &row, Some(false), || true)
                .unwrap(),
            _ => {}
        }
        assert!(
            k.external_permission(c, &row, Some(true), || case != "revoked")
                .is_err(),
            "{case}"
        );
        assert!(!k.approval_live(w, l, &turn, id, fence.now).unwrap());
        assert!(db.prepare("SELECT 1 FROM external_protocol_approvals p JOIN turn_attempts a USING(attempt_id) WHERE p.phase='unknown' AND a.state='effect_unknown' AND a.retryable=0 AND p.approval_id=?").unwrap().exists([id]).unwrap(),"{case}");
    }
}
