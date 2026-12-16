//! A bound command is a foreground input on the registered logical conversation.
use super::{actions::acquire_fence, db, projection::Main};
use crate::{NativeProjectHost, ProjectError, SubmitInputRequest};
use peer_protocol::runtime_harness::RuntimeBinding;

#[derive(serde::Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BoundInput {
    pub workspace_id: String,
    pub input_id: String,
    pub matter_id: String,
    pub logical_conversation_id: String,
    pub attempt_id: String,
    pub text: String,
    pub surface: String,
    pub runtime_override: Option<RuntimeBinding>,
}
impl NativeProjectHost {
    pub fn submit_matter_input(
        &self,
        req: &SubmitInputRequest<'_>,
        matter_id: &str,
    ) -> Result<BoundInput, ProjectError> {
        self.submit_bound_input(req, matter_id, None, None)
    }
    pub fn submit_bound_input(
        &self,
        req: &SubmitInputRequest<'_>,
        matter_id: &str,
        binding: Option<&RuntimeBinding>,
        expected: Option<i64>,
    ) -> Result<BoundInput, ProjectError> {
        let w = req.workspace_id;
        if !crate::is_valid_workspace_id(w)
            || matter_id.trim().is_empty()
            || !crate::is_valid_input_id(req.input_id)
            || expected.is_some_and(|v| v <= 0)
        {
            return Err(ProjectError::code("INVALID_INPUT"));
        }
        if req.text.trim().is_empty() {
            return Err(ProjectError::code("EMPTY_INPUT"));
        }
        if req.text.len() > 200_000 {
            return Err(ProjectError::code("INPUT_TOO_LARGE"));
        }
        if req.answer_to.is_some()
            || req.history_ref.is_some()
            || req.history_snapshot_id.is_some()
            || req.history_confirmed.is_some()
            || !req.attachments.is_empty()
            || !req.attachment_refs.is_empty()
            || !req.task_refs.is_empty()
            || !req.anchor_refs.is_empty()
            || !req.quote_refs.is_empty()
            || binding.is_some()
        {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        let bot = self
            .profiles()
            .read_strict(w)?
            .filter(|p| p.is_active() && p.workspace_id == w)
            .and_then(|p| p.registration_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let mut k = db::MatterKernelV10::open_live(self.data_home())
            .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
        let l = k
            .logical_for_bot(w, &bot)
            .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let main = Main {
            workspace: w,
            bot: &bot,
            logical: &l,
        };
        let fence = acquire_fence(self, &mut k, main, None)
            .map_err(|_| ProjectError::code("LEASE_REQUIRED"))?;
        let key = format!("input:{}", req.input_id);
        let attempt_id = k
            .enqueue_scoped_input(
                db::Operation { fence, key: &key },
                &l,
                req.input_id,
                req.text,
                Some(db::TaskInput {
                    bot: &bot,
                    matter: matter_id,
                    expected_version: expected,
                }),
            )
            .map_err(|err| {
                ProjectError::code(match err {
                    db::Error::OperationConflict => "INPUT_THREAD_CONFLICT",
                    db::Error::Conflict => "MATTER_VERSION_CONFLICT",
                    db::Error::Sql(rusqlite::Error::QueryReturnedNoRows) => "NOT_FOUND",
                    db::Error::Fenced => "LEASE_REQUIRED",
                    _ => "MATTER_STORE_UNAVAILABLE",
                })
            })?;
        Ok(BoundInput {
            workspace_id: w.into(),
            input_id: req.input_id.into(),
            matter_id: matter_id.into(),
            logical_conversation_id: l,
            attempt_id,
            text: req.text.into(),
            surface: req.surface.into(),
            runtime_override: None,
        })
    }
}
