//! Present only immutable correlation facts from the live worker. This read
//! never advances a checkpoint or creates a head for an empty queue.
use super::*;
use peer_protocol::delivery_receipt::{
    FollowupPlan, FollowupSubject, FollowupTarget, FollowupVersion,
};

impl MatterQuery<FollowupPlan> {
    pub fn running_matter_followup(
        subject: FollowupSubject,
        conversation: String,
        admission: Value,
    ) -> Self {
        Self::new(move |r| {
            let FollowupTarget::MatterRun { matter_id, run_id } = &subject.target else {
                return Err(E::Invalid);
            };
            if !subject.valid() || subject.workspace_id != r.scope {
                return Err(E::SessionOwned);
            }
            let original = r.worker_followup(
                matter_id,
                &subject.session_id,
                0,
                Some((&conversation, &admission)),
            )?;
            let p = &original.plan;
            let field = |key: &str| p[key].as_str().ok_or(E::Invalid);
            r.active_opening(&original)?;
            if p["run"] != *run_id
                || p["bot"] != subject.registration_id
                || p["logical"] != subject.logical_conversation_id
            {
                return Err(E::SessionOwned);
            }
            let plan = FollowupPlan {
                subject,
                plan_id: field("plan")?.into(),
                attempt_id: field("initial")?.into(),
                execution_generation: field("execution")?.into(),
                conversation_id: conversation,
                version: FollowupVersion::MatterRun {
                    matter_revision: p["revision"].to_string(),
                    brief_revision: p["brief"].to_string(),
                    checkpoint_version: p["version"].to_string(),
                },
            };
            if !plan.matches(&plan.subject) {
                return Err(E::Invalid);
            }
            Ok(plan)
        })
    }
}
