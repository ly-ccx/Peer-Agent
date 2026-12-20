//! One native turn ordering for Goal, ordinary conversation, headless and ACP
//! Hosts. Visibility, grants, durable facts and real completion belong to Hosts.
use crate::{
    CancellationToken,
    capability::CapabilityError,
    input_diagnostic::InputDiagnostic,
    model::{ModelContinuation, ModelError, ModelToolCall, ModelTurn},
    progress::{ProgressDecision, ProgressFact, STALLED, StallDetector},
};

/// Inference failures retain their diagnostics through the host loop. Local
/// capability and authority errors keep their existing stable codes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TurnError {
    Host(CapabilityError),
    Inference(ModelError),
}
impl TurnError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Host(error) => error.0,
            Self::Inference(error) => error.code,
        }
    }
    pub(crate) fn into_inference(self) -> Option<ModelError> {
        match self {
            Self::Inference(error) => Some(error),
            Self::Host(_) => None,
        }
    }
    pub(crate) fn failure_detail(&self) -> Option<String> {
        match self {
            Self::Host(error) => error.failure_message().map(str::to_owned),
            Self::Inference(error) => error.format_diagnostic(),
        }
    }
}
impl From<CapabilityError> for TurnError {
    fn from(error: CapabilityError) -> Self {
        Self::Host(error)
    }
}
impl From<ModelError> for TurnError {
    fn from(error: ModelError) -> Self {
        Self::Inference(error)
    }
}
impl From<peer_store::StoreError> for TurnError {
    fn from(error: peer_store::StoreError) -> Self {
        Self::Host(error.into())
    }
}
impl From<TurnError> for CapabilityError {
    fn from(error: TurnError) -> Self {
        Self(error.code())
    }
}

pub(crate) trait TurnHost {
    fn load_progress(&mut self) -> Result<Option<StallDetector>, CapabilityError> {
        Ok(None)
    }

    fn report_progress(
        &mut self,
        _state: &StallDetector,
        _decision: ProgressDecision,
    ) -> Result<(), CapabilityError> {
        Ok(())
    }

    fn apply_progress_reminder(&mut self, _reminder: String) {}

    fn ingest_pending_user_input(&mut self) -> Result<bool, CapabilityError> {
        Ok(false)
    }

    fn check_completion_guard(&mut self) -> Result<bool, CapabilityError> {
        Ok(false)
    }

    /// Prepare/send through the actual model/Context seam and capture usage,
    /// including errors. Revalidate the live principal before returning calls.
    async fn request(&mut self) -> Result<ModelTurn, TurnError>;
    async fn record_assistant(&mut self, turn: &ModelTurn) -> Result<(), CapabilityError>;
    /// Return only after the Host has settled the grant, result and Evidence.
    /// Unknown effects remain errors.
    async fn execute_call(&mut self, call: ModelToolCall) -> Result<ToolStep, CapabilityError>;
    /// Bind authentic provider continuation to the committed canonical history.
    async fn completed(
        &mut self,
        continuation: Option<ModelContinuation>,
        ids: &[String],
    ) -> Result<(), CapabilityError>;
}

pub(crate) enum ToolStep {
    Continue(String),
    Settled(String, Box<ProgressFact>),
    RejectedInput(String, InputDiagnostic),
    UserInputUnavailable,
    RequestedUserInput,
    RequestedParentInput {
        call_id: String,
        payload: peer_protocol::ParentQuestionPayload,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LoopStop {
    Replied,
    UserInputUnavailable,
    RequestedUserInput,
    RequestedParentInput {
        call_id: String,
        payload: peer_protocol::ParentQuestionPayload,
    },
    MaxTurns,
}
impl LoopStop {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Replied => "replied",
            Self::UserInputUnavailable => crate::providers::interaction::UNAVAILABLE,
            Self::RequestedUserInput => "requested_user_input",
            Self::RequestedParentInput { .. } => "requested_parent_input",
            Self::MaxTurns => "max_turns",
        }
    }
}
pub(crate) struct LoopOutcome {
    pub stop: LoopStop,
    pub content: String,
    pub tool_calls: usize,
    pub input_rejection: Option<InputDiagnostic>,
}
impl LoopOutcome {
    pub(crate) fn exhausted_input_detail(&self) -> Option<String> {
        if self.stop != LoopStop::MaxTurns {
            return None;
        }
        self.input_rejection.as_ref().map(|input| {
            format!(
                "The turn reached its tool-turn limit after an input rejection. {}",
                input.message()
            )
        })
    }
}
fn current(owned: &CancellationToken, external: &CancellationToken) -> Result<(), CapabilityError> {
    if owned.is_cancelled() || external.is_cancelled() {
        Err(CapabilityError("CANCELLED"))
    } else {
        Ok(())
    }
}
pub(crate) async fn run(
    host: &mut impl TurnHost,
    max_turns: Option<usize>,
    owned: &CancellationToken,
    external: &CancellationToken,
) -> Result<LoopOutcome, TurnError> {
    if max_turns == Some(0) {
        return Err(CapabilityError("invalid_max_turns").into());
    }
    let mut progress = host.load_progress()?;
    let mut pending_reminder = progress
        .as_ref()
        .is_some_and(StallDetector::reminder_pending);
    let mut turns = 0usize;
    let mut tool_calls = 0usize;
    let mut content = String::new();
    let mut input_rejection = None;
    while max_turns.is_none_or(|limit| turns < limit) {
        current(owned, external)?;
        if progress.as_ref().is_some_and(StallDetector::stalled) {
            return Err(CapabilityError(STALLED).into());
        }
        if pending_reminder && let Some(progress) = &progress {
            host.apply_progress_reminder(progress.reminder());
            pending_reminder = false;
        }
        let mut turn = host.request().await?;
        current(owned, external)?;
        if turn.calls.is_empty()
            || turn
                .calls
                .iter()
                .any(|call| call.name != "read_tool_result")
        {
            turns = turns
                .checked_add(1)
                .ok_or(CapabilityError("runtime_counter_limit"))?;
        }
        if !turn.content.is_empty() || !turn.thinking.is_empty() {
            host.record_assistant(&turn).await?;
            content = std::mem::take(&mut turn.content);
        }
        if turn.calls.is_empty() {
            if max_turns.is_none_or(|limit| turns < limit) && host.ingest_pending_user_input()? {
                continue;
            }
            if max_turns.is_none_or(|limit| turns < limit) && host.check_completion_guard()? {
                continue;
            }
            return Ok(LoopOutcome {
                stop: LoopStop::Replied,
                content,
                tool_calls,
                input_rejection: None,
            });
        }
        crate::model::notify_phase(crate::model::RequestPhase::ExecutingTool);
        let mut ids = Vec::with_capacity(turn.calls.len());
        let mut observations = Vec::new();
        input_rejection = None;
        for call in std::mem::take(&mut turn.calls) {
            current(owned, external)?;
            let supplement = call.name == "read_tool_result";
            let step = host.execute_call(call).await?;
            if !supplement {
                tool_calls = tool_calls
                    .checked_add(1)
                    .ok_or(CapabilityError("runtime_counter_limit"))?;
            }
            match step {
                ToolStep::Continue(id) => ids.push(id),
                ToolStep::Settled(id, fact) => {
                    ids.push(id);
                    observations.push(*fact);
                }
                ToolStep::RejectedInput(id, diagnostic) => {
                    input_rejection = Some(diagnostic);
                    ids.push(id);
                }
                ToolStep::UserInputUnavailable => {
                    return Ok(LoopOutcome {
                        stop: LoopStop::UserInputUnavailable,
                        content,
                        tool_calls,
                        input_rejection: None,
                    });
                }
                ToolStep::RequestedParentInput { call_id, payload } => {
                    return Ok(LoopOutcome {
                        stop: LoopStop::RequestedParentInput { call_id, payload },
                        content,
                        tool_calls,
                        input_rejection: None,
                    });
                }
                ToolStep::RequestedUserInput => {
                    return Ok(LoopOutcome {
                        stop: LoopStop::RequestedUserInput,
                        content,
                        tool_calls,
                        input_rejection: None,
                    });
                }
            }
        }
        // A signed Gemini function-call block embeds the original arguments.
        // Its unsigned historical encoder can carry the safe canonical pair.
        let continuation = turn.continuation.filter(|native| {
            input_rejection.is_none() || native.wire != crate::model::wire::Wire::Gemini
        });
        host.completed(continuation, &ids).await?;
        current(owned, external)?;
        if let Some(progress) = &mut progress
            && !observations.is_empty()
        {
            let decision = progress.settle_round(observations);
            host.report_progress(progress, decision)?;
            match decision {
                ProgressDecision::Continue => {}
                ProgressDecision::Remind => pending_reminder = true,
                ProgressDecision::Stalled => return Err(CapabilityError(STALLED).into()),
            }
        }
    }
    Ok(LoopOutcome {
        stop: LoopStop::MaxTurns,
        content,
        tool_calls,
        input_rejection,
    })
}

pub(crate) fn apply_assistant_thinking(record: &mut serde_json::Value, turn: &ModelTurn) {
    if turn.thinking.is_empty() {
        return;
    }
    let mut segments = vec![serde_json::json!({
        "type": "thinking",
        "content": turn.thinking,
    })];
    if !turn.content.is_empty() {
        segments.push(serde_json::json!({
            "type": "text",
            "content": turn.content,
        }));
    }
    record["thinkingContent"] = serde_json::json!(turn.thinking);
    record["segments"] = serde_json::Value::Array(segments);
}

#[cfg(test)]
mod tests;
