//! A desktop submission refers to the original plan but never supplies a writer.
//! The opening, immutable command and live member must agree again at commit.
use super::*;
use peer_protocol::delivery_receipt::{
    FollowupPlan, FollowupSubject, FollowupTarget, FollowupVersion, StandaloneFollowup,
    StandaloneKey, StandaloneReceipt, followup_digest,
};

pub(super) fn origin(source: &Value) -> Stored<Option<StandaloneOrigin>> {
    source
        .get("desktop")
        .map(|v| serde_json::from_value(v.clone()).map_err(Into::into))
        .transpose()
}

impl StandaloneQuestion {
    pub(super) fn check_origin(&self, original: &StandaloneOrigin) -> Stored<()> {
        let subject = &original.plan.subject;
        if !original.valid()
            || self.workspace != subject.workspace_id
            || self.session != subject.session_id
            || self.operation != original.operation_id
            || self.input != original.input_instance
            || self.draft_revision.to_string() != original.draft_revision
            || !matches!(&original.plan.version, FollowupVersion::StandaloneWorker{plan_sha256} if *plan_sha256==self.plan_digest)
            || original.content_sha256 != followup_digest(&self.text, &self.attachments)
        {
            return Err(E::OperationConflict);
        }
        Ok(())
    }
}

impl MatterQuery<Option<StandaloneReceipt>> {
    pub fn desktop_standalone_answer(key: StandaloneKey) -> Self {
        Self::new(move |r| {
            if !key.valid() || key.subject.workspace_id != r.scope {
                return Err(E::Invalid);
            }
            let Some((decision, origin)) =
                r.question_record(&key.subject.session_id, &key.operation_id, None)?
            else {
                return Ok(None);
            };
            let answer = StandaloneReceipt {
                origin: origin.ok_or(E::OperationConflict)?,
                decision,
            };
            if !answer.matches(&key) {
                return Err(E::OperationConflict);
            }
            Ok(Some(answer))
        })
    }
}

/// Discard the plan body before dispatching the read. The server never sends
/// a launch reference, native command, lease, or original prompt to the editor.
fn observation(subject: FollowupSubject, plan: &Value) -> Stored<(FollowupPlan, Value)> {
    let m = member(plan)?;
    let o = &plan["delegationOrigin"];
    if !subject.valid()
        || subject.target != FollowupTarget::StandaloneWorker
        || subject.workspace_id != m["scope"]
        || subject.session_id != m["session"]
        || subject.registration_id != m["bot"]
        || subject.logical_conversation_id != m["logical"]
        || o["phase"] != "running"
        || o["continueWorkerConversation"] == true
    {
        return Err(E::SessionOwned);
    }
    let observed = FollowupPlan {
        subject,
        plan_id: string(&m, "plan")?.into(),
        attempt_id: string(&m, "attempt")?.into(),
        execution_generation: string(&m, "execution")?.into(),
        conversation_id: string(o, "workerConversationId")?.into(),
        version: FollowupVersion::StandaloneWorker {
            plan_sha256: hash(plan.to_string().as_bytes()),
        },
    };
    if !observed.matches(&observed.subject) {
        return Err(E::Invalid);
    }
    Ok((observed, m))
}

impl MatterQuery<FollowupPlan> {
    pub fn running_standalone_followup(subject: FollowupSubject, plan: &Value) -> Stored<Self> {
        let (observed, m) = observation(subject, plan)?;
        Ok(Self::new(move |r| {
            let issued = r.first_command(&observed.subject.session_id)?;
            let claim = &issued.command["source"];
            if !same_member(claim, &m)
                || issued.command["until"]
                    .as_i64()
                    .is_none_or(|t| t <= chrono::Utc::now().timestamp_millis())
            {
                return Err(E::SessionOwned);
            }
            r.standalone_started(claim)?;
            Ok(observed)
        }))
    }
}

impl MatterStore {
    pub fn admit_desktop_standalone<G>(
        &self,
        req: &StandaloneFollowup,
        plan: &Value,
        endpoint: &PeerEndpoint,
        decode: impl Fn(&FollowupImage) -> Stored<Vec<u8>>,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<StandaloneReceipt> {
        let original = &req.origin;
        let subject = &original.plan.subject;
        let (observed, m) = observation(subject.clone(), plan)?;
        if observed != original.plan || !original.valid() {
            return Err(E::SessionOwned);
        }
        let FollowupVersion::StandaloneWorker { plan_sha256 } = observed.version else {
            return Err(E::Invalid);
        };
        let session = subject.session_id.clone();
        let writer = self.require(
            &subject.workspace_id,
            MatterQuery::new(move |r| {
                let first = r.first_command(&session)?;
                let claim = &first.command["source"];
                if !same_member(claim, &m) {
                    return Err(E::SessionOwned);
                }
                Ok(string(claim, "writer")?.to_owned())
            }),
        )?;
        let q = StandaloneQuestion {
            workspace: subject.workspace_id.clone(),
            session: subject.session_id.clone(),
            operation: original.operation_id.clone(),
            input: original.input_instance.clone(),
            draft_revision: original.draft_revision.parse().map_err(|_| E::Invalid)?,
            text: req.text.clone(),
            attachments: req.attachments.clone(),
            writer,
            plan_digest: plan_sha256,
        };
        let decision = self.commit_question(&q, Some(original), plan, endpoint, decode, pin)?;
        Ok(StandaloneReceipt {
            origin: original.clone(),
            decision,
        })
    }
}
