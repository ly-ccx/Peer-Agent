//! Compatibility exports and local diagnostic identity allocation.
pub use peer_contract::projection::*;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailureFacts {
    pub provider_digest: Option<[u8; 16]>,
    pub stage: FailureStage,
    pub cause: CauseCode,
    pub source: HelperLookupSource,
    pub exists: Option<bool>,
    pub exit: Option<HelperExitKind>,
    pub duration_ms: u64,
}
impl FailureFacts {
    pub fn default_retryable(&self) -> bool {
        !matches!(
            self.cause,
            CauseCode::AdmissionDenied | CauseCode::BindingInvalid | CauseCode::ProfileMissing
        )
    }

    pub fn new(stage: FailureStage, cause: CauseCode) -> Self {
        Self {
            stage,
            cause,
            provider_digest: None,
            source: HelperLookupSource::None,
            exists: None,
            exit: None,
            duration_ms: 0,
        }
    }
    pub fn bind(
        self,
        subject: FailureSubjectV1,
        provider: Option<&str>,
        retryable: bool,
        zh: bool,
    ) -> Result<FailureV1, &'static str> {
        if !is_opaque_reference(match &subject {
            FailureSubjectV1::Attempt { attempt_id } => attempt_id,
            FailureSubjectV1::ResultMail { result_id, .. } => result_id,
        }) {
            return Err("invalid subject");
        }
        FailureV1::try_from(FailureFields {
            subject,
            failure_stage: self.stage,
            cause_code: self.cause,
            provider_ref: provider.map(String::from).or_else(|| {
                self.provider_digest
                    .map(|d| format!("provider-{:032x}", u128::from_be_bytes(d)))
            }),
            helper_lookup_source: self.source,
            helper_exists: self.exists,
            helper_exit_kind: self.exit,
            last_observation_age_ms: None,
            stop_confirmed: None,
            duration_ms: (self.duration_ms > 0).then_some(self.duration_ms),
            retryable,
            diagnostic_id: ulid::Ulid::new().to_string(),
            user_safe_message: user_safe_message(self.stage, self.cause, zh).into(),
        })
    }
}
