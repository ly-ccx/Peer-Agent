use super::*;

impl ProjectAgentRunner {
    pub(super) fn record_turn_failure(
        &self,
        ctx: &TurnFailureCtx<'_>,
        code: &'static str,
        cancel: &CancellationToken,
    ) -> TurnEndKind {
        self.record_turn_failure_with_detail(ctx, code, None, None, None, cancel)
    }

    pub(super) fn record_model_turn_failure(
        &self,
        ctx: &TurnFailureCtx<'_>,
        err: &ModelError,
        cancel: &CancellationToken,
    ) -> TurnEndKind {
        let formatted = err.format_diagnostic();
        if !cancel.is_cancelled() {
            if let Some(frozen) = ctx.runtime
                && let Some(receipt) = crate::runtime_binding::interruption(
                    &self.data_home,
                    ctx.model_provider,
                    frozen,
                    ctx.conversation_id,
                    ctx.matter_id,
                    err,
                )
                && let Ok(mut latest) = ctx.interruption.lock()
            {
                *latest = Some(receipt);
            }
            let signal = if err.code == ModelError::AUTH_REJECTED {
                Some(FailureHoldSignal::AuthRejected)
            } else if err.is_usage_limit() {
                Some(FailureHoldSignal::UsageLimit {
                    retry_after_seconds: err.retry_after_ms.map(|ms| ms.div_ceil(1000)),
                    last_error: formatted.clone().unwrap_or_else(|| err.code.to_owned()),
                })
            } else {
                None
            };
            if let Ok(mut hold) = ctx.failure_hold.lock() {
                *hold = signal;
            }
        }
        if err.halts_foreground_tick() {
            ctx.halt_foreground.store(true, Ordering::Relaxed);
        }
        if err.counts_toward_provider_circuit() {
            ctx.count_circuit.store(true, Ordering::Relaxed);
        }
        if let Ok(mut code) = ctx.provider_code.lock() {
            *code = err.provider_code.map(str::to_owned);
        }
        if let Ok(mut param) = ctx.provider_param.lock() {
            *param = err.provider_param.as_deref().map(str::to_owned);
        }
        self.record_turn_failure_with_detail(
            ctx,
            err.code,
            formatted.as_deref(),
            err.http_status,
            err.http_detail,
            cancel,
        )
    }

    pub(super) fn record_turn_failure_with_detail(
        &self,
        ctx: &TurnFailureCtx<'_>,
        code: &'static str,
        display_reason: Option<&str>,
        http_status: Option<u16>,
        http_detail: Option<&str>,
        cancel: &CancellationToken,
    ) -> TurnEndKind {
        if cancel.is_cancelled() || code == "CANCELLED" {
            let _ = self
                .breaker_store
                .abandon_trial(ctx.workspace_id, Some(ctx.provider_scope));
            return if ctx.is_preempted() {
                TurnEndKind::Preempted
            } else {
                TurnEndKind::UserStopped
            };
        }
        let reason_for_breaker = display_reason.unwrap_or(code);
        let count_circuit = ctx.count_circuit.swap(false, Ordering::Relaxed);
        let provider_code = ctx
            .provider_code
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let provider_param = ctx
            .provider_param
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let outcome =
            (count_circuit && code != "WAKE_TIMEOUT" && code != peer_runtime::progress::STALLED)
                .then(|| {
                    self.breaker_store.record_failure(
                        ctx.workspace_id,
                        ctx.turn_id,
                        reason_for_breaker,
                        Some(ctx.provider_scope),
                        None,
                        ctx.now_ms,
                    )
                });
        let (tripped, open_until) = match outcome {
            Some(Ok(out)) => (out.tripped, out.open_until),
            _ => (false, None),
        };
        let attach_facts = |m: &mut Value| {
            if let Some(status) = http_status {
                m["httpStatus"] = json!(status);
            }
            if let Some(detail) = http_detail.filter(|s| !s.is_empty()) {
                m["httpDetail"] = json!(detail);
            }
            if let Some(code) = provider_code.as_deref().filter(|s| !s.is_empty()) {
                m["providerCode"] = json!(code);
            }
            if let Some(param) = provider_param.as_deref().filter(|s| !s.is_empty()) {
                m["providerParam"] = json!(param);
            }
        };
        let (content, mut meta) = if tripped {
            let mut m = json!({
                "circuitOpenUntil": open_until,
                "errorCode": code,
            });
            attach_facts(&mut m);
            let msg = match display_reason.filter(|s| !s.is_empty()) {
                Some(reason) => format!(
                    "代理连续失败，已暂停自动推进。十分钟后再试，也可以现在手动重试。（{reason}）"
                ),
                None => {
                    "代理连续失败，已暂停自动推进。十分钟后再试，也可以现在手动重试。".to_owned()
                }
            };
            (msg, m)
        } else {
            let reason = display_reason.unwrap_or(code);
            let mut m = json!({ "errorCode": code });
            attach_facts(&mut m);
            (format!("代理暂时不可用：{reason}"), m)
        };
        if let Ok(mut interruption) = ctx.interruption.lock()
            && let Some(receipt) = interruption.take()
        {
            meta["usageInterruption"] = receipt;
        }
        if ctx.failure_hold.lock().is_ok_and(|hold| hold.is_some()) {
            meta["inputAutoRetryHeld"] = json!(true);
        }
        let at = now_iso();
        if let Some(t) = logical::current(ctx.conversation_id) {
            if http_status.is_some() {
                let _ = t.private(&json!({
                    "kind": "execution_progress",
                    "id": format!("provider-failure-{}", ctx.turn_id),
                    "turnId": ctx.turn_id,
                    "diagnostic": meta,
                    "summary": content,
                }));
            }
            t.model_rejected.store(
                code == "model_http_rejected"
                    && matches!(
                        http_status,
                        Some(400 | 401 | 403 | 404 | 409 | 413 | 422 | 429 | 500 | 502 | 503 | 504)
                    ),
                Ordering::Release,
            );
            return TurnEndKind::Failed {
                code: code.to_owned(),
            };
        }
        let card = ctx.conv_store.append_message_idempotent(
            ctx.conversation_id,
            &json!({
                "id": format!("{}-card", ctx.turn_id),
                "role": "assistant",
                "kind": "system_card",
                "card": "agent_unavailable",
                "turnId": ctx.turn_id,
                "turnKind": ctx.turn_kind,
                "replyTo": ctx.input_anchors,
                "content": content,
                "actions": ["retry"],
                "meta": meta,
                "cards": [{
                    "cardId": format!("card:agent_unavailable:{}", ctx.turn_id),
                    "kind": "agent_unavailable",
                    "content": content,
                    "actions": [{
                        "id": "retry",
                        "channel": "project-agent:retry",
                        "payload": {
                            "workspaceId": ctx.workspace_id,
                            "turnId": ctx.turn_id,
                        }
                    }]
                }],
                "createdAt": at,
            }),
            &at,
            None,
        );
        if card.is_ok() {
            ctx.failure_card_in_thread.store(true, Ordering::SeqCst);
        } else {
            ctx.failure_card_write_failed.store(true, Ordering::SeqCst);
        }
        TurnEndKind::Failed {
            code: code.to_owned(),
        }
    }
}
