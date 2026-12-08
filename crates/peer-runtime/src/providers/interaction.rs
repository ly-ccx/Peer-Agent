//! The Host exposes the canonical question tool (`request_user_input`).
//! Interactive UI Hosts self-grant and surface the question+options before stopping the turn;
//! headless Hosts settle a local denial and end the turn.
use super::*;

const ALIAS: &str = "request_user_input";
const CAPABILITY: &str = "local.interaction.request_user_input";
pub(crate) const UNAVAILABLE: &str = "request_user_input_unavailable";
pub(crate) const SELF_GRANT_REASON: &str = "interaction_self_grant";

pub(super) struct InteractionProvider {
    interactive: bool,
}

impl InteractionProvider {
    pub(super) fn new(interactive: bool) -> Self {
        Self { interactive }
    }
}

impl CapabilityProvider for InteractionProvider {
    fn manifests(&self) -> Vec<(String, Value)> {
        let description = if self.interactive {
            "Ask the user a question and stop the current turn to wait for their reply. Call this whenever you need a decision, clarification, approval, or a choice from the user (for example: \"commit as 1, 2, or 3?\"). Do NOT keep running other tools or make the choice on the user's behalf in the same turn — calling this tool ends your turn and returns control to the user. Put the actual question (and any options) in the arguments so the user sees it."
        } else {
            "Ask the user a question and end the current turn. This host cannot wait for an answer. Put the question and optional choices in the arguments."
        };
        let manifest = json!({
            "capabilityId": CAPABILITY,
            "displayName": "Request user input",
            "description": description,
            "riskLevel": "L0_inert",
            "modeScopes": ["chat", "plan", "goal"],
            "inputSchema": {
                "type": "object",
                "properties": {
                    "question": {
                        "type": "string",
                        "description": "The question to ask the user. Required and must be non-empty."
                    },
                    "options": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Optional list of discrete choices the user can pick from (e.g. [\"1\", \"2\", \"3\"])."
                    }
                },
                "required": ["question"],
                "additionalProperties": false
            }
        });
        vec![(ALIAS.into(), manifest)]
    }

    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        _: &Path,
        _: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        if capability != CAPABILITY {
            return Err(HostError("tool_not_projected"));
        }
        validate_shape(&args, &["question", "options"])?;
        if !args["question"]
            .as_str()
            .is_some_and(|question| !peer_protocol::javascript_trim(question).is_empty())
            || args.get("options").is_some_and(|options| {
                !options
                    .as_array()
                    .is_some_and(|choices| choices.iter().all(Value::is_string))
            })
        {
            return Err(HostError("tool_arguments_invalid"));
        }
        Ok(Box::new(UserInput {
            args,
            interactive: self.interactive,
        }))
    }
}

struct UserInput {
    args: Value,
    interactive: bool,
}

impl PreparedEffect for UserInput {
    fn args(&self) -> &Value {
        &self.args
    }

    fn permission(&self) -> ProviderPermission {
        ProviderPermission::UserInput
    }

    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, HostError> {
        Ok(vec![])
    }

    fn start(
        self: Box<Self>,
        _: ProviderCall,
        _: CancellationToken,
    ) -> Result<EffectFuture, HostError> {
        if !self.interactive {
            return Err(HostError(UNAVAILABLE));
        }
        let question = self.args["question"]
            .as_str()
            .map(peer_protocol::javascript_trim)
            .unwrap_or("")
            .to_owned();
        let options: Vec<String> = self.args["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
            .map(|s| peer_protocol::javascript_trim(s).to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        Ok(Box::pin(async move {
            EffectOutcome {
                status: "success",
                output: json!({
                    "ok": true,
                    "acknowledged": true,
                    "question": question,
                    "options": options,
                    "note": "Question surfaced to the user. The turn stops here and waits for the user to reply.",
                    "control": {
                        "terminal": true,
                        "reason": "request_user_input"
                    }
                }),
                error: None,
                artifacts: vec![],
                ended: true,
                materialization: None,
                input_diagnostic: None,
                not_dispatched: false,
            }
        }))
    }
}

pub(crate) const PARENT_QUESTION_CAPABILITY: &str = "local.interaction.request_parent_input";
pub(crate) const PARENT_NOTICE_CAPABILITY: &str = "local.interaction.notify_parent";

pub(crate) fn is_parent_coordination(capability: &str) -> bool {
    matches!(
        capability,
        PARENT_QUESTION_CAPABILITY | PARENT_NOTICE_CAPABILITY
    )
}

pub(crate) type ParentNoticeHandler = Arc<
    dyn Fn(
            &ProviderCall,
            peer_protocol::ParentNoticePayload,
        ) -> Result<peer_protocol::ParentNoticeReceipt, HostError>
        + Send
        + Sync,
>;

pub(crate) struct ParentInputProvider {
    pub notice: Option<ParentNoticeHandler>,
    pub worker_conversation: String,
    pub matter_id: Option<String>,
}

fn parent_manifest(notice: bool) -> (String, Value) {
    let mut properties = json!({
        "options": {"type":"array","maxItems":5,"items":{
            "type":"object","required":["id","label","summary"],"additionalProperties":false,
            "properties":{"id":{"type":"string","pattern":"^[A-Za-z0-9_-]{1,64}$"},
                "label":{"type":"string","minLength":1,"maxLength":80},
                "summary":{"type":"string","minLength":1,"maxLength":300},
                "recommended":{"type":"boolean"}}
        }},
        "artifactRefs":{"type":"array","maxItems":8,"items":{"oneOf":[
            {"type":"object","required":["kind","path"],"additionalProperties":false,
                "properties":{"kind":{"const":"workspace_path"},"path":{"type":"string","maxLength":1024}}},
            {"type":"object","required":["kind","ref"],"additionalProperties":false,
                "properties":{"kind":{"const":"evidence"},"ref":{"type":"string","maxLength":1024}}}
        ]}}
    });
    let (alias, capability, description, required, input) = if notice {
        (
            "notify_parent",
            PARENT_NOTICE_CAPABILITY,
            "Report progress or a blocker to the parent while continuing your episode. Use request_parent_input if you have to stop until the parent answers.",
            json!(["kind", "summary"]),
            json!({
                "kind":{"type":"string","enum":["progress","advisory_blocker","escalation_notice"]},
                "summary":{"type":"string","minLength":1,"maxLength":300},
                "detail":{"type":"string","maxLength":2000}, "needsParentAction":{"type":"boolean"}
            }),
        )
    } else {
        (
            "request_parent_input",
            PARENT_QUESTION_CAPABILITY,
            "Ask the parent project Agent an in-scope question. A successful request stops this episode until the parent answers.",
            json!(["question"]),
            json!({
                "question":{"type":"string","minLength":1,"maxLength":262144},
                "kind":{"type":"string","enum":["clarification","decision","blocker"]},
                "context":{"type":"string","maxLength":2000},
                "blockingImpact":{"type":"string","maxLength":300}
            }),
        )
    };
    properties
        .as_object_mut()
        .unwrap()
        .extend(input.as_object().unwrap().clone());
    (
        alias.into(),
        json!({
            "capabilityId": capability, "displayName": alias, "description": description,
            "riskLevel": "L0_inert", "modeScopes": ["chat"],
            "inputSchema": {"type":"object","properties":properties,"required":required,"additionalProperties":false}
        }),
    )
}

fn spill_parent_question(
    home: &std::path::Path,
    matter_id: &str,
    input: &mut peer_protocol::ParentQuestionPayload,
) -> Result<(), HostError> {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(input.question.as_bytes());
    let mut attachment_id = String::with_capacity(32);
    for byte in hasher.finalize().iter().take(16) {
        attachment_id.push_str(&format!("{byte:02x}"));
    }
    let written = peer_store::MatterFiles::new(home)
        .write_context_file(matter_id, &attachment_id, &input.question)
        .map_err(|error| match error {
            peer_store::MatterFileError::Secret(_) => {
                HostError(crate::parent_coordination::SENSITIVE)
            }
            peer_store::MatterFileError::TooLarge { .. } => HostError("matter_artifact_too_large"),
            _ => HostError("matter_artifact_rejected"),
        })?;
    let head: String = input.question.chars().take(500).collect();
    input.context_path = Some(written.relative_path.clone());
    input.question = format!("{head}\n\nFull question: {}", written.relative_path);
    Ok(())
}

impl CapabilityProvider for ParentInputProvider {
    fn manifests(&self) -> Vec<(String, Value)> {
        let mut manifests = vec![parent_manifest(false)];
        if self.notice.is_some() {
            manifests.push(parent_manifest(true));
        }
        manifests
    }

    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        use crate::parent_coordination::{
            validate_coordination_artifact, validate_parent_notice, validate_parent_question,
        };
        let (args, notice, refs) = match capability {
            PARENT_QUESTION_CAPABILITY => {
                let question_bytes = args["question"].as_str().map(str::len).unwrap_or(0);
                if question_bytes > peer_store::MAX_MATTER_ARTIFACT_BYTES as usize {
                    return Err(HostError("matter_artifact_too_large"));
                }
                let mut input = validate_parent_question(args).map_err(HostError)?;
                if let Some(matter_id) = self.matter_id.as_deref()
                    && input.question.chars().count() > 1_000
                {
                    spill_parent_question(home, matter_id, &mut input)?;
                }
                let args = json!(input);
                (args, None, input.artifact_refs)
            }
            PARENT_NOTICE_CAPABILITY if self.notice.is_some() => {
                let input = validate_parent_notice(args).map_err(HostError)?;
                let refs = input.artifact_refs.clone();
                (
                    json!({}),
                    self.notice.clone().map(|handler| (handler, input)),
                    refs,
                )
            }
            _ => return Err(HostError("tool_not_projected")),
        };
        for reference in refs {
            validate_coordination_artifact(
                &reference,
                workspace,
                home,
                &self.worker_conversation,
                capability,
            )?;
        }
        Ok(Box::new(ParentInput { args, notice }))
    }
}

struct ParentInput {
    args: Value,
    notice: Option<(ParentNoticeHandler, peer_protocol::ParentNoticePayload)>,
}

impl PreparedEffect for ParentInput {
    fn args(&self) -> &Value {
        &self.args
    }

    fn permission(&self) -> ProviderPermission {
        ProviderPermission::Read
    }

    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, HostError> {
        Ok(vec![])
    }

    fn start(
        self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, HostError> {
        Ok(Box::pin(async move {
            let output = if let Some((handler, input)) = self.notice {
                let result = tokio::task::spawn_blocking(move || {
                    if cancel.is_cancelled() {
                        return Err(HostError("CANCELLED"));
                    }
                    handler(&call, input)
                })
                .await
                .map_err(|_| HostError("coordination_commit_uncertain"))
                .and_then(|result| result);
                match result {
                    Ok(receipt) => {
                        let mut output = json!(receipt);
                        output["ok"] = json!(true);
                        output["ended"] = json!(false);
                        output
                    }
                    Err(error) => json!({"ok":false,"code":error.0,"ended":false}),
                }
            } else {
                json!({"ok":true,"question":self.args["question"],"payload":self.args,"ended":true})
            };
            EffectOutcome {
                status: if output["ok"] == true {
                    "success"
                } else {
                    "failed"
                },
                error: output["code"]
                    .as_str()
                    .map(|_| "coordination_notice_rejected"),
                output,
                artifacts: vec![],
                // The local effect has settled. Episode termination is independent.
                ended: true,
                materialization: None,
                input_diagnostic: None,
                not_dispatched: false,
            }
        }))
    }
}
