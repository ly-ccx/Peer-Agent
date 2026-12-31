//! User actions are re-derived from the authorized conversation, never from client effect claims.
use super::{
    Result, VNextError as Error, db,
    projection::{self, Main},
};
use peer_protocol::projection::{ActionSubject, ReadProjectionV1Request, RecordedRetryKind};
use serde_json::{Value, json};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Command {
    pub workspace_id: String,
    pub bot_id: String,
    pub logical_conversation_id: String,
    pub action_id: String,
    pub operation_id: String,
    pub expected_version: i64,
    pub answers: Option<Value>,
    pub attempt_id: Option<String>,
    pub confirmed: Option<bool>,
    pub retry_input: Option<bool>,
}

fn pending(reason: &str) -> Value {
    json!({"status":"pending_reconciliation","reason":reason})
}

pub fn execute(
    host: &crate::NativeProjectHost,
    k: &mut db::MatterKernelV10,
    main: Main<'_>,
    kind: &str,
    q: &Command,
) -> Result<Value> {
    execute_inner(host, k, main, kind, q, None)
}

#[cfg(feature = "local-daily")]
pub fn retry_from_desktop(
    host: &crate::NativeProjectHost,
    k: &mut db::MatterKernelV10,
    main: Main<'_>,
    q: &Command,
    current: impl Fn() -> bool,
) -> Result<Value> {
    let (name, parent) = q.action_id.split_once('-').ok_or(Error::Incompatible)?;
    let kind = RecordedRetryKind::from_action(name).ok_or(Error::Incompatible)?;
    if q.confirmed != kind.confirmation()
        || q.attempt_id.is_some()
        || q.retry_input.is_some()
        || q.answers.is_some()
        || q.expected_version <= 0
    {
        return Err(Error::Incompatible);
    }
    if parent.is_empty()
        || q.operation_id != format!("retry-{parent}-{}", q.expected_version)
        || !current()
    {
        return Err(Error::PermissionDenied);
    }
    let result = execute_inner(host, k, main, name, q, Some(&current));
    // Another click can commit between the scoped read and the action
    // check. Once the offer disappears, return only that exact receipt.
    if matches!(
        &result,
        Err(Error::PermissionDenied | Error::Conflict | Error::StaleEpoch)
    ) && current()
        && let Some(child) = k.desktop_retry_receipt(
            main.workspace,
            main.bot,
            main.logical,
            db::DesktopRetryRequest {
                parent,
                expected: q.expected_version,
                kind,
            },
        )?
    {
        return Ok(json!({"status":"committed","receipt":child}));
    }
    result
}

fn execute_inner(
    host: &crate::NativeProjectHost,
    k: &mut db::MatterKernelV10,
    main: Main<'_>,
    kind: &str,
    q: &Command,
    _desktop: Option<&dyn Fn() -> bool>,
) -> Result<Value> {
    if q.workspace_id != main.workspace
        || q.bot_id != main.bot
        || q.logical_conversation_id != main.logical
        || q.action_id.trim().is_empty()
        || q.operation_id.trim().is_empty()
        || q.operation_id.len() > 256
        || q.expected_version <= 0
        || (kind == "decision_gate") != q.answers.is_some()
    {
        return Err(Error::Incompatible);
    }
    if kind == "reconcile" && q.confirmed == Some(true) {
        if q.retry_input.is_some() || q.attempt_id.is_some() {
            return Err(Error::Incompatible);
        }
        let id = q
            .action_id
            .strip_prefix("reconcile-")
            .filter(|id| !id.trim().is_empty())
            .ok_or(Error::Incompatible)?;
        let fence = checked_fence(host, k, main, None, true)?;
        let receipt = db::actor_for(host.data_home())
            .map_err(|_| Error::Retryable)?
            .reconcile_worker(
                db::Operation {
                    fence,
                    key: &q.operation_id,
                },
                main.bot,
                main.logical,
                id,
                q.expected_version,
                db::WorkerResolution::OwnerAcknowledged,
            )?;
        return Ok(json!({"status":"committed","receipt":receipt}));
    }
    let skip = kind == "confirm_skip_unknown";
    if skip {
        let id = q
            .attempt_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .ok_or(Error::Incompatible)?;
        if q.retry_input == Some(true)
            || q.confirmed != Some(true)
            || q.action_id != format!("confirm_skip_unknown-{id}")
        {
            return Err(Error::Incompatible);
        }
        if k.foreground_closed(main.workspace, main.bot, main.logical, id)?
            || k.has_skip_receipt(
                main.workspace,
                main.bot,
                main.logical,
                id,
                q.expected_version,
                &q.operation_id,
            )?
        {
            return Ok(json!({"status":"committed","receipt":id}));
        }
    } else if _desktop.is_none()
        && (q.retry_input.is_some()
            || q.confirmed.is_some()
            || q.attempt_id.is_some()
            || kind == RecordedRetryKind::ConfirmEffects.action())
    {
        return Err(Error::Incompatible);
    }
    let target = _desktop.and_then(|_| q.action_id.split_once('-').map(|(_, id)| id));
    let view = projection::read_scoped(
        k,
        main,
        &ReadProjectionV1Request {
            workspace_id: q.workspace_id.clone(),
            bot_id: q.bot_id.clone(),
            logical_conversation_id: q.logical_conversation_id.clone(),
            after_seq: None,
            cursor: None,
            limit: 1,
            locale: "en".into(),
        },
        vec![],
        projection::MatterWindow::Paged,
        target,
    )?;
    let retry_receipt = |k: &db::MatterKernelV10| -> Result<Option<Value>> {
        if kind == "retry_attempt"
            && let Some(id) = q.action_id.strip_prefix("retry_attempt-")
            && let Some(receipt) = k.legacy_retry_receipt(
                main.workspace,
                main.bot,
                main.logical,
                &q.operation_id,
                id,
                q.expected_version,
            )?
        {
            return Ok(Some(json!({"status":"committed","receipt":receipt})));
        }
        Ok(None)
    };
    if let Some(receipt) = retry_receipt(k)? {
        return Ok(receipt);
    }
    #[cfg(feature = "local-daily")]
    let view = if let Some(current) = _desktop {
        let mut scoped = view;
        super::desktop_retry::limit_offers(host, k, main, &mut scoped, current());
        scoped
    } else {
        view
    };
    let action = view
        .actions
        .iter()
        .find(|a| {
            a.action_id == q.action_id && a.enabled && a.kind == kind && a.subject.has_target()
        })
        .ok_or(Error::PermissionDenied)?;
    if action.version != q.expected_version as u64 {
        return Err(Error::Conflict);
    }
    let w = main.workspace;
    let snap = k.read_bot_projection_snapshot_with_options(
        w,
        main.bot,
        main.logical,
        None,
        db::ProjectionSnapshotOptions::for_read_projection_v1(),
    )?;
    if snap.generation as u64 != view.generation
        || (!skip && snap.snapshot_seq as u64 != view.snapshot_seq)
    {
        return Err(Error::Conflict);
    }
    if snap.writer_mode == db::WorkspaceMode::Paused || !snap.quarantine_reasons.is_empty() {
        return if kind == "reconcile" {
            Ok(pending("workspace_paused"))
        } else {
            Err(Error::PermissionDenied)
        };
    }
    let version = q.expected_version;
    let mut proof = None;
    let mut replay = None;
    if kind == "reconcile" || skip {
        match &action.subject {
            ActionSubject::Attempt { attempt_id } => {
                let a = snap
                    .attempts
                    .iter()
                    .find(|a| {
                        a.attempt_id == *attempt_id
                            && a.version == version
                            && a.state == "effect_unknown"
                    })
                    .ok_or(Error::Conflict)?;
                if skip && q.attempt_id.as_ref() != Some(attempt_id) {
                    return Err(Error::PermissionDenied);
                }
                let message = k.indexed_answer(w, main.bot, main.logical, a)?;
                if message.is_none() && !skip {
                    return Ok(pending("execution_not_proven"));
                }
                proof = Some((a, message));
            }
            ActionSubject::Result { result_id } if !skip => {
                let r = snap
                    .results
                    .iter()
                    .find(|r| r.result_id == *result_id && r.version == version)
                    .ok_or(Error::Conflict)?;
                if r.finalization_status == "unknown"
                    || snap
                        .mailbox
                        .iter()
                        .any(|m| m.run_id == r.run_id && m.state == "unknown")
                {
                    return Ok(pending("external_effect_not_proven"));
                }
                let Some(t) = snap.timeline.iter().find(|t| {
                    t.state == "dead_letter"
                        && r.timeline_delivery_status == "dead_letter"
                        && Some(&t.deterministic_message_id)
                            == r.timeline_message_id
                                .as_ref()
                                .or(r.finalization_reply_message_id.as_ref())
                }) else {
                    return Ok(pending("delivery_not_proven"));
                };
                replay = Some(t);
            }
            _ => return Err(Error::PermissionDenied),
        }
    }
    let fence = acquire_fence(host, k, main, Some(snap.generation))?;
    let op = db::Operation {
        key: &q.operation_id,
        fence,
    };
    let receipt = match (&action.subject, kind) {
        (ActionSubject::Attempt { attempt_id }, name)
            if RecordedRetryKind::from_action(name).is_some() =>
        {
            #[cfg(feature = "local-daily")]
            if let Some(current) = _desktop {
                if !current() {
                    return Err(Error::PermissionDenied);
                }
                let child = db::actor_for(host.data_home())
                    .map_err(|_| Error::Retryable)?
                    .with_kernel(true, |writer| {
                        writer.retry_desktop(
                            op,
                            main.bot,
                            main.logical,
                            db::DesktopRetryRequest {
                                parent: attempt_id,
                                expected: version,
                                kind: RecordedRetryKind::from_action(name)
                                    .ok_or(db::Error::Invalid)?,
                            },
                            |a, msg, quote| {
                                super::desktop_retry::allowed(host, main, a, msg, quote)
                                    && current()
                            },
                        )
                    })?;
                return Ok(json!({"status":"committed","receipt":child}));
            }
            let attempt = k.retry_checked(op, attempt_id, version, |a| {
                host.revalidate_input(&q.workspace_id, a).is_ok()
            })?;
            if let Some(receipt) = retry_receipt(k)? {
                return Ok(receipt);
            }
            attempt
        }
        (ActionSubject::Gate { gate_id }, "decision_gate") => {
            let gate = snap
                .gates
                .iter()
                .find(|g| g.gate_id == *gate_id && g.status == "open")
                .ok_or(Error::Conflict)?;
            let answers = q.answers.as_ref().ok_or(Error::Incompatible)?;
            let receipt = crate::matter::MatterService::new(host.data_home()).owner_gate("project.matter.answer_gate",
                &json!({"version":1,"workspaceId":w,"matterId":gate.matter_id,"gateId":gate_id,
                    "operationId":q.operation_id,"expectedVersion":version,"expectedMatterVersion":gate.expected_matter_version,
                    "answers":answers})).map_err(|e|match e["code"].as_str(){
                        Some("VERSION_CONFLICT"|"IDEMPOTENCY_CONFLICT")=>Error::Conflict,
                        Some("INVALID_INPUT")=>Error::Incompatible,_=>Error::PermissionDenied
                    })?;
            host.publish_matter_changes(w, std::slice::from_ref(&receipt));
            gate_id.clone()
        }
        (ActionSubject::Result { result_id }, "retry_finalization") => {
            let r = snap
                .results
                .iter()
                .find(|r| r.result_id == *result_id && r.finalization_status == "failed")
                .ok_or(Error::Conflict)?;
            let run = snap
                .runs
                .iter()
                .find(|x| x.run_id == r.run_id)
                .ok_or(Error::Conflict)?;
            k.reopen_finalization(
                op,
                db::Run {
                    matter: &r.matter_id,
                    run: &r.run_id,
                    epoch: r.epoch,
                    version: run.version,
                },
                result_id,
                version,
            )?
        }
        (ActionSubject::Attempt { .. }, "reconcile" | "confirm_skip_unknown") => {
            let (a, message) = proof.ok_or(Error::Conflict)?;
            // The same evidence check applies even to direct owner confirmations.
            // A newly provable indexed answer always takes precedence over a skip.
            match message {
                Some(message) if k.verify_all_segments(fence, main.logical).is_ok() => k
                    .reconcile_effect_unknown(
                        op,
                        &a.attempt_id,
                        version,
                        db::Transition::Answered,
                        db::Reconciliation {
                            operation_ref: &a.idempotency_key,
                            evidence_ref: &message,
                            effect_confirmed: true,
                        },
                    )?,
                None if skip && k.verify_all_segments(fence, main.logical).is_ok() => k
                    .skip_unknown_foreground(
                        op,
                        main.bot,
                        main.logical,
                        a,
                        None::<fn(&db::InputAdmission) -> bool>,
                        "execution_not_proven",
                    )?,
                _ => return Ok(pending("segment_integrity_unverified")),
            }
        }
        (ActionSubject::Result { .. }, "reconcile") => {
            if k.verify_all_segments(fence, main.logical).is_err() {
                return Ok(pending("segment_integrity_unverified"));
            }
            let t = replay.ok_or(Error::Conflict)?;
            k.replay_dead_letter(op, &t.deterministic_message_id, t.version)?
        }
        _ => return Err(Error::PermissionDenied),
    };
    Ok(json!({"status":"committed","receipt":receipt}))
}

pub(crate) fn acquire_fence<'a>(
    host: &'a crate::NativeProjectHost,
    k: &mut db::MatterKernelV10,
    main: Main<'a>,
    generation: Option<i64>,
) -> Result<db::Fence<'a>> {
    checked_fence(host, k, main, generation, false)
}

fn checked_fence<'a>(
    host: &'a crate::NativeProjectHost,
    k: &mut db::MatterKernelV10,
    main: Main<'a>,
    generation: Option<i64>,
    reuse_active: bool,
) -> Result<db::Fence<'a>> {
    let w = main.workspace;
    if !host.holds_lease(w) {
        host.ensure_lease(w).map_err(|_| Error::Retryable)?;
        if !host.holds_lease(w) {
            return Err(Error::StaleEpoch);
        }
    }
    if !host
        .profiles()
        .read(w)
        .is_some_and(|p| p.is_active() && p.registration_id.as_deref() == Some(main.bot))
    {
        return Err(Error::PermissionDenied);
    }
    let owner = host.host_id();
    let now = chrono::Utc::now().timestamp_millis();
    let state = k.workspace_writer_state(w)?.ok_or(Error::SourceMissing)?;
    if generation.is_some_and(|g| g != state.generation)
        || (state.owner != owner && state.lease_until > now)
    {
        return Err(Error::StaleEpoch);
    }
    // Reconciliation is one short actor transaction. Avoid a second WAL
    // commit on a healthy lease. write_on rechecks owner, mode and generation.
    let writer =
        if reuse_active && state.owner == owner && state.lease_until > now.saturating_add(5000) {
            state
        } else {
            k.acquire_or_renew_workspace_lease(w, owner, Some(state.generation), now, 15000)?
        };
    let fence = db::Fence {
        workspace: w,
        owner,
        generation: writer.generation,
        now,
    };
    Ok(fence)
}
