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

    pub fn wake_main_bot_for_gate(
        &self,
        workspace_id: &str,
        target: &db::StrandedMainBotGate,
        self_heal: bool,
    ) -> Result<bool, ProjectError> {
        let mut k = db::MatterKernelV10::open_live(self.data_home())
            .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
        if k.has_effect_unknown_for_matter(workspace_id, &target.matter_id)
            .unwrap_or(true)
        {
            return Ok(false);
        }
        let summary = summarize_gate_answer(&target.questions_json, &target.answers_json);
        let input_id = gate_resume_input_id(&target.gate_id, target.gate_version);
        let text = format!(
            "[Decision Gate Answered]\nmatterId: {}\ngateId: {} (v{})\nownerDecision: {}\n\nThe owner has recorded their decision. Inspect this Matter and resume or hand off execution cleanly.",
            target.matter_id, target.gate_id, target.gate_version, summary
        );
        let req = SubmitInputRequest {
            workspace_id,
            input_id: &input_id,
            surface: "decision_gate",
            text: &text,
            anchor_refs: Vec::new(),
            quote_refs: Vec::new(),
            task_refs: Vec::new(),
            attachment_refs: Vec::new(),
            attachments: Vec::new(),
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        };
        let (submitted_input_id, submitted_attempt_id) = if k
            .is_autonomous_chain_limit_gate(workspace_id, &target.gate_id)
            .unwrap_or(false)
        {
            let main = Main {
                workspace: workspace_id,
                bot: &target.bot_id,
                logical: &target.logical_conversation_id,
            };
            let fence = acquire_fence(self, &mut k, main, None)
                .map_err(|_| ProjectError::code("LEASE_REQUIRED"))?;
            crate::verifier::delegated_access(self.data_home(), workspace_id)?;
            let admission = self
                .freeze_input(&k, main)
                .map_err(|_| ProjectError::code("BINDING_INVALID"))?;
            let op_key = format!("input:{input_id}");
            let attempt_id = k
                .enqueue_autonomous_gate_resume(
                    db::Operation {
                        fence,
                        key: &op_key,
                    },
                    &target.bot_id,
                    &target.logical_conversation_id,
                    &target.matter_id,
                    &input_id,
                    &text,
                    &admission,
                )
                .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
            (input_id.clone(), attempt_id)
        } else {
            let submitted = self.submit_matter_input(&req, &target.matter_id)?;
            (submitted.input_id, submitted.attempt_id)
        };
        if self_heal {
            let main = Main {
                workspace: workspace_id,
                bot: &target.bot_id,
                logical: &target.logical_conversation_id,
            };
            if let Ok(fence) = acquire_fence(self, &mut k, main, None) {
                let _ = k.record_gate_self_heal_receipt(
                    fence,
                    &target.matter_id,
                    &target.gate_id,
                    target.gate_version,
                    "heal_main_bot_gate",
                    &serde_json::json!({
                        "kind": "main_bot_gate",
                        "gateId": target.gate_id,
                        "gateVersion": target.gate_version,
                        "matterId": target.matter_id,
                        "inputId": submitted_input_id,
                        "attemptId": submitted_attempt_id,
                    }),
                );
            }
        }
        Ok(true)
    }

    pub fn wake_main_bot_for_decision(
        &self,
        workspace_id: &str,
        matter_id: &str,
        request_id: &str,
        receipt_id: &str,
        summary: &str,
    ) -> Result<bool, ProjectError> {
        let k = db::MatterKernelV10::open_live(self.data_home())
            .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
        if k.has_effect_unknown_for_matter(workspace_id, matter_id)
            .unwrap_or(true)
        {
            return Ok(false);
        }
        let candidate = format!("decision-resume:{receipt_id}");
        let input_id = if crate::is_valid_input_id(&candidate) {
            candidate
        } else {
            let digest = crate::sha256_hex(candidate.as_bytes());
            format!("decision-resume:{}", &digest[..32])
        };
        let text = format!(
            "[Owner Decision Recorded]\nmatterId: {matter_id}\nrequestId: {request_id}\nownerDecision: {summary}\n\nThe owner has responded to the pending decision request. Inspect this Matter and resume or hand off execution cleanly."
        );
        let req = SubmitInputRequest {
            workspace_id,
            input_id: &input_id,
            surface: "decision_gate",
            text: &text,
            anchor_refs: Vec::new(),
            quote_refs: Vec::new(),
            task_refs: Vec::new(),
            attachment_refs: Vec::new(),
            attachments: Vec::new(),
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        };
        let _ = self.submit_matter_input(&req, matter_id)?;
        Ok(true)
    }

    /// Startup-only once-per-gate self-heal for stranded answered gates.
    /// Called strictly inside `recover_workspace_barrier`, never on idle ticks.
    pub fn heal_stranded_answered_gates(&self, workspace_id: &str) -> Result<usize, ProjectError> {
        let Some(profile) = self
            .profiles()
            .read(workspace_id)
            .filter(|p| p.is_active() && p.workspace_id == workspace_id)
        else {
            return Ok(0);
        };
        let Some(bot_id) = profile.registration_id.as_deref() else {
            return Ok(0);
        };
        let Ok(mut k) = db::MatterKernelV10::open_live(self.data_home()) else {
            return Ok(0);
        };
        let Ok(Some(logical)) = k.logical_for_bot(workspace_id, bot_id) else {
            return Ok(0);
        };
        let main = Main {
            workspace: workspace_id,
            bot: bot_id,
            logical: &logical,
        };
        let Ok(fence) = acquire_fence(self, &mut k, main, None) else {
            return Ok(0);
        };
        let Ok(report) = k.heal_stranded_answered_gates(fence) else {
            return Ok(0);
        };
        let mut healed = report.worker_gates.len();
        drop(k);
        for target in &report.main_bot_gates {
            if self
                .wake_main_bot_for_gate(workspace_id, target, true)
                .unwrap_or(false)
            {
                healed += 1;
            }
        }
        Ok(healed)
    }
}

pub fn gate_resume_input_id(gate_id: &str, gate_version: i64) -> String {
    let candidate = format!("gate-resume:{gate_id}:v{gate_version}");
    if crate::is_valid_input_id(&candidate) {
        candidate
    } else {
        let digest = crate::sha256_hex(candidate.as_bytes());
        format!("gate-resume:{}:v{gate_version}", &digest[..32])
    }
}

pub fn autonomous_wake_input_id(result_id: &str) -> String {
    let candidate = format!("auto-wake:{result_id}");
    if crate::is_valid_input_id(&candidate) {
        candidate
    } else {
        let digest = crate::sha256_hex(candidate.as_bytes());
        format!("auto-wake:{}", &digest[..32])
    }
}

fn summarize_gate_answer(questions_json: &str, answers_json: &str) -> String {
    let questions = serde_json::from_str::<serde_json::Value>(questions_json).ok();
    let answers = serde_json::from_str::<serde_json::Value>(answers_json).ok();
    let mut parts = Vec::new();
    if let Some(items) = answers.as_ref().and_then(|v| v.as_array()) {
        let q_list = questions.as_ref().and_then(|v| v.as_array());
        for a in items {
            if let Some(text) = a["text"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                parts.push(text.to_owned());
            } else if let Some(opt_id) = a["optionId"].as_str() {
                let label = q_list
                    .and_then(|qs| qs.iter().find(|q| q["questionId"] == a["questionId"]))
                    .and_then(|q| q["options"].as_array())
                    .and_then(|opts| opts.iter().find(|o| o["id"] == opt_id))
                    .and_then(|o| o["label"].as_str())
                    .unwrap_or(opt_id);
                parts.push(label.to_owned());
            } else if let Some(s) = a.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                parts.push(s.to_owned());
            } else if !a.is_null() {
                parts.push(a.to_string());
            }
        }
    }
    if parts.is_empty() {
        answers_json.trim().to_owned()
    } else {
        parts.join("; ")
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
        input_principal(self.data_home(), w, bot).map_err(|e| match e {
            PrincipalRead::Rejected(code) => code,
            PrincipalRead::Busy => CauseCode::AdmissionDenied,
        })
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
    pub fn freeze_input_for_autonomous_wake(
        &self,
        k: &db::MatterKernelV10,
        workspace: &str,
        bot: &str,
        logical: &str,
    ) -> Result<db::InputAdmission, CauseCode> {
        self.freeze_input(
            k,
            Main {
                workspace,
                bot,
                logical,
            },
        )
    }

    pub fn allows_autonomous_wake(&self, workspace: &str) -> bool {
        let Ok(access) = peer_runtime::conversation_host::ConversationAccess::for_bot(
            self.data_home(),
            workspace,
        ) else {
            return false;
        };
        access
            .snapshot()
            .is_ok_and(|(level, _)| level != peer_protocol::LocalAccessLevel::RestrictedLocal)
    }

    /// Never use the currently selected runtime to repair a failed historical input.
    pub fn revalidate_input(&self, w: &str, a: &db::InputAdmission) -> Result<(), CauseCode> {
        self.validate_attempt_account(w, a, "", None).map(|_| ())
    }

    /// Recompute both sides with the same role and binding. The persisted
    /// admission is immutable. Only this live attempt may use the new digest.
    pub fn validate_attempt_account(
        &self,
        w: &str,
        a: &db::InputAdmission,
        attempt: &str,
        renewal: Option<&peer_runtime::model::AccountRenewal>,
    ) -> Result<String, CauseCode> {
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
        if let Some(proof) = renewal {
            let (before, after) = proof
                .sources(self.data_home(), attempt)
                .ok_or(CauseCode::ModelMismatch)?;
            let role = catalog_role(self.data_home(), &profile, &a.binding)?;
            if a.binding.kind != RuntimeKind::Peer
                || catalog_digest(&a.binding, &role, before) != a.provider_digest
                || proof.sources(self.data_home(), attempt).is_none()
            {
                return Err(CauseCode::ModelMismatch);
            }
            return Ok(catalog_digest(&a.binding, &role, after));
        }
        if !identity_matches(self.data_home(), &profile, &a.binding, &a.provider_digest)? {
            return Err(CauseCode::ModelMismatch);
        }
        Ok(a.provider_digest.clone())
    }
}

// At initial admission any unavailable principal is a refusal. A running turn
// can hold its current operation while the *same* principal is re-read.
#[derive(Debug)]
pub(crate) enum PrincipalRead {
    Rejected(CauseCode),
    Busy,
}
impl From<CauseCode> for PrincipalRead {
    fn from(code: CauseCode) -> Self {
        Self::Rejected(code)
    }
}

fn input_principal(
    home: &std::path::Path,
    w: &str,
    bot: &str,
) -> Result<(BotProfile, u64), PrincipalRead> {
    let profile = crate::BotProfileStore::new(home)
        .read_strict(w)
        .map_err(|_| CauseCode::ProfileMissing)?
        .filter(|p| p.is_active() && p.registration_id.as_deref() == Some(bot))
        .ok_or(CauseCode::AdmissionDenied)?;
    let policy = PolicyStore::new(home)
        .read_existing(w)
        .map_err(|e| match e {
            peer_store::StoreError::LockBusy | peer_store::StoreError::VersionChanged => {
                PrincipalRead::Busy
            }
            _ => PrincipalRead::Rejected(CauseCode::AdmissionDenied),
        })?;
    if profile.agent_conversation_id.as_ref() != Some(&policy.conversation_id)
        || policy.workspace_id != w
    {
        return Err(CauseCode::AdmissionDenied.into());
    }
    Ok((profile, policy.revision))
}
fn provider_identity(
    home: &std::path::Path,
    p: &BotProfile,
    binding: &RuntimeBinding,
) -> Result<String, CauseCode> {
    if binding.kind != RuntimeKind::Peer {
        // for_locked separately validates the manifest, instance/account generation
        // and workspace. External providers never consume the Peer catalog/vault.
        return Ok(format!(
            "external:v2:{}",
            crate::sha256_json(&serde_json::json!(binding))
        ));
    }
    catalog_identity(home, p, binding)
}

fn identity_matches(
    home: &std::path::Path,
    p: &BotProfile,
    binding: &RuntimeBinding,
    saved: &str,
) -> Result<bool, CauseCode> {
    // Never upgrade an unverified admission. Legacy external rows must still
    // match their entire original freeze, including the old file revisions.
    if saved.len() == 64 && saved.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(catalog_identity(home, p, binding)? == saved);
    }
    Ok(binding.kind != RuntimeKind::Peer
        && saved.starts_with("external:v2:")
        && provider_identity(home, p, binding)? == saved)
}

fn catalog_identity(
    home: &std::path::Path,
    p: &BotProfile,
    binding: &RuntimeBinding,
) -> Result<String, CauseCode> {
    let role = catalog_role(home, p, binding)?;
    let accounts = peer_store::usage_accounts::UsageAccounts::source_revision(home)
        .map_err(|_| CauseCode::BindingInvalid)?;
    Ok(catalog_digest(binding, &role, &accounts))
}

fn catalog_digest(
    binding: &RuntimeBinding,
    role: &Option<serde_json::Value>,
    source: &str,
) -> String {
    crate::sha256_json(&serde_json::json!([binding, role, source]))
}

fn catalog_role(
    home: &std::path::Path,
    p: &BotProfile,
    binding: &RuntimeBinding,
) -> Result<Option<serde_json::Value>, CauseCode> {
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
    Ok(role)
}

pub(crate) fn check_task_account(
    home: &std::path::Path,
    w: &str,
    bot: &str,
    revision: u64,
    digest: &str,
    binding: &RuntimeBinding,
) -> Result<(), PrincipalRead> {
    let (profile, policy) = input_principal(home, w, bot)?;
    if policy != revision || !identity_matches(home, &profile, binding, digest)? {
        return Err(CauseCode::AdmissionDenied.into());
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
        Ok(Err(TaskFailure::Failed)) => Err(None),
        _ => {
            local.cancel();
            Err(None)
        }
    }
}
