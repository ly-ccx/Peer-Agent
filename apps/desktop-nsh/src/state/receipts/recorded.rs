//! Keep the projected action the user saw. A late click must never pick a
//! successor. Retrying and drafting a follow-up are different operations.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
struct RecordedTarget {
    source: send_check::ClickSource,
    bot: String,
    input: String,
    row: String,
    diagnostic: String,
    attempt: String,
    version: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedRetry(RecordedTarget);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecordedFollowUp {
    target: RecordedTarget,
    excerpt: String,
}

struct RecordedMessage<'a> {
    target: RecordedTarget,
    projection: &'a ProjectionSnapshot,
    attempt: &'a TurnAttemptProjection,
    message: &'a ConversationMessage,
}

impl RecordedTarget {
    fn capture<'a>(
        s: &'a RuntimeSnapshot,
        ws: &str,
        input: &str,
        row: &str,
        diagnostic: &str,
    ) -> Option<RecordedMessage<'a>> {
        if !cfg!(all(
            target_os = "macos",
            feature = "local-daily",
            not(feature = "local-acceptance")
        )) || input.is_empty()
            || diagnostic.is_empty()
            || s.send_checks.contains_key(input)
            || s.send_checks.contains_key(row)
        {
            return None;
        }
        let source = send_check::ClickSource::capture(s, ws)?;
        let bot = s.bots.iter().find(|b| b.workspace_id == ws)?;
        let p = s.projections.get(ws)?;
        let c = s.conversations.get(ws)?;
        if c.logical_conversation_id != source.logical
            || p.logical_conversation_id != source.logical
            || bot.effective_bot_id() != source.origin.registration
        {
            return None;
        }
        let mut rows = c
            .messages
            .iter()
            .filter(|m| m.role == ConversationRole::User && m.input_id.as_deref() == Some(input));
        let message = rows.next()?;
        if message.id != row || rows.next().is_some() {
            return None;
        }
        let mut attempts = p
            .attempts
            .iter()
            .filter(|a| a.input_id == input && a.superseded_by_attempt_id.is_none());
        let a = attempts.next()?;
        if attempts.next().is_some()
            || a.state != AttemptState::Failed
            || a.version == 0
            || a.attempt_id.is_empty()
            || a.failure.as_ref()?.fields().diagnostic_id != diagnostic
        {
            return None;
        }
        Some(RecordedMessage {
            target: Self {
                source,
                bot: bot.effective_bot_id().into(),
                input: input.into(),
                row: row.into(),
                diagnostic: diagnostic.into(),
                attempt: a.attempt_id.clone(),
                version: a.version,
            },
            projection: p,
            attempt: a,
            message,
        })
    }
}

impl RecordedFollowUp {
    fn offered(
        s: &RuntimeSnapshot,
        ws: &str,
        input: &str,
        row: &str,
        diagnostic: &str,
    ) -> Option<Self> {
        let RecordedMessage {
            target,
            projection: p,
            attempt: a,
            message,
        } = RecordedTarget::capture(s, ws, input, row, diagnostic)?;
        if !command_denial(a) || retry(p, a).is_some() {
            return None;
        }
        Some(Self {
            target,
            excerpt: message.content.chars().take(120).collect(),
        })
    }

    pub(in crate::state) fn quote(
        &self,
        s: &RuntimeSnapshot,
        source: &send_check::ClickSource,
        sender: &str,
    ) -> Option<QuoteReference> {
        let t = &self.target;
        if source != &t.source
            || Self::offered(
                s,
                &t.source.origin.workspace,
                &t.input,
                &t.row,
                &t.diagnostic,
            )
            .as_ref()
                != Some(self)
        {
            return None;
        }
        Some(QuoteReference {
            message_id: t.row.clone(),
            sender_name: sender.into(),
            excerpt: self.excerpt.clone(),
        })
    }
}

impl RecordedRetry {
    pub(in crate::state) fn workspace(&self) -> &str {
        &self.0.source.origin.workspace
    }

    fn offered(
        s: &RuntimeSnapshot,
        ws: &str,
        input: &str,
        row: &str,
        diagnostic: &str,
    ) -> Option<Self> {
        let RecordedMessage {
            target,
            projection: p,
            attempt: a,
            ..
        } = RecordedTarget::capture(s, ws, input, row, diagnostic)?;
        (a.retryable && retry(p, a)?.action_id == format!("retry_attempt-{}", a.attempt_id))
            .then_some(Self(target))
    }
    fn current(&self, s: &RuntimeSnapshot) -> bool {
        Self::offered(
            s,
            self.workspace(),
            &self.0.input,
            &self.0.row,
            &self.0.diagnostic,
        )
        .as_ref()
            == Some(self)
    }

    fn action_params(&self) -> peer_contract::responses::ProjectionActionParams {
        peer_contract::responses::ProjectionActionParams {
            workspace_id: self.workspace().into(),
            bot_id: self.0.bot.clone(),
            logical_conversation_id: self.0.source.logical.clone(),
            action_id: format!("retry_attempt-{}", self.0.attempt),
            operation_id: format!("retry-{}-{}", self.0.attempt, self.0.version),
            expected_version: self.0.version,
            attempt_id: None,
            confirmed: None,
            retry_input: None,
            answers: None,
        }
    }

    pub(in crate::state) async fn submit(
        &self,
        bridge: &RuntimeBridge,
        rpc: &PeerRpcClient,
    ) -> bool {
        if !bridge.snapshot.lock().is_ok_and(|s| {
            self.current(&s)
                && send_check::admissible(
                    bridge,
                    rpc,
                    &s,
                    &self.0.source,
                    self.workspace(),
                    &self.0.input,
                )
        }) {
            return false;
        }
        let params = self.action_params();
        let call = rpc.call::<peer_contract::registry::ProjectBotRetryAttempt>(&params);
        tokio::time::timeout(std::time::Duration::from_secs(8), call)
            .await
            .is_ok_and(|outcome| {
                outcome.is_ok_and(|result| {
                    result.status.as_deref() == Some("committed")
                        && result
                            .receipt
                            .is_some_and(|id| !id.trim().is_empty() && id != self.0.attempt)
                })
            })
    }
}

impl RuntimeBridge {
    pub(crate) fn recorded_follow_up(
        &self,
        ws: &str,
        input: &str,
        row: &str,
        diagnostic: &str,
    ) -> Option<RecordedFollowUp> {
        RecordedFollowUp::offered(&*self.snapshot.lock().ok()?, ws, input, row, diagnostic)
    }

    pub(crate) fn recorded_retry(
        &self,
        ws: &str,
        input: &str,
        row: &str,
        diagnostic: &str,
    ) -> Option<RecordedRetry> {
        RecordedRetry::offered(&*self.snapshot.lock().ok()?, ws, input, row, diagnostic)
    }

    pub(crate) fn submit_recorded_retry(&self, click: RecordedRetry) -> bool {
        let tx = self.worker_tx.lock().ok().and_then(|tx| tx.clone());
        tx.is_some_and(|tx| {
            self.snapshot.lock().is_ok_and(|s| {
                click.current(&s) && tx.send(AppCommand::RetryRecorded(Box::new(click))).is_ok()
            })
        })
    }
}
