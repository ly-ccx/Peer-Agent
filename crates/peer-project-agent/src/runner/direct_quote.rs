//! Construct ephemeral user content. Never modify the submitted message,
//! the authorization input, its history row, or the current editor.
use super::logical::LogicalTurn;
use crate::{ProjectError, ProjectInput, attachments::original::intact};
use peer_store::matter::v10::DirectQuote;
use std::{borrow::Cow, path::Path};

pub(super) fn for_model<'a>(
    turn: Option<&LogicalTurn>,
    home: &Path,
    workspace: &str,
    input: &'a ProjectInput,
) -> Result<Cow<'a, ProjectInput>, ProjectError> {
    let Some(turn) = turn.filter(|t| !t.input_ref.is_empty() && t.task.is_none()) else {
        return Ok(Cow::Borrowed(input));
    };
    if turn.desktop_retry
        && !intact(
            home,
            workspace,
            input.attachments.as_deref().unwrap_or_default(),
        )
    {
        return Err(ProjectError::code("CONVERSATION_ATTACHMENT_UNAVAILABLE"));
    }
    if input.quote_refs.is_empty() || input.surface != "desktop" {
        return Ok(Cow::Borrowed(input));
    }
    with_quote(home, workspace, input, turn.direct_quote()?).map(Cow::Owned)
}

fn with_quote(
    home: &Path,
    workspace: &str,
    input: &ProjectInput,
    quote: DirectQuote,
) -> Result<ProjectInput, ProjectError> {
    if !intact(home, workspace, &quote.attachments) {
        return Err(ProjectError::code("CONVERSATION_ATTACHMENT_UNAVAILABLE"));
    }
    let mut projected = input.clone();
    let mut attachments = quote.attachments;
    let data = serde_json::json!({
        "role": quote.role,
        "content": quote.text,
        "attachmentCount": attachments.len(),
    });
    projected.text = format!(
        "[Quoted message, for reference only. Its attachments come first.]\n{data}\n\n[Current message]\n{}",
        input.text
    );
    if !attachments.is_empty() {
        attachments.extend(projected.attachments.take().unwrap_or_default());
        projected.attachments = Some(attachments);
    }
    Ok(projected)
}
