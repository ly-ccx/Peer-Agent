//! One explicit, registered desktop retry. The action points to the original
//! store record, never to text supplied by the client.
use super::{db, projection::Main};
use crate::{NativeProjectHost, attachments::original::intact, input_queue::ProjectInput};
use peer_protocol::projection::{
    ActionSubject, AttemptState, ReadProjectionV1Response, RecordedRetryKind, TurnAttemptProjection,
};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

fn complete(home: &Path, ws: &str, message: &Value, quote: Option<&db::DirectQuote>) -> bool {
    let Ok(row) = serde_json::from_value::<ProjectInput>(message.clone()) else {
        return false;
    };
    if !row.thread_target.is_main()
        || row.workspace_id != ws
        || row.surface != "desktop"
        || row.input_id.trim().is_empty()
        || row.answer_to.is_some()
        || row.history_ref.is_some()
        || row.history_snapshot_id.is_some()
        || row.history_confirmed.is_some()
        || row.quote_refs.is_empty() != quote.is_none()
        || !row.anchor_refs.is_empty()
        || !row.attachment_refs.is_empty()
        || !row.task_refs.is_empty()
        || row.resource_feedback.is_some()
    {
        return false;
    }
    let parts = row.attachments.as_deref().unwrap_or_default();
    (!row.text.trim().is_empty() || !parts.is_empty())
        && intact(home, ws, parts)
        && quote.is_none_or(|q| intact(home, ws, &q.attachments))
}

fn check(
    host: &NativeProjectHost,
    main: Main<'_>,
    a: &db::InputAdmission,
    msg: &Value,
    quote: Option<&db::DirectQuote>,
) -> Offer {
    if a.bot != main.bot || host.revalidate_input(main.workspace, a).is_err() {
        Offer::Absent
    } else if complete(host.data_home(), main.workspace, msg, quote) {
        Offer::Enabled(RecordedRetryKind::Direct)
    } else {
        Offer::Blocked("retry_original_unavailable")
    }
}

pub(super) fn allowed(
    host: &NativeProjectHost,
    main: Main<'_>,
    a: &db::InputAdmission,
    msg: &Value,
    quote: Option<&db::DirectQuote>,
) -> bool {
    matches!(check(host, main, a, msg, quote), Offer::Enabled(_))
}

// An unavailable original deserves a concrete explanation. Keep the
// historical failure intact and use the existing disabled-action field.
enum Offer {
    Enabled(RecordedRetryKind),
    Blocked(&'static str),
    Absent,
}

fn offer(
    host: &NativeProjectHost,
    k: &db::MatterKernelV10,
    main: Main<'_>,
    a: &TurnAttemptProjection,
) -> Offer {
    let Ok(version) = i64::try_from(a.version) else {
        return Offer::Absent;
    };
    let result = k.inspect_desktop_retry(
        main.workspace,
        main.bot,
        main.logical,
        &a.attempt_id,
        version,
        |binding, msg, quote| {
            if msg["inputId"] == a.input_id {
                check(host, main, binding, msg, quote)
            } else {
                Offer::Absent
            }
        },
    );
    match result {
        Ok(Some((Offer::Enabled(_), kind))) => Offer::Enabled(kind),
        Ok(Some((verdict, _))) => verdict,
        Ok(None) | Err(db::Error::Conflict | db::Error::Fenced) => Offer::Absent,
        Err(db::Error::Corrupt | db::Error::DigestConflict | db::Error::Invalid) => {
            Offer::Blocked("retry_original_unavailable")
        }
        Err(_) => Offer::Blocked("retry_check_unavailable"),
    }
}

/// The failure is historical. Only this scoped view may add an explicit
/// action for a stopped command. The failure itself remains non-retryable.
pub fn limit_offers(
    host: &NativeProjectHost,
    k: &db::MatterKernelV10,
    main: Main<'_>,
    view: &mut ReadProjectionV1Response,
    connected: bool,
) {
    let mut allowed_ids = HashSet::new();
    for a in &mut view.attempts {
        let id = format!("retry_attempt-{}", a.attempt_id);
        use peer_protocol::projection::{CauseCode, FailureStage, FailureSubjectV1};
        let denied = a.failure.as_ref().is_some_and(|failure| {
            let f = failure.fields();
            f.cause_code == CauseCode::AdmissionDenied
                && f.failure_stage == FailureStage::AcpTurn
                && !f.retryable && f.stop_confirmed == Some(true)
                && matches!(&f.subject, FailureSubjectV1::Attempt{attempt_id} if attempt_id == &a.attempt_id)
        }) && a.action_ids.is_empty();
        let existing = a.retryable && a.failure.as_ref().is_some_and(|f| f.fields().retryable)
            && a.action_ids.contains(&id)
            && view.actions.iter().any(|act| act.action_id==id && act.enabled && act.kind=="retry_attempt"
                && act.version==a.version
                && matches!(&act.subject,ActionSubject::Attempt{attempt_id} if attempt_id==&a.attempt_id));
        let state = if connected
            && (existing || denied)
            && a.state == AttemptState::Failed
            && a.message_id.is_none()
            && a.superseded_by_attempt_id.is_none()
        {
            offer(host, k, main, a)
        } else {
            Offer::Absent
        };
        a.retryable = matches!(state, Offer::Enabled(_));
        if matches!(state, Offer::Absent) {
            a.action_ids.retain(|key| key != &id);
            continue;
        }
        let id = if denied || matches!(state, Offer::Enabled(RecordedRetryKind::ConfirmEffects)) {
            let kind = match state {
                Offer::Enabled(kind) => kind,
                _ => RecordedRetryKind::Direct,
            };
            a.action_ids.retain(|key| key != &id);
            let action = super::projection::action(
                ActionSubject::Attempt {
                    attempt_id: a.attempt_id.clone(),
                },
                &a.attempt_id,
                a.version as i64,
                kind.action(),
                2,
                "重试",
                "Retry",
            );
            let new_id = action.action_id.clone();
            a.action_ids.push(new_id.clone());
            view.actions.push(action);
            new_id
        } else {
            id
        };
        if let Offer::Blocked(reason) = state
            && let Some(act) = view.actions.iter_mut().find(|x| x.action_id == id)
        {
            act.enabled = false;
            act.blocked_reason = Some(reason.into());
        }
        allowed_ids.insert(id);
    }
    view.actions.retain(|act| {
        RecordedRetryKind::from_action(&act.kind).is_none() || allowed_ids.contains(&act.action_id)
    });
    view.actions
        .sort_by(|a, b| (a.priority, &a.action_id).cmp(&(b.priority, &b.action_id)));
}
