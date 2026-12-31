//! A dispatch receipt is committed in the owning conversation before sending
//! the first byte. Completion requires an upstream terminal event.
use peer_protocol::runtime_harness::RuntimeFrozenIdentity;
use peer_store::ConversationStore;
use serde_json::{Value, json};
use std::path::Path;

type ForegroundReceipt = dyn Fn(&Value) -> Result<bool, &'static str> + Send + Sync;
/// Linear usage receipt. Only the transcript owner can persist it. The
/// transport supplies facts, never a pricing decision or a ledger handle.
pub struct UsageReceipt {
    frozen: RuntimeFrozenIdentity,
    session: String,
    event: Option<String>,
    usage: peer_protocol::RuntimeTurnUsage,
    reference: Option<f64>,
    fields: Option<Value>,
}
impl UsageReceipt {
    pub fn event(
        &self,
        frozen: &RuntimeFrozenIdentity,
    ) -> Result<peer_protocol::driver_ir::DriverEvent, &'static str> {
        if self.frozen.attempt_id != frozen.attempt_id
            || self.frozen.turn_id != frozen.turn_id
            || self.frozen.runtime_instance_id != frozen.runtime_instance_id
        {
            return Err("runtime_receipt_identity_conflict");
        }
        let mut event = super::turn::separate_usage(&self.usage.amounts, true);
        // Billing totals are not the current context occupancy.
        if let peer_protocol::driver_ir::DriverEvent::UsageReported { context_used, .. } =
            &mut event
        {
            *context_used = None;
        }
        Ok(event)
    }
}

type Terminal = std::sync::Arc<std::sync::OnceLock<(RuntimeFrozenIdentity, String)>>;
pub struct HarnessTranscript {
    terminal: Option<Terminal>,
    isolated_text: bool,
    usage: Option<tokio::sync::mpsc::Sender<UsageReceipt>>,
    foreground: Option<Box<ForegroundReceipt>>,
    store: ConversationStore,
    task: Option<(
        peer_store::matter::MatterStore,
        peer_store::matter::v10::TransportClaim,
    )>,
    conversation: String,
    bot: String,
    matter: Option<String>,
    role: super::HarnessRole,
}
impl HarnessTranscript {
    pub(super) fn workspace_id(&self) -> &str {
        &self.bot
    }
    pub fn new(
        home: &Path,
        conversation: &str,
        bot: &str,
        matter: Option<&str>,
        role: super::HarnessRole,
    ) -> Self {
        Self {
            store: ConversationStore::new(home),
            terminal: None,
            task: None,
            isolated_text: false,
            usage: None,
            foreground: None,
            conversation: conversation.into(),
            bot: bot.into(),
            matter: matter.map(str::to_owned),
            role,
        }
    }
    pub fn with_foreground(
        mut self,
        handler: impl Fn(&Value) -> Result<bool, &'static str> + Send + Sync + 'static,
    ) -> Self {
        self.foreground = Some(Box::new(handler));
        self
    }
    pub(super) fn task(
        home: &Path,
        logical: &str,
        t: peer_store::matter::v10::TransportClaim,
    ) -> Self {
        let mut out = Self::new(
            home,
            logical,
            t.workspace(),
            t.matter(),
            super::HarnessRole::Direct,
        );
        out.task = Some((peer_store::matter::MatterStore::new(home), t));
        out
    }
    pub(super) fn group_speaker(
        home: &Path,
        conversation: &str,
        workspace: &str,
    ) -> Result<Self, &'static str> {
        let mut out = Self::new(
            home,
            conversation,
            workspace,
            None,
            super::HarnessRole::Direct,
        );
        let meta = out
            .store
            .read_metadata(conversation)
            .map_err(|_| "runtime_scope_unverified")?
            .metadata
            .ok_or("runtime_scope_unverified")?;
        if meta["id"] != conversation
            || meta["role"] != "group_speaker"
            || meta["workspaceId"] != workspace
            || !meta["parentConversationId"].is_string()
        {
            return Err("runtime_scope_unverified");
        }
        out.isolated_text = true;
        Ok(out)
    }
    pub(super) fn handoff_summary(
        home: &Path,
        logical: &str,
        workspace: &str,
        receipt: impl Fn(&Value) -> Result<bool, &'static str> + Send + Sync + 'static,
    ) -> Self {
        let mut out = Self::new(home, logical, workspace, None, super::HarnessRole::Direct)
            .with_foreground(receipt);
        out.isolated_text = true;
        out
    }

    pub(super) fn is_handoff_summary(&self) -> bool {
        self.isolated_text && self.foreground.is_some()
    }

    pub(super) fn tool_free(&self) -> bool {
        self.isolated_text || self.is_task()
    }
    pub(super) fn is_task(&self) -> bool {
        self.task.is_some()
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
        if let Some((store, t)) = &self.task {
            if f.attempt_id != t.attempt() || f.run_id != t.run() {
                return Err("runtime_receipt_identity_conflict");
            }
            store
                .write(t.workspace(), |tx| {
                    use peer_store::matter::v10::TransportClaim;
                    let terminal = (phase == "terminal").then_some(state);
                    match t {
                        TransportClaim::Gate(g) => {
                            tx.record_gate_transport(g, session, &f.runtime_instance_id, terminal)
                        }
                        TransportClaim::Mail(m) => {
                            tx.record_task_transport(m, session, &f.runtime_instance_id, terminal)
                        }
                        TransportClaim::Input(i) => {
                            tx.record_input_transport(i, session, &f.runtime_instance_id, terminal)
                        }
                    }
                })
                .map_err(|_| "runtime_receipt_unconfirmed")?;
            return Ok(true);
        }
        let at = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(|_| "runtime_clock_unavailable")?;
        let message = json!({"id":Self::id(f,phase)?,"kind":"direct_tool_step","role":"assistant","content":"",
            "turnId":f.turn_id,"runtimeIdentity":f,"runtimeProtocol":{"phase":phase,"status":state,"sessionId":session}});
        if let Some(handler) = &self.foreground {
            return handler(&message);
        }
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
    /// The supervisor can observe a *newly committed* terminal without a
    /// second, fallible history scan. Never trust a replay or another identity.
    pub fn watch_terminal(&mut self) -> impl Fn(&RuntimeFrozenIdentity) -> Option<String> + use<> {
        let cell = Terminal::default();
        self.terminal = Some(cell.clone());
        move |identity| {
            cell.get()
                .filter(|(expected, _)| json!(expected) == json!(identity))
                .map(|(_, state)| state.clone())
        }
    }
    pub(super) fn finish(
        &self,
        f: &RuntimeFrozenIdentity,
        state: &str,
        session: &str,
    ) -> Result<(), &'static str> {
        if self.write(f, "terminal", state, session)?
            && let Some(cell) = &self.terminal
        {
            let _ = cell.set((f.clone(), state.to_owned()));
        }
        Ok(())
    }
    pub fn receipt(&self, f: &RuntimeFrozenIdentity) -> Result<Option<Value>, &'static str> {
        if self.is_task() || self.foreground.is_some() {
            return Err("runtime_receipt_unavailable");
        }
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
        if self.is_task() || self.foreground.is_some() {
            return Ok(Default::default());
        }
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
        if self.is_task() {
            return Ok(());
        }
        let at = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(|_| "runtime_clock_unavailable")?;
        let mut row = json!({"id":format!("harness-progress-{}",uuid::Uuid::new_v4()),
            "role":"assistant","kind":"execution_progress","content":"","createdAt":at,
            "turnId":f.turn_id,"workspaceId":self.bot,"runtimeIdentity":f,"hostProgress":state,
        });
        if decision != crate::progress::ProgressDecision::Continue {
            row["diagnostic"] = state.diagnostic();
        }
        if let Some(handler) = &self.foreground {
            return handler(&row).map(drop);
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
        summary: Option<&str>,
    ) -> Result<(), &'static str> {
        if self.is_task() {
            return Err("task_turn_tools_denied");
        }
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
        if let Some(summary) = summary.map(str::trim).filter(|s| !s.is_empty()) {
            let redacted = peer_store::memory_markdown::redact_credential_text(summary);
            let mut end = redacted.len().min(240);
            while end > 0 && !redacted.is_char_boundary(end) {
                end -= 1;
            }
            if end > 0 {
                message["runtimeProtocol"]["summary"] = json!(&redacted[..end]);
            }
        }
        if let Some(handler) = &self.foreground {
            return handler(&message).map(drop);
        }
        self.store
            .append_message_idempotent(&self.conversation, &message, &at, None)
            .map(|_| ())
            .map_err(|_| "runtime_receipt_unconfirmed")
    }

    pub fn with_usage(mut self, tx: tokio::sync::mpsc::Sender<UsageReceipt>) -> Self {
        self.usage = Some(tx);
        self
    }

    pub(super) fn report_usage(
        &self,
        f: &RuntimeFrozenIdentity,
        session: &str,
        event: Option<&str>,
        usage: peer_protocol::RuntimeTurnUsage,
        reference: Option<f64>,
    ) -> Result<(), &'static str> {
        let receipt = UsageReceipt {
            frozen: f.clone(),
            session: session.into(),
            event: event.map(str::to_owned),
            usage,
            reference,
            fields: None,
        };
        match &self.usage {
            Some(tx) => tx
                .try_send(receipt)
                .map_err(|_| "runtime_receipt_unconfirmed"),
            // Background workers retain their existing synchronous host.
            None => self.accept_usage(receipt),
        }
    }

    pub(super) fn report_usage_with_fields(
        &self,
        f: &RuntimeFrozenIdentity,
        session: &str,
        event: Option<&str>,
        usage: peer_protocol::RuntimeTurnUsage,
        reference: Option<f64>,
        fields: Value,
    ) -> Result<(), &'static str> {
        let receipt = UsageReceipt {
            frozen: f.clone(),
            session: session.into(),
            event: event.map(str::to_owned),
            usage,
            reference,
            fields: Some(fields),
        };
        match &self.usage {
            Some(tx) => tx
                .try_send(receipt)
                .map_err(|_| "runtime_receipt_unconfirmed"),
            None => self.accept_usage(receipt),
        }
    }

    fn gateway_driver_diagnostic(
        &self,
        f: &RuntimeFrozenIdentity,
        session: &str,
        event: Option<&str>,
        amounts: &peer_protocol::UsageAmounts,
        count: u64,
    ) -> Result<(), &'static str> {
        if self.is_task() {
            return Ok(());
        }
        let at = crate::capability::now();
        let row = json!({
            "id": Self::id(f,"driver-usage")?, "kind":"direct_tool_step", "role":"assistant", "content":"",
            "turnId":f.turn_id,"runtimeIdentity":f,"runtimeProtocol":{
                "phase":"usage_diagnostic","sessionId":session,"upstreamEventId":event,
                "amounts":amounts,"providerRequestCount":count,"billingSource":"peer_gateway",
            },
        });
        if let Some(handler) = &self.foreground {
            return handler(&row).map(drop);
        }
        self.store
            .append_message_idempotent(&self.conversation, &row, &at, None)
            .map(|_| ())
            .map_err(|_| "runtime_receipt_unconfirmed")
    }

    pub(super) fn settle_external(
        &self,
        f: &RuntimeFrozenIdentity,
        session: &str,
        event: Option<&str>,
        usage: &peer_protocol::RuntimeTurnUsage,
        fields: &Value,
    ) -> Result<(), &'static str> {
        self.report_usage_with_fields(f, session, event, usage.clone(), None, fields.clone())
    }

    pub fn accept_usage(&self, receipt: UsageReceipt) -> Result<(), &'static str> {
        let UsageReceipt {
            frozen,
            session,
            event,
            usage,
            reference,
            fields,
        } = receipt;
        let (f, session, event) = (&frozen, session.as_str(), event.as_deref());
        use peer_protocol::{
            RequestSpend,
            model_pricing::{CostBasis, PricingContext, catalog_quote},
            runtime_harness::RuntimeKind,
        };
        if super::launch_resources::gateway_accounting() {
            let _ = self.gateway_driver_diagnostic(
                f,
                session,
                event,
                &usage.amounts,
                usage.provider_request_count,
            );
            return Ok(());
        }
        if self.is_handoff_summary()
            && let Some(handler) = &self.foreground
        {
            // The original turn owns the phase receipt. The auxiliary turn
            // owns the billable ledger entry and never changes target capacity.
            handler(&json!({"runtimeProtocol":{"phase":"usage_diagnostic",
                "amounts":usage.amounts,"providerRequestCount":usage.provider_request_count,
                "billingSource":"runtime"}}))?;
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
        let service_tier = (f.run_runtime_kind == RuntimeKind::Codex && f.fast_mode == Some(true))
            .then(|| "fast".to_owned());
        if let Some(fast) = f.fast_mode {
            attrs["fastMode"] = json!(fast);
        }
        if let Some(ref tier) = service_tier {
            attrs["serviceTier"] = json!(tier);
        }
        let mut priced = usage;
        let price_fields = fields.unwrap_or_else(|| {
            let mut v = json!(priced.amounts);
            if let Some(value) = reference {
                v["estimatedCost"] = json!(value.to_string());
                v["currency"] = json!("USD");
            }
            v
        });
        if f.run_runtime_kind == RuntimeKind::ClaudeCode {
            attrs["costBasis"] = json!(CostBasis::SubscriptionEquivalent);
            attrs["estimatedCostUsd"] = json!(reference);
            attrs["pricingSource"] = json!(reference.map(|_| "claude_code_result"));
            add_price(
                &mut attrs,
                f.run_runtime_kind,
                f.model.as_deref(),
                &price_fields,
            )?;
        }
        if f.run_runtime_kind == RuntimeKind::Acp {
            add_price(
                &mut attrs,
                f.run_runtime_kind,
                f.model.as_deref(),
                &price_fields,
            )?;
            if let Some(manifest) = &f.manifest_id {
                attrs["runtimeChannel"] = json!(manifest);
            }
            if priced.provider_request_count == 0 {
                // Exactly one ACP session/prompt was observed. The engine's
                // internal provider fan-out is unknown, never infer it from steps.
                attrs["requestCountBasis"] = json!("acp_prompt");
                priced.provider_request_count = 1;
            }
        }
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
                &priced.amounts,
                &PricingContext::default(),
            ) {
                priced.request_breakdown.push(RequestSpend {
                    fast_mode: f.fast_mode,
                    service_tier,
                    id: event.into(),
                    at,
                    group_id: f.runtime_instance_id.clone(),
                    model: model.into(),
                    model_version: None,
                    raw_prompt_tokens: None,
                    usage: Some(priced.amounts.clone()),
                    estimated_cost_usd: (quote.currency == "USD").then_some(quote.amount),
                    estimated_cost: Some(quote.amount),
                    pricing_source: Some(quote.source.into()),
                    catalog_version: quote.catalog_version.map(str::to_owned),
                    currency: Some(quote.currency),
                    cost_basis: Some(CostBasis::SubscriptionEquivalent),
                });
            }
        }
        let _ = self
            .store
            .finish_runtime_usage(&self.conversation, &priced, &attrs);
        Ok(())
    }
}

fn add_price(
    attrs: &mut Value,
    kind: peer_protocol::runtime_harness::RuntimeKind,
    model: Option<&str>,
    fields: &Value,
) -> Result<(), &'static str> {
    let at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| "runtime_clock_unavailable")?;
    let price = super::external_price(kind, model, fields, &at, false);
    attrs["at"] = json!(at);
    if let Some(amount) = price["estimatedCost"]
        .as_str()
        .and_then(peer_protocol::DecimalAmount::parse)
    {
        attrs["costBasis"] = json!("subscription_equivalent");
        if price["currency"] == "USD" {
            attrs["estimatedCostUsd"] = json!(amount.as_f64());
        }
        attrs["pricingSource"] = price
            .get("pricingSource")
            .cloned()
            .unwrap_or_else(|| price["costSource"].clone());
        attrs
            .as_object_mut()
            .unwrap()
            .extend(price.as_object().unwrap().clone());
    }
    Ok(())
}
