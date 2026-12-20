use super::*;
use peer_protocol::{
    MAX_CHECK_CHARS, MAX_INVARIANT_CHARS, MAX_NOTE_CHARS, MAX_SUMMARY_CHARS, MAX_TITLE_CHARS,
    MAX_WORKING_PLAN_INVARIANTS, MAX_WORKING_PLAN_STEPS, WORKING_PLAN_CAPABILITY,
    WORKING_PLAN_TOOL_NAME, WorkingPlanInput, WorkingPlanMeasure, WorkingPlanViolation,
    validate_and_normalize_working_plan,
};
use peer_store::WorkingPlanStore;

pub(crate) struct PlanProvider {
    epoch: u64,
}

impl PlanProvider {
    pub(crate) fn new(epoch: u64) -> Self {
        Self { epoch }
    }
}

impl CapabilityProvider for PlanProvider {
    fn manifests(&self) -> Vec<(String, Value)> {
        vec![(
            WORKING_PLAN_TOOL_NAME.into(),
            json!({
                "capabilityId": WORKING_PLAN_CAPABILITY,
                "displayName": "Update working plan",
                "riskLevel": "L0_inert",
                "modeScopes": ["chat", "goal"],
                "description": "Record or replace the current session's lightweight working plan (ordered steps, optional per-step verification check, and invariants to preserve). Use for multi-step or cross-file tasks before editing and update as steps progress; unnecessary for trivial 1-3 turn lookups. At most one step may be in_progress. Does not replace real tool execution or verification evidence.",
                "inputSchema": {
                    "type": "object",
                    "required": ["steps"],
                    "additionalProperties": false,
                    "properties": {
                        "summary": {"type": "string", "maxLength": MAX_SUMMARY_CHARS},
                        "invariants": {
                            "type": "array",
                            "maxItems": MAX_WORKING_PLAN_INVARIANTS,
                            "items": {"type": "string", "maxLength": MAX_INVARIANT_CHARS},
                        },
                        "steps": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": MAX_WORKING_PLAN_STEPS,
                            "items": {
                                "type": "object",
                                "required": ["title", "status"],
                                "additionalProperties": false,
                                "properties": {
                                    "title": {"type": "string", "maxLength": MAX_TITLE_CHARS},
                                    "status": {"type": "string", "enum": ["pending", "in_progress", "completed", "blocked"]},
                                    "check": {"type": "string", "maxLength": MAX_CHECK_CHARS},
                                    "note": {"type": "string", "maxLength": MAX_NOTE_CHARS},
                                },
                            },
                        },
                    },
                },
            }),
        )]
    }

    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        self.prepare_with_diagnostic(capability, args, workspace, home)
            .map_err(|error| error.error)
    }

    fn prepare_with_diagnostic(
        &mut self,
        capability: &str,
        args: Value,
        _: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, PrepareError> {
        if capability != WORKING_PLAN_CAPABILITY {
            return Err(HostError("tool_not_projected").into());
        }
        let parsed = serde_json::from_value(args.clone())
            .map_err(|_| HostError("tool_arguments_invalid"))?;
        let input = validate_and_normalize_working_plan(parsed).map_err(recoverable)?;
        Ok(Box::new(UpdatePlanEffect {
            args,
            input,
            epoch: self.epoch,
            home: home.into(),
            admission: None,
        }))
    }
}

fn recoverable(violation: WorkingPlanViolation) -> PrepareError {
    let (reason, advice) = match (violation.code, violation.unit, violation.observed) {
        ("working_plan_field_limit", _, _) => (
            "field_too_long",
            "Shorten this field to the limit and call update_plan again.",
        ),
        ("working_plan_steps_invalid", WorkingPlanMeasure::Characters, _) => (
            "step_title_empty",
            "Supply a non-empty title within the character limit and call update_plan again.",
        ),
        ("working_plan_steps_invalid", _, 0) => (
            "steps_count_invalid",
            "Send from 1 to 12 steps and call update_plan again.",
        ),
        ("working_plan_steps_invalid", _, _) => (
            "steps_count_invalid",
            "Send at most 12 steps and call update_plan again.",
        ),
        ("working_plan_invariants_invalid", WorkingPlanMeasure::Characters, _) => (
            "invariant_empty",
            "Supply a non-empty invariant within the character limit, or remove it, then call update_plan again.",
        ),
        ("working_plan_invariants_invalid", _, _) => (
            "invariants_count_invalid",
            "Send at most 6 invariants and call update_plan again.",
        ),
        ("working_plan_multiple_in_progress", _, _) => (
            "multiple_in_progress",
            "Mark at most one step as in_progress and call update_plan again.",
        ),
        _ => (
            "working_plan_invalid",
            "Correct the working plan and call update_plan again.",
        ),
    };
    let diagnostic =
        InputDiagnostic::new(violation.code, reason, "plan", advice).with_field(violation.field);
    match violation.unit {
        WorkingPlanMeasure::Characters => {
            diagnostic.with_chars(violation.observed, violation.limit)
        }
        WorkingPlanMeasure::Items => diagnostic.with_items(violation.observed, violation.limit),
    }
    .into()
}

struct UpdatePlanEffect {
    args: Value,
    input: WorkingPlanInput,
    epoch: u64,
    home: PathBuf,
    admission: Option<EffectAdmission>,
}

impl PreparedEffect for UpdatePlanEffect {
    fn admission(&mut self, port: EffectAdmission) {
        self.admission = Some(port);
    }

    fn args(&self) -> &Value {
        &self.args
    }

    fn permission(&self) -> ProviderPermission {
        ProviderPermission::WorkingPlan
    }

    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, HostError> {
        Ok(vec![])
    }

    fn start(
        mut self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, HostError> {
        let port = self
            .admission
            .take()
            .ok_or(HostError("execution_admission_closed"))?;
        Ok(Box::pin(async move {
            if let Err(error) = port.check().await {
                return EffectOutcome::not_dispatched(error.0);
            }
            if cancel.is_cancelled() {
                return EffectOutcome::not_dispatched("CANCELLED");
            }
            let saved = tokio::task::spawn_blocking(move || {
                if cancel.is_cancelled() {
                    return Err(HostError("CANCELLED"));
                }
                WorkingPlanStore::new(&self.home)
                    .upsert(
                        call.conversation_id(),
                        self.epoch,
                        self.input,
                        call.started_at(),
                    )
                    .map_err(HostError::from)
            })
            .await;
            match saved {
                Ok(Ok(snapshot)) => {
                    let (completed, total, blocked) = snapshot.counts();
                    EffectOutcome {
                        status: "success",
                        output: json!({
                            "ok": true,
                            "epoch": snapshot.epoch,
                            "revision": snapshot.revision,
                            "completed": completed,
                            "total": total,
                            "blocked": blocked,
                            "inProgress": snapshot.in_progress_step().map(|step| step.title.as_str()),
                        }),
                        error: None,
                        artifacts: vec![],
                        ended: true,
                        materialization: None,
                        input_diagnostic: None,
                        not_dispatched: false,
                    }
                }
                Ok(Err(error)) => EffectOutcome::not_dispatched(error.0),
                Err(_) => EffectOutcome::failed("working_plan_write_failed"),
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diagnostic(args: Value) -> Value {
        PlanProvider::new(0)
            .prepare_with_diagnostic(
                WORKING_PLAN_CAPABILITY,
                args,
                Path::new("."),
                Path::new("."),
            )
            .err()
            .expect("working plan validation is a recoverable input diagnostic")
            .input
            .expect("diagnostic")
            .tool_error()
    }

    fn step(title: &str, status: &str) -> Value {
        json!({"title": title, "status": status})
    }

    #[test]
    fn working_plan_argument_errors_name_the_field_and_limits() {
        let summary = "诊".repeat(MAX_SUMMARY_CHARS + 1);
        assert_eq!(summary.len(), (MAX_SUMMARY_CHARS + 1) * "诊".len());
        let note = "诊".repeat(MAX_NOTE_CHARS + 1);
        let check = "验".repeat(MAX_CHECK_CHARS + 1);
        let title = "查".repeat(MAX_TITLE_CHARS + 1);
        let invariant = "界".repeat(MAX_INVARIANT_CHARS + 1);
        let cases = [
            (
                json!({"summary": summary, "steps": [step("查", "pending")]}),
                "working_plan_field_limit",
                "field_too_long",
                "summary",
                "characters",
                MAX_SUMMARY_CHARS + 1,
                MAX_SUMMARY_CHARS,
            ),
            (
                json!({"steps": [{"title": "查", "status": "pending", "note": note}]}),
                "working_plan_field_limit",
                "field_too_long",
                "steps[0].note",
                "characters",
                MAX_NOTE_CHARS + 1,
                MAX_NOTE_CHARS,
            ),
            (
                json!({"steps": [{"title": "查", "status": "pending", "check": check}]}),
                "working_plan_field_limit",
                "field_too_long",
                "steps[0].check",
                "characters",
                MAX_CHECK_CHARS + 1,
                MAX_CHECK_CHARS,
            ),
            (
                json!({"steps": [step(&title, "pending")]}),
                "working_plan_field_limit",
                "field_too_long",
                "steps[0].title",
                "characters",
                MAX_TITLE_CHARS + 1,
                MAX_TITLE_CHARS,
            ),
            (
                json!({"invariants": [invariant], "steps": [step("查", "pending")]}),
                "working_plan_field_limit",
                "field_too_long",
                "invariants[0]",
                "characters",
                MAX_INVARIANT_CHARS + 1,
                MAX_INVARIANT_CHARS,
            ),
            (
                json!({"steps": []}),
                "working_plan_steps_invalid",
                "steps_count_invalid",
                "steps",
                "count",
                0,
                MAX_WORKING_PLAN_STEPS,
            ),
            (
                json!({"steps": vec![step("查", "pending"); 13]}),
                "working_plan_steps_invalid",
                "steps_count_invalid",
                "steps",
                "count",
                13,
                MAX_WORKING_PLAN_STEPS,
            ),
            (
                json!({"steps": [step(" ", "pending")]}),
                "working_plan_steps_invalid",
                "step_title_empty",
                "steps[0].title",
                "characters",
                0,
                MAX_TITLE_CHARS,
            ),
            (
                json!({"invariants": vec!["界"; 7], "steps": [step("查", "pending")]}),
                "working_plan_invariants_invalid",
                "invariants_count_invalid",
                "invariants",
                "count",
                7,
                MAX_WORKING_PLAN_INVARIANTS,
            ),
            (
                json!({"invariants": [" "], "steps": [step("查", "pending")]}),
                "working_plan_invariants_invalid",
                "invariant_empty",
                "invariants[0]",
                "characters",
                0,
                MAX_INVARIANT_CHARS,
            ),
            (
                json!({"steps": [step("查", "in_progress"), step("改", "in_progress")]}),
                "working_plan_multiple_in_progress",
                "multiple_in_progress",
                "steps",
                "count",
                2,
                1,
            ),
        ];
        for (args, code, reason, field, unit, observed, limit) in cases {
            let error = diagnostic(args);
            assert_eq!(error["code"], code, "{field}");
            assert_eq!(error["reasonCode"], reason, "{field}");
            assert_eq!(error["field"], field);
            assert_eq!(error["recoverable"], true, "{field}");
            let message = error["message"].as_str().unwrap();
            assert!(message.contains(field), "{message}");
            assert!(message.contains(&observed.to_string()), "{message}");
            assert!(message.contains(&limit.to_string()), "{message}");
            assert!(message.contains("update_plan"), "{message}");
            assert!(message.len() < 400, "{message}");
            assert!(
                !message.contains('诊') && !message.contains('查'),
                "{message}"
            );
            match unit {
                "characters" => {
                    assert_eq!(error["observedChars"], observed, "{field}");
                    assert_eq!(error["limitChars"], limit, "{field}");
                    assert_eq!(error["unit"], "characters", "{field}");
                    assert!(error.get("observedBytes").is_none(), "{field}");
                }
                "count" => {
                    assert_eq!(error["observedCount"], observed, "{field}");
                    assert_eq!(error["limitCount"], limit, "{field}");
                    assert_eq!(error["unit"], "count", "{field}");
                }
                _ => unreachable!("unit"),
            }
        }
    }

    #[test]
    fn unknown_working_plan_field_stays_a_recoverable_shape_error() {
        let error = PlanProvider::new(0)
            .prepare_with_diagnostic(
                WORKING_PLAN_CAPABILITY,
                json!({"steps": [{"title": "查", "status": "pending", "diagnostic": "块"}]}),
                Path::new("."),
                Path::new("."),
            )
            .err()
            .expect("unknown field is a recoverable shape error");
        assert_eq!(error.error.0, "tool_arguments_invalid");
        let body = error.input.unwrap().tool_error();
        assert_eq!(body["recoverable"], true);
        assert!(!body["message"].as_str().unwrap().contains('块'));
    }
}
