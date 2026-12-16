//! Host-authorized Worker mail never enters the standalone coordination journal.
use super::*;
use peer_store::matter::v10::{Fence, MatterKernelV10, Operation, Run};

pub(super) fn publish(
    home: &Path,
    hub: &CoordinationHub,
    bound: &Binding,
    plan: &Value,
    call: &str,
    question: bool,
    body: &Value,
) -> Result<String, ProjectError> {
    let stale = || ProjectError::code("coordination_request_stale");
    let unavailable = |_| ProjectError::code("MATTER_STORE_UNAVAILABLE");
    let w = &bound.workspace_id;
    let matter = bound.matter_id.as_deref().ok_or_else(stale)?;
    let epoch = hub.lease_epoch(w).ok_or_else(stale)?;
    let owner = hub.lease_owner(w, &epoch).ok_or_else(stale)?;
    let profile = crate::BotProfileStore::new(home)
        .read_strict(w)?
        .filter(|p| p.is_active() && p.workspace_id == *w)
        .ok_or_else(stale)?;
    let mut k = MatterKernelV10::open_live(home).map_err(unavailable)?;
    let origin = &plan["delegationOrigin"];
    let attempt = match &origin["attemptNo"] {
        Value::Null => 1,
        n => n.as_i64().ok_or_else(stale)?,
    };
    let auth = k
        .resolve_active_run_authority(
            w,
            &bound.session_id,
            i64::try_from(bound.follow_up_epoch).map_err(|_| stale())?,
            attempt,
        )
        .map_err(unavailable)?
        .ok_or_else(stale)?;
    if auth.matter.matter_id != matter
        || Some(&auth.matter.owner_bot_id) != profile.registration_id.as_ref()
        || origin["matterBriefRevision"] != auth.run.brief_revision
        || auth.matter.brief_revision != auth.run.brief_revision
        || call.is_empty()
        || stopped(plan)
    {
        return Err(stale());
    }
    let now = chrono::Utc::now().timestamp_millis();
    let writer = k
        .workspace_writer_state(w)
        .map_err(unavailable)?
        .ok_or_else(stale)?;
    if writer.owner != owner || writer.lease_until <= now || !hub.holds_generation(w, &epoch) {
        return Err(ProjectError::code("LEASE_REQUIRED"));
    }
    let key = crate::sha256_json(&json!([
        "worker_mail",
        auth.run.run_id,
        bound.execution_epoch,
        call
    ]));
    let op = Operation {
        key: &key,
        fence: Fence {
            workspace: w,
            owner: &owner,
            generation: writer.generation,
            now,
        },
    };
    let run = Run {
        matter,
        run: &auth.run.run_id,
        epoch: auth.run.epoch,
        version: auth.run.version,
    };
    let kind = if question { "question" } else { "notice" };
    if let Some(seq) = k
        .worker_mail_receipt(op, run, kind, body)
        .map_err(|_| stale())?
    {
        return Ok(seq);
    }
    if question {
        k.post_question(op, run, auth.matter.revision, body)
    } else {
        k.post_notice(op, run, body)
    }
    .map_err(|_| stale())
}

#[test]
fn bound_worker_retries_one_question_without_materializing_a_thread_or_journal() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(workspace.path(), Some("Bot")).unwrap();
    let w = &entry.workspace_id;
    let bot = profile.registration_id.unwrap();
    let mut k = MatterKernelV10::open_live(home.path()).unwrap();
    let l = k.register_bot(w, &bot).unwrap();
    host.ensure_lease(w).unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let state = k
        .acquire_or_renew_workspace_lease(w, host.host_id(), Some(1), now, 60000)
        .unwrap();
    let fence = Fence {
        workspace: w,
        owner: host.host_id(),
        generation: state.generation,
        now,
    };
    let run = Run {
        matter: "m",
        run: "run",
        epoch: 0,
        version: 1,
    };
    k.initialize_run(
        Operation {
            fence,
            key: "start",
        },
        &l,
        run,
        "session",
        &json!({"deliveryContract":"code_patch","executionMode":"write","isolation":"worktree"}),
        60000,
    )
    .unwrap();
    let plan = json!({"planId":"plan","status":"executing","runner":{"status":"running"},"delegationOrigin":{"depth":1,"phase":"running","workspaceId":w,"matterId":"m","matterBriefRevision":1,"sessionId":"session","parentConversationId":l,"workerConversationId":"worker","executionGeneration":"exec"}});
    let bound = binding(&plan, None).unwrap();
    let hub = host.coordination();
    let before = hub.read_state(w).unwrap();
    let send = |call: &str, question: bool, body: &str| {
        publish(
            home.path(),
            hub,
            &bound,
            &plan,
            call,
            question,
            &json!({"text":body}),
        )
    };
    assert_eq!(send("notice", false, "progress").unwrap(), "1");
    assert_eq!(send("question", true, "choose").unwrap(), "2");
    assert_eq!(send("question", true, "choose").unwrap(), "2");
    assert!(send("question", true, "forged").is_err());
    assert!(send("second", true, "more").is_err());
    let ctx = k
        .read_task_turn_context(w, "m", "run", 0, Some(2), 8)
        .unwrap();
    assert_eq!(ctx.authority.run.state, "waiting");
    assert_eq!(ctx.target.unwrap().kind, "question");
    assert_eq!(hub.read_state(w).unwrap(), before);
    assert!(
        host.conversations()
            .read_metadata("m")
            .unwrap()
            .metadata
            .is_none()
    );
    host.release_lease(w).unwrap();
    assert!(send("late", false, "late").is_err());
}
