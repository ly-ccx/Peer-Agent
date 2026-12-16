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
        crate::verifier::delegated_access(self.data_home(), w)?;
        let admission = self
            .freeze_input(&k, main)
            .map_err(|_| ProjectError::code("BINDING_INVALID"))?;
        let key = format!("input:{}", req.input_id);
        let attempt_id = k
            .enqueue_admitted_input(
                db::Operation { fence, key: &key },
                &l,
                req.input_id,
                req.text,
                Some(db::TaskInput {
                    surface: req.surface,
                    bot: &bot,
                    matter: matter_id,
                    expected_version: expected,
                }),
                Some(&admission),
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

use crate::{BotProfile, runtime_binding::DirectRuntimeSelection};
use peer_protocol::{projection::CauseCode, runtime_harness::RuntimeKind};
use peer_store::PolicyStore;

impl NativeProjectHost {
    pub(crate) fn input_principal(
        &self,
        w: &str,
        bot: &str,
    ) -> Result<(BotProfile, u64), CauseCode> {
        input_principal(self.data_home(), w, bot)
    }
    pub(crate) fn provider_identity(
        &self,
        p: &BotProfile,
        binding: &RuntimeBinding,
    ) -> Result<String, CauseCode> {
        provider_identity(self.data_home(), p, binding)
    }
    fn freeze_input(
        &self,
        k: &db::MatterKernelV10,
        main: Main<'_>,
    ) -> Result<db::InputAdmission, CauseCode> {
        let (profile, policy_revision) = self.input_principal(main.workspace, main.bot)?;
        let h = k
            .foreground_head(main.workspace, main.bot, main.logical)
            .map_err(|_| CauseCode::BindingInvalid)?;
        let (locked, binding) = match h.runtime {
            Some(runtime) => (runtime.locked, runtime.binding),
            None => {
                let sel = self
                    .new_direct_runtime(&profile, None, true)
                    .map_err(|_| CauseCode::BindingInvalid)?;
                let path = self
                    .direct_workspace_path(main.workspace)
                    .map_err(|_| CauseCode::AdmissionDenied)?;
                (
                    sel.conversation_lock(&path, crate::now_iso()),
                    sel.exact_binding(),
                )
            }
        };
        let provider_digest = self.provider_identity(&profile, &binding)?;
        Ok(db::InputAdmission {
            memory_epoch: None,
            memory_admission: serde_json::Value::Null,
            bot: main.bot.to_owned(),
            generation: h.generation,
            locked,
            binding,
            policy_revision,
            provider_digest,
        })
    }
    /// Never use the currently selected runtime to repair a failed historical input.
    pub fn revalidate_input(&self, w: &str, a: &db::InputAdmission) -> Result<(), CauseCode> {
        let (profile, revision) = self.input_principal(w, &a.bot)?;
        if revision != a.policy_revision {
            return Err(CauseCode::AdmissionDenied);
        }
        let path = self
            .direct_workspace_path(w)
            .map_err(|_| CauseCode::AdmissionDenied)?;
        let sel = DirectRuntimeSelection::for_locked(
            self.data_home(),
            &path,
            &a.locked,
            Some(&a.binding),
        )
        .map_err(|_| CauseCode::BindingInvalid)?;
        self.check_direct_target(&profile, &sel)
            .map_err(|_| CauseCode::AdmissionDenied)?;
        if self.provider_identity(&profile, &a.binding)? != a.provider_digest {
            return Err(CauseCode::ModelMismatch);
        }
        Ok(())
    }
}

fn input_principal(
    home: &std::path::Path,
    w: &str,
    bot: &str,
) -> Result<(BotProfile, u64), CauseCode> {
    let profile = crate::BotProfileStore::new(home)
        .read_strict(w)
        .map_err(|_| CauseCode::ProfileMissing)?
        .filter(|p| p.is_active() && p.registration_id.as_deref() == Some(bot))
        .ok_or(CauseCode::AdmissionDenied)?;
    let policy = PolicyStore::new(home)
        .read_existing(w)
        .map_err(|_| CauseCode::AdmissionDenied)?;
    if profile.agent_conversation_id.as_ref() != Some(&policy.conversation_id)
        || policy.workspace_id != w
    {
        return Err(CauseCode::AdmissionDenied);
    }
    Ok((profile, policy.revision))
}
fn provider_identity(
    home: &std::path::Path,
    p: &BotProfile,
    binding: &RuntimeBinding,
) -> Result<String, CauseCode> {
    let role = if binding.kind == RuntimeKind::Peer {
        let sel = peer_runtime::model_catalog::resolve_harness_model(
            home,
            "project_agent",
            p.model_policy.as_ref(),
            binding,
        )
        .map_err(|_| CauseCode::ModelMismatch)?;
        Some(serde_json::json!([
            sel.entry.provider_id,
            sel.entry.model_id,
            sel.selection
        ]))
    } else {
        None
    };
    let accounts = peer_store::usage_accounts::UsageAccounts::source_revision(home)
        .map_err(|_| CauseCode::BindingInvalid)?;
    Ok(crate::sha256_json(&serde_json::json!([
        binding, role, accounts
    ])))
}

pub(crate) fn check_task_account(
    home: &std::path::Path,
    w: &str,
    bot: &str,
    revision: u64,
    digest: &str,
    binding: &RuntimeBinding,
) -> Result<(), CauseCode> {
    let (profile, policy) = input_principal(home, w, bot)?;
    if policy != revision || provider_identity(home, &profile, binding)? != digest {
        return Err(CauseCode::AdmissionDenied);
    }
    Ok(())
}

pub(crate) fn task_context(
    home: &std::path::Path,
    w: &str,
    id: &str,
    brief: u64,
) -> Result<serde_json::Value, ProjectError> {
    let mut facts = crate::matter::MatterService::new(home)
        .turn_context(w, id)
        .map_err(|_| ProjectError::code("MATTER_CONTEXT_UNAVAILABLE"))?;
    if facts["briefRevision"] != brief || facts["historyWithheld"] == true {
        return Err(ProjectError::code("MATTER_TARGET_FROZEN"));
    }
    facts["matterId"] = serde_json::json!(id);
    Ok(facts)
}

/// Both the embedded host and RPC scheduler use the same one-shot transport.
/// The caller owns the running CAS and must recheck the fence at commit.
pub async fn execute_isolated(
    home: &std::path::Path,
    input: &db::ClaimedInput,
    claim: db::InputTransport,
    peer: Option<&peer_runtime::model::NativeModel>,
    authority: &(dyn Fn() -> bool + Send + Sync),
    cancel: &peer_runtime::CancellationToken,
) -> Result<String, Option<CauseCode>> {
    use peer_runtime::harness::task::{TaskFailure, TaskRequest};
    use std::time::Duration;
    if !authority() || cancel.is_cancelled() {
        return Err(Some(CauseCode::AdmissionDenied));
    }
    let rules = crate::system_context::isolated_input_rules();
    if claim.matter != input.matter || claim.bot != input.admission.bot {
        return Err(Some(CauseCode::AdmissionDenied));
    }
    let mut messages = Vec::new();
    if let Some(id) = &input.matter {
        let facts = task_context(
            home,
            &claim.workspace,
            id,
            input
                .brief_revision
                .ok_or(Some(CauseCode::AdmissionDenied))?,
        )
        .map_err(|_| Some(CauseCode::AdmissionDenied))?;
        messages.push(serde_json::json!({"role":"user","content":serde_json::json!({"matter":facts}).to_string()}));
    }
    messages.push(serde_json::json!({"role":"user","content":input.text}));
    let history = serde_json::json!({"messages":messages});
    if input.admission.binding.kind == RuntimeKind::Peer {
        let model = peer.ok_or(Some(CauseCode::ModelLoadFailed))?;
        let response = tokio::time::timeout(
            Duration::from_secs(60),
            model.turn(rules, &history, &serde_json::json!([]), cancel),
        )
        .await
        .map_err(|_| None)?
        .map_err(|e| e.http_status.map(|_| CauseCode::ModelLoadFailed))?;
        let text = response.content.trim();
        if !response.calls.is_empty() || text.is_empty() || text.len() > 200_000 {
            return Err(Some(CauseCode::HelperInvalidReply));
        }
        return Ok(text.to_owned());
    }
    let prompt = crate::system_context::external_task_prompt(rules, &history);
    let logical = claim.logical.clone();
    let req = TaskRequest {
        home,
        logical: &logical,
        claim: db::TransportClaim::Input(claim),
        binding: &input.admission.binding,
        model_selection: None,
        prompt: &prompt,
        authority,
    };
    let local = cancel.child_token();
    match tokio::time::timeout(Duration::from_secs(85), req.execute(&local)).await {
        Ok(Ok(text)) => Ok(text),
        Ok(Err(TaskFailure::Unavailable)) => Err(Some(CauseCode::AdmissionDenied)),
        Ok(Err(TaskFailure::Failed)) => Err(Some(CauseCode::HelperInvalidReply)),
        _ => {
            local.cancel();
            Err(None)
        }
    }
}
