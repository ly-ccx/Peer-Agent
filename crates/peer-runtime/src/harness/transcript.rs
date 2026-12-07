//! A dispatch receipt is committed in the owning conversation before sending
//! the first byte. Completion requires an upstream terminal event.
use peer_protocol::runtime_harness::RuntimeFrozenIdentity;
use peer_store::ConversationStore;
use serde_json::{Value, json};
use std::path::Path;

pub struct HarnessTranscript {
    store: ConversationStore,
    conversation: String,
    bot: String,
    matter: Option<String>,
    role: super::HarnessRole,
}
impl HarnessTranscript {
    pub fn new(
        home: &Path,
        conversation: &str,
        bot: &str,
        matter: Option<&str>,
        role: super::HarnessRole,
    ) -> Self {
        Self {
            store: ConversationStore::new(home),
            conversation: conversation.into(),
            bot: bot.into(),
            matter: matter.map(str::to_owned),
            role,
        }
    }
    fn id(f: &RuntimeFrozenIdentity, phase: &str) -> Result<String, &'static str> {
        let key = peer_protocol::javascript_json_digest(&json!([
            f.runtime_instance_id,
            f.run_id,
            f.attempt_id
        ]))
        .map_err(|_| "runtime_invalid_identity")?;
        Ok(format!("harness-{phase}-{key}"))
    }
    fn write(
        &self,
        f: &RuntimeFrozenIdentity,
        phase: &str,
        state: &str,
        session: &str,
    ) -> Result<bool, &'static str> {
        let at = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(|_| "runtime_clock_unavailable")?;
        let message = json!({"id":Self::id(f,phase)?,"kind":"direct_tool_step","role":"assistant","content":"",
            "turnId":f.turn_id,"runtimeIdentity":f,"runtimeProtocol":{"phase":phase,"status":state,"sessionId":session}});
        self.store
            .append_message_idempotent(&self.conversation, &message, &at, None)
            .map(|commit| !commit.already_committed)
            .map_err(|_| "runtime_receipt_unconfirmed")
    }
    pub(super) fn begin(
        &self,
        f: &RuntimeFrozenIdentity,
        session: &str,
    ) -> Result<(), &'static str> {
        if self.write(f, "dispatch", "dispatched", session)? {
            Ok(())
        } else {
            Err("runtime_attempt_previously_dispatched")
        }
    }
    pub(super) fn finish(
        &self,
        f: &RuntimeFrozenIdentity,
        state: &str,
        session: &str,
    ) -> Result<(), &'static str> {
        self.write(f, "terminal", state, session).map(|_| ())
    }
    pub fn receipt(&self, f: &RuntimeFrozenIdentity) -> Result<Option<Value>, &'static str> {
        for phase in ["terminal", "dispatch"] {
            let name = Self::id(f, phase)?;
            let entries = self
                .store
                .read_committed_message(&self.conversation, &name)
                .map_err(|_| "runtime_receipt_unavailable")?;
            if let Some(row) = entries
                .history
                .messages
                .into_iter()
                .find(|v| v["id"] == name)
            {
                if row["runtimeIdentity"] != json!(f) {
                    return Err("runtime_receipt_identity_conflict");
                }
                return Ok(Some(row["runtimeProtocol"].clone()));
            }
        }
        Ok(None)
    }
    pub(super) fn progress(
        &self,
        f: &RuntimeFrozenIdentity,
    ) -> Result<crate::progress::StallDetector, &'static str> {
        self.store
            .fold_committed(
                &self.conversation,
                crate::progress::StallDetector::default,
                |state, row, _| {
                    if row["kind"] == "execution_progress"
                        && row["runtimeIdentity"]["runId"] == f.run_id
                        && row["workspaceId"] == self.bot
                        && let Ok(saved) = serde_json::from_value(row["hostProgress"].clone())
                    {
                        *state = saved;
                    }
                    Ok(())
                },
            )
            .map(|(state, _)| state)
            .map_err(|_| "runtime_receipt_unavailable")
    }

    pub(super) fn record_progress(
        &self,
        f: &RuntimeFrozenIdentity,
        state: &crate::progress::StallDetector,
        decision: crate::progress::ProgressDecision,
    ) -> Result<(), &'static str> {
        let at = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(|_| "runtime_clock_unavailable")?;
        let mut row = json!({"id":format!("harness-progress-{}",uuid::Uuid::new_v4()),
            "role":"assistant","kind":"execution_progress","content":"","createdAt":at,
            "workspaceId":self.bot,"runtimeIdentity":f,"hostProgress":state,
        });
        if decision != crate::progress::ProgressDecision::Continue {
            row["diagnostic"] = state.diagnostic();
        }
        self.store
            .append_message_idempotent(&self.conversation, &row, &at, None)
            .map(|_| ())
            .map_err(|_| "runtime_receipt_unconfirmed")
    }

    pub(super) fn claude_hook_decision(
        &self,
        f: &RuntimeFrozenIdentity,
        id: &str,
        tool: &str,
        allowed: bool,
        shell_denial: Option<(&str, Option<&str>)>,
    ) -> Result<(), &'static str> {
        let at = crate::capability::now();
        let receipt = Self::id(f, "claude-hook")?;
        let mut message = json!({
            "id":format!("{receipt}-{id}"),"kind":"direct_tool_step","role":"assistant","content":"",
            "turnId":f.turn_id,"runtimeIdentity":f,"runtimeProtocol":{
                "phase":"permission","toolCallId":id,"tool":tool,"status":if allowed { "allowed" } else { "denied" },
            },
        });
        if let Some((reason, param_hash)) = shell_denial {
            message["runtimeProtocol"]["denialReason"] = json!(reason);
            message["runtimeProtocol"]["paramHash"] = json!(param_hash);
        }
        self.store
            .append_message_idempotent(&self.conversation, &message, &at, None)
            .map(|_| ())
            .map_err(|_| "runtime_receipt_unconfirmed")
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn settle_claude_usage(
        &self,
        f: &RuntimeFrozenIdentity,
        session: &str,
        event: &str,
        provider_request_count: u64,
        amounts: peer_protocol::UsageAmounts,
        reference: Option<f64>,
        model: Option<&str>,
    ) -> Result<(), &'static str> {
        if let Some(result) = super::launch_resources::gateway_accounting() {
            result?;
            return self.gateway_driver_diagnostic(
                f,
                session,
                Some(event),
                &amounts,
                provider_request_count,
            );
        }
        let role = match self.role {
            super::HarnessRole::Direct => "project_agent",
            super::HarnessRole::Worker => "work_session",
        };
        let mut attrs = json!({
            "id":Self::id(f,"usage")?,"streamId":f.turn_id,"role":role,"workspaceId":self.bot,
            "model":model,"modelProviderId":f.runtime_instance_id,"providerName":f.runtime_instance_id,
            "upstreamSessionId":session,"upstreamEventId":event,
            "costBasis":peer_protocol::model_pricing::CostBasis::SubscriptionEquivalent,
            "estimatedCostUsd":reference,"pricingSource":reference.map(|_| "claude_code_result"),
        });
        f.attribute(&mut attrs, &self.bot, self.matter.as_deref());
        let usage = peer_protocol::RuntimeTurnUsage {
            provider_request_count,
            amounts,
            request_breakdown: vec![],
        };
        self.store
            .record_runtime_turn_usage(&self.conversation, &usage, &attrs, None)
            .map_err(|_| "runtime_usage_unsettled")?
            .ok_or("runtime_usage_unsettled")
            .map(|_| ())
    }

    fn gateway_driver_diagnostic(
        &self,
        f: &RuntimeFrozenIdentity,
        session: &str,
        event: Option<&str>,
        amounts: &peer_protocol::UsageAmounts,
        count: u64,
    ) -> Result<(), &'static str> {
        let at = crate::capability::now();
        let row = json!({
            "id": Self::id(f,"driver-usage")?, "kind":"direct_tool_step", "role":"assistant", "content":"",
            "turnId":f.turn_id,"runtimeIdentity":f,"runtimeProtocol":{
                "phase":"usage_diagnostic","sessionId":session,"upstreamEventId":event,
                "amounts":amounts,"providerRequestCount":count,"billingSource":"peer_gateway",
            },
        });
        self.store
            .append_message_idempotent(&self.conversation, &row, &at, None)
            .map(|_| ())
            .map_err(|_| "runtime_receipt_unconfirmed")
    }

    pub(super) fn settle_usage(
        &self,
        f: &RuntimeFrozenIdentity,
        session: &str,
        event: Option<&str>,
        usage: &peer_protocol::RuntimeTurnUsage,
    ) -> Result<(), &'static str> {
        use peer_protocol::{
            RequestSpend,
            model_pricing::{CostBasis, PricingContext, catalog_quote},
            runtime_harness::RuntimeKind,
        };
        if let Some(result) = super::launch_resources::gateway_accounting() {
            result?;
            return self.gateway_driver_diagnostic(
                f,
                session,
                event,
                &usage.amounts,
                usage.provider_request_count,
            );
        }
        let role = match self.role {
            super::HarnessRole::Direct => "project_agent",
            super::HarnessRole::Worker => "work_session",
        };
        let mut attrs = json!({"id":Self::id(f,"usage")?,"streamId":f.turn_id,"role":role,"workspaceId":self.bot,
            "model":f.model,"modelProviderId":f.runtime_instance_id,"providerName":f.runtime_instance_id});
        f.attribute(&mut attrs, &self.bot, self.matter.as_deref());
        if let Some(event) = event {
            attrs["upstreamSessionId"] = json!(session);
            attrs["upstreamEventId"] = json!(event);
        }
        let mut priced = usage.clone();
        if f.run_runtime_kind == RuntimeKind::Codex
            && let Some((event, model)) = event.zip(f.model.as_deref())
        {
            let at = time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .map_err(|_| "runtime_clock_unavailable")?;
            attrs["at"] = json!(at);
            if let Some(quote) = catalog_quote(
                Some("openai"),
                model,
                &at,
                &usage.amounts,
                &PricingContext::default(),
            ) {
                priced.request_breakdown.push(RequestSpend {
                    id: event.into(),
                    at,
                    group_id: f.runtime_instance_id.clone(),
                    model: model.into(),
                    model_version: None,
                    raw_prompt_tokens: None,
                    usage: Some(usage.amounts.clone()),
                    estimated_cost_usd: (quote.currency == "USD").then_some(quote.amount),
                    estimated_cost: Some(quote.amount),
                    pricing_source: Some(quote.source.into()),
                    catalog_version: quote.catalog_version.map(str::to_owned),
                    currency: Some(quote.currency),
                    cost_basis: Some(CostBasis::SubscriptionEquivalent),
                });
            }
        }
        self.store
            .record_runtime_turn_usage(&self.conversation, &priced, &attrs, None)
            .map_err(|_| "runtime_usage_unsettled")?
            .ok_or("runtime_usage_unsettled")
            .map(|_| ())
    }
}
