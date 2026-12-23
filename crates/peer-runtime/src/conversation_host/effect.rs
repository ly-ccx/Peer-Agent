//! The real Provider future and its bounded control port stay owned until they
//! return. Errors/cancellation never replace an observed completion or child.
use super::*;
use crate::{
    capability::ProviderPermission,
    effect_admission::{AdmissionRequest, EffectAdmission},
    providers::{EffectFuture, EffectOutcome, PreparedEffect, ProviderCall},
    recorder,
};
use peer_protocol::{
    NativeOwnedProcess, NativeProcessKind, NativeProcessState as Process, NativeProcessStop,
};
pub(super) struct PendingBrowserDialog {
    pub write: peer_browser::DialogInputReceipt,
    pub notice: peer_browser::supervisor::DialogNotice,
    pub target_key: String,
    pub profile: String,
    pub grant: ToolGrant,
    pub args: Value,
    pub original: Option<tool::ToolSettlement>,
    pub completion: tokio::task::JoinHandle<EffectOutcome>,
}

impl Host<'_> {
    pub(super) fn validate_pending_browser_grant(&self) -> Result<(), HostError> {
        let Some(p) = &self.browser_dialog else {
            return Ok(());
        };
        self.validate_grant_binding(&p.grant, &p.args)?;
        self.admit_tool_resources(&p.write.tool_call_id)?;
        let owner = self
            .access
            .bot_principal()?
            .ok_or(HostError("browser_owner_unavailable"))?;
        peer_store::PolicyStore::new(&self.home)
            .check_browser_grant(
                &owner.workspace_id,
                p.grant.facts["grantId"]
                    .as_str()
                    .ok_or(HostError("permission_grant_invalid"))?,
            )
            .map_err(|e| HostError(e.code()))
    }
    pub(super) async fn finish_browser_dialog(&mut self, confirmed: bool) -> Result<(), HostError> {
        let mut p = self
            .browser_dialog
            .take()
            .ok_or(HostError("browser_dialog_unavailable"))?;
        if !confirmed {
            self.owned.cancel();
        }
        let receipt = p.completion.await.ok();
        let outcome = receipt
            .filter(|o| confirmed && o.ended && o.status == "success")
            .unwrap_or_else(|| {
                let mut o = EffectOutcome::failed("execution_outcome_unknown");
                o.ended = false;
                o
            });
        if outcome.ended {
            let publication =
                self.store
                    .end_conversation_handle(&mut self.run, &p.notice.dialog_id, &now())?;
            self.factual_publication(publication)?;
        }
        let original = p
            .original
            .take()
            .ok_or(HostError("execution_outcome_unknown"))?;
        self.browser_dispatch = true;
        let result = self.complete_tool(original, outcome, None, false).await;
        self.browser_dispatch = false;
        self.direct_result.take();
        result.map(|_| ())
    }
    pub(super) fn factual_publication(
        &mut self,
        receipt: ConversationMetadataPublication,
    ) -> Result<(), HostError> {
        let result = self.publication(receipt);
        if result.is_err() {
            self.owned.cancel();
        }
        result
    }
    pub(super) async fn launch(
        &mut self,
        mut effect: Box<dyn PreparedEffect>,
        grant: &mut ToolGrant,
        dispatch: &str,
    ) -> Result<(EffectOutcome, Option<HostError>, bool), HostError> {
        #[cfg(test)]
        let mut batch_probe = super::tests::batch_search::observe_launch(&grant.capability);
        self.validate_grant(grant, effect.args())?;
        self.admit_tool_resources(&grant.call)?;
        let args = effect.args().clone();
        let handle = effect.handle().map(str::to_owned);
        let command = effect.owned_command();
        let goal_writer = matches!(effect.permission(), ProviderPermission::ConversationGoal);
        let background = effect.background_shell();
        let foreground = effect.foreground_shell();
        if background && !self.can_start_background_shell() {
            return Ok((
                EffectOutcome::not_dispatched("shell_background_limit"),
                None,
                false,
            ));
        }
        let effect_cancel = if background {
            self.owned.child_token()
        } else {
            self.owned.clone()
        };
        let mut handle_metadata = None;
        if command {
            let process = NativeOwnedProcess {
                schema_version: 1,
                kind: NativeProcessKind::Command,
                handle_id: handle
                    .clone()
                    .ok_or(HostError("native_process_owner_unknown"))?,
                tool_call_id: grant.call.clone(),
                dispatch_id: dispatch.into(),
                execution: json!(self.identity),
                generation: 0,
                state: Process::NotStarted,
                owner: self.run.owner().clone(),
                child: None,
                stop_observation: None,
            };
            let receipt =
                self.store
                    .record_conversation_process(&mut self.run, &process, &now())?;
            self.publication(receipt)?;
            if background {
                handle_metadata = Some(peer_protocol::background_shell_handle(&process));
            }
        }
        let (mut port, mut requests) = EffectAdmission::channel(&effect_cancel);
        port.owner = Some(self.run.owner().clone());
        port.confined_reads = true;
        port.data_root = Some(self.home.clone());
        effect.admission(port);
        let primary = handle.clone();
        let mut provider_call =
            ProviderCall::new(&self.identity.conversation_id, &grant.call, &now());
        if peer_protocol::browser::BrowserCapability::from_id(&grant.capability).is_some() {
            let id = grant.facts["grantId"]
                .as_str()
                .ok_or(HostError("permission_grant_invalid"))?;
            provider_call.browser_owner = Some(crate::providers::browser::BrowserCallAuthority {
                bot: self.browser_owner_id()?,
                stream_id: self.identity.stream_id.clone(),
                generation: grant.revision,
                prompted: grant.prompted,
                grant: id.into(),
                rule: grant.browser_rule_stamp(),
                related_origins: grant.related_browser_origins.clone(),
            });
        }
        let browser_grant = provider_call
            .browser_owner
            .as_ref()
            .map(|owner| (owner.bot.clone(), owner.grant.clone()));
        if let Some((bot, id)) = &browser_grant {
            use peer_protocol::vault::VaultScopeConstraint;
            let origin = if grant.capability == "local.browser.session" {
                None
            } else {
                match serde_json::from_value(grant.facts["scope"]["originScope"].clone()) {
                    Ok(VaultScopeConstraint::BrowserOrigin(origin)) => Some(origin),
                    _ => return Err(HostError("browser_target_unavailable")),
                }
            };
            if (peer_store::vault_rules::browser::is_classic_owner(bot)
                || origin
                    .as_ref()
                    .is_some_and(|s| s.target_kind == peer_browser::TargetKind::EmbeddedWorkbench))
                && (!grant.prompted || grant.facts["duration"] != "once")
            {
                return Err(HostError("permission_grant_invalid"));
            }
            let scope = peer_store::vault_rules::browser::AdmittedBrowserScope {
                capability: &grant.capability,
                origin: origin.as_ref(),
                related_origins: &grant.related_browser_origins,
                revision: grant.revision,
            };
            peer_store::PolicyStore::new(&self.home)
                .register_browser_dispatch(
                    bot,
                    &self.identity.conversation_id,
                    &grant.call,
                    id,
                    Some(&scope),
                )
                .map_err(|e| HostError(e.code()))?;
        }
        let browser_policy = peer_store::PolicyStore::new(&self.home);
        let check_browser = || {
            if let Some((bot, id)) = &browser_grant {
                browser_policy
                    .check_browser_grant(bot, id)
                    .map_err(|e| HostError(e.code()))?;
            }
            Ok::<(), HostError>(())
        };
        let target_key = args["targetKey"].as_str().unwrap_or("page");
        let click_target = (grant.capability == "local.browser.interact"
            && args["action"] == "click"
            && self.surface == ExecutionSurface::DirectTurn)
            .then(|| {
                let owner = peer_browser::managed::Owner {
                    bot: provider_call.browser_owner.as_ref()?.bot.clone(),
                    conversation: self.identity.conversation_id.clone(),
                    target_key: target_key.to_owned(),
                };
                self.providers.browser_targets.as_ref()?.target(&owner).ok()
            })
            .flatten();
        let watch_call = grant.call.clone();
        let watch_dialog = async {
            if let Some(target) = &click_target {
                target.supervisor.wait_for_input_dialog(&watch_call).await
            } else {
                std::future::pending().await
            }
        };
        tokio::pin!(watch_dialog);
        let mut watching_dialog = click_target.is_some();
        provider_call.foreground = self.store.foreground().cloned();
        provider_call.goal_runner = self.runner.as_ref().map(|runner| runner.lease.clone());
        let mut future: EffectFuture = if let Some(handle) = &primary {
            let record = handle_metadata.unwrap_or_else(|| {
                let metadata = json!({"kind":"effect","nativeMcp":effect.handle_metadata()});
                json!({"handleId":handle,"toolCallId":grant.call,"state":"active","metadata":metadata})
            });
            let receipt =
                self.store
                    .register_conversation_handle(&mut self.run, &record, &now())?;
            self.publication(receipt)?;
            let (start, started) = tokio::sync::oneshot::channel::<EffectFuture>();
            let (send, receive) = tokio::sync::oneshot::channel();
            if self
                .live
                .track_handle(
                    &self.identity,
                    handle,
                    &grant.call,
                    effect_cancel.clone(),
                    async move {
                        let future = started.await.map_err(|_| ())?;
                        let outcome = future.await;
                        let ended = outcome.ended;
                        let _ = send.send(outcome);
                        if ended { Ok(()) } else { Err(()) }
                    },
                )
                .is_err()
            {
                let receipt = self
                    .store
                    .end_conversation_handle(&mut self.run, handle, &now())?;
                self.publication(receipt)?;
                if command {
                    self.record_command_end(&grant.call, true)?;
                }
                return Ok((
                    EffectOutcome::not_dispatched("native_execution_owner_unavailable"),
                    None,
                    false,
                ));
            }
            let effect = effect
                .start(provider_call, effect_cancel.clone())
                .unwrap_or_else(|e| Box::pin(async move { EffectOutcome::not_dispatched(e.0) }));
            start
                .send(effect)
                .map_err(|_| HostError("execution_outcome_unknown"))?;
            Box::pin(async move {
                receive.await.unwrap_or_else(|_| {
                    let mut e = EffectOutcome::failed("execution_outcome_unknown");
                    e.ended = false;
                    e
                })
            })
        } else {
            effect.start(provider_call, effect_cancel.clone())?
        };
        let mut stopped = None;
        let mut closed = false;
        let mut publishing_goal = false;
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tick.tick().await;
        let mut outcome = loop {
            tokio::select! {biased;
                event = &mut watch_dialog, if watching_dialog && stopped.is_none() => {
                    watching_dialog = false;
                    if let Some((notice,write)) = event {
                        self.validate_grant(grant,&args)?;
                        check_browser()?;
                        self.admit_tool_resources(&grant.call)?;
                        let handle = json!({"handleId":notice.dialog_id,"toolCallId":grant.call,"state":"active",
                            "metadata":{"kind":"browser_dialog_pending","input":write,"grantId":grant.facts["grantId"],
                                "profileId":args["profileId"],"dispatchId":dispatch}});
                        let publication=self.store.register_conversation_handle(&mut self.run,&handle,&now())?;
                        self.factual_publication(publication)?;
                        // The only outstanding input is the final mouse release. Further
                        // admission requests on this old control port must fail closed.
                        drop(requests);
                        self.browser_dialog=Some(PendingBrowserDialog {
                            notice,write,profile:args["profileId"].as_str().unwrap_or_default().into(),
                            target_key:target_key.into(),grant:grant.clone(),args:args.clone(),original:None,
                            completion:tokio::spawn(future),
                        });
                        return Ok((EffectOutcome::failed("browser_dialog_pending"),None,false));
                    }
                }
                _=self.external.cancelled(),if stopped.is_none()=>{self.owned.cancel();stopped=Some(HostError("CANCELLED"));},
                _=tick.tick(),if stopped.is_none()=>{
                    self.check_background_shells();
                    if let Err(e)=self.validate_grant(grant,&args).and_then(|_| check_browser()){self.owned.cancel();stopped=Some(e);}
                    // A source fallback or slow policy read can take a full
                    // interval. Give pending admissions a chance to run before
                    // another periodic check becomes ready.
                    tick.reset();
                },
                request=requests.recv(),if !closed && !publishing_goal=>{
                    #[cfg(test)]
                    if let Some(probe) = &mut batch_probe {
                        probe.admission(request.as_ref());
                    }
                    tokio::task::yield_now().await;
                    let valid=self.validate_grant(grant,&args).and_then(|_| self.validate_pending_browser_grant()).and_then(|_| check_browser()).and_then(|_| self.admit_tool_resources(&grant.call));
                    if let Err(e)=valid {if stopped.is_none(){stopped=Some(e);}self.owned.cancel();}
                    match request {
                        None=>closed=true,
                        Some(AdmissionRequest::Check(reply))=>{let _=reply.send(valid);},
                        Some(AdmissionRequest::GoalPublication(reply))=>{
                            let valid = valid.and(if goal_writer { Ok(()) } else { Err(HostError("goal_publication_not_admitted")) });
                            let approved = valid.is_ok();
                            if reply.send(valid).is_ok() && approved {
                                publishing_goal = true;
                                if let Some(runner) = &mut self.runner {
                                    // The Goal Store holds its writer lock and has just obtained
                                    // the final grant check. Its plan and index are published in
                                    // sequence, so defer only Runner source reads until it returns.
                                    runner.publishing_goal = true;
                                }
                            }
                        },
                        Some(AdmissionRequest::ReadScope{path,reply})=>{
                            let result=match valid{Err(e)=>Err(e),Ok(())=>self.authorize_read(grant,&args,path,None).await};
                            if let Err(e)=result && e.0 != crate::read_scope::unavailable(&grant.capability) {if stopped.is_none(){stopped=Some(e);}self.owned.cancel();}let _=reply.send(result);
                        },
                        Some(AdmissionRequest::GitConfigSource{path,repository,reply})=>{
                            let result=match valid{Err(e)=>Err(e),Ok(())=>self.authorize_read(grant,&args,path,Some(&repository)).await};
                            if let Err(e)=result && e.0 != crate::read_scope::unavailable(&grant.capability) {if stopped.is_none(){stopped=Some(e);}self.owned.cancel();}let _=reply.send(result);
                        },
                        Some(AdmissionRequest::CommandStarting(reply))=>{
                            let result=if let Err(e)=valid{Err(e)}else if command{self.command_start(&grant.call).await}else{Err(HostError("native_process_owner_unknown"))};let _=reply.send(result);
                        },
                        Some(AdmissionRequest::CommandStarted{recorder,reply})=>{
                            // The real child is accountability even after withdrawal.
                            let result = if foreground {
                                self.foreground_shell_spawned(&grant.call, dispatch, recorder)
                            } else if command {
                                self.command_spawned(&grant.call, recorder)
                            } else {
                                Err(HostError("native_process_owner_unknown"))
                            };
                            let _=reply.send(result.and(valid));
                        },
                        Some(AdmissionRequest::ForegroundShellOpen{handle,cancel,driver,reply})=>{
                            let result = valid.and_then(|_| {
                                if !foreground { return Err(HostError("native_foreground_shell_unsupported")); }
                                self.foreground_shell_open(grant, dispatch, handle, cancel, driver)
                            });
                            let _=reply.send(result);
                        },
                        Some(AdmissionRequest::ForegroundShellBind{handle,reply})=>{
                            let result = valid.and_then(|_| {
                                if !foreground { return Err(HostError("native_foreground_shell_unsupported")); }
                                self.foreground_shell_bind(grant, dispatch, &handle)
                            });
                            let _=reply.send(result);
                        },
                        Some(AdmissionRequest::BackgroundShellStarted{observation,reply})=>{
                            let result = valid.and_then(|_| {
                                if !background { return Err(HostError("native_background_shell_unsupported")); }
                                let process = self.process(&grant.call)?;
                                self.verify_background_start(&process, &observation)?;
                                Ok(process.handle_id)
                            });
                            match result {
                                Ok(handle) => {
                                    if reply.send(Ok(())).is_ok() {
                                        self.track_background_shell(handle, grant.clone(), args, effect_cancel, future);
                                        return Ok((observation, None, true));
                                    }
                                    effect_cancel.cancel();
                                }
                                Err(error) => { let _ = reply.send(Err(error)); }
                            }
                        },
                        Some(AdmissionRequest::StopBackgroundShell{task_id,reply})=>{
                            let result = match valid {
                                Ok(()) if grant.capability == "local.shell.stop"
                                    && args["taskId"].as_str().map(str::trim) == Some(&task_id) =>
                                        self.stop_background_shell(&task_id, grant, &args).await,
                                Ok(()) => Err(HostError("shell_task_stop_invalid")),
                                Err(error) => Err(error),
                            };
                            let _ = reply.send(result);
                        },
                        Some(AdmissionRequest::Connection{handle,metadata,cancel,driver,reply})=>{
                            let result=valid.and_then(|_|self.connection(grant,handle,metadata,cancel,driver));let _=reply.send(result);
                        },
                        Some(AdmissionRequest::Child{handle,recorder,reply})=>{
                            let result=self.store.record_conversation_handle_child(&mut self.run,&handle,&recorder,&now()).map_err(Into::into).and_then(|r|self.factual_publication(r));
                            let _=reply.send(result.and(valid));
                        },
                    }
                },
                result=&mut future=>break result,
            }
        };
        if publishing_goal {
            if let Some(runner) = &mut self.runner {
                runner.publishing_goal = false;
            }
            if stopped.is_none() {
                let current = self.validate_grant(grant, &args);
                self.check_background_shells();
                if let Err(error) = current {
                    self.owned.cancel();
                    stopped = Some(error);
                }
            }
        }
        if outcome.ended {
            if let Some(handle) = primary {
                // A oneshot can wake before the completion guard's destructor.
                // Wait for the registry's real observation, never a timer proof.
                let mut ended = false;
                for _ in 0..100 {
                    let observations = self
                        .live
                        .handle_observations(&self.identity)
                        .map_err(|_| HostError("native_execution_stop_unproven"))?;
                    if observations
                        .iter()
                        .any(|(id, _, state)| id == &handle && *state == "ended")
                    {
                        ended = true;
                        break;
                    }
                    if observations
                        .iter()
                        .any(|(id, _, state)| id == &handle && *state == "unknown")
                    {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                if ended {
                    let receipt =
                        self.store
                            .end_conversation_handle(&mut self.run, &handle, &now())?;
                    if let Err(e) = self.factual_publication(receipt) {
                        stopped = stopped.or(Some(e));
                    }
                    self.live
                        .acknowledge_ended_handle(&self.identity, &handle)
                        .map_err(|_| HostError("native_execution_stop_unproven"))?;
                } else {
                    outcome.ended = false;
                    outcome.status = "failed";
                    outcome.error = Some("execution_outcome_unknown");
                }
            }
            if command
                && outcome.ended
                && let Err(e) = self.record_command_end(&grant.call, true)
            {
                stopped = stopped.or(Some(e));
            }
        }
        #[cfg(test)]
        if let Some(probe) = &mut batch_probe {
            probe.record_stop(stopped);
        }
        Ok((outcome, stopped, false))
    }
    pub(super) fn record_command_end(
        &mut self,
        call: &str,
        advance: bool,
    ) -> Result<(), HostError> {
        let mut process = self.process(call)?;
        process.state = Process::Ended;
        process.stop_observation = Some(NativeProcessStop::OwnedCompletion);
        let receipt = self
            .store
            .record_conversation_process(&mut self.run, &process, &now())?;
        if advance {
            self.factual_publication(receipt)?;
        }
        Ok(())
    }
    pub(super) fn process(&self, call: &str) -> Result<NativeOwnedProcess, HostError> {
        self.store
            .read_conversation_execution(&self.identity.conversation_id)?
            .ok_or(HostError("conversation_execution_changed"))?
            .pending_tools
            .into_iter()
            .find(|p| p.tool_call_id == call)
            .and_then(|p| p.native_process)
            .ok_or(HostError("native_process_owner_unknown"))
    }
    async fn command_start(&mut self, call: &str) -> Result<(), HostError> {
        let mut p = self.process(call)?;
        if p.state == Process::Running {
            let child = p
                .child
                .as_ref()
                .ok_or(HostError("native_process_invalid"))?;
            if !self
                .wait_owned(recorder::prove(child))
                .await?
                .allows_settlement()
                || !crate::providers::group_absent(child.pid)
            {
                return Err(HostError("native_process_still_running"));
            }
            p.state = Process::Ended;
            p.stop_observation = Some(NativeProcessStop::OwnedCompletion);
            let receipt = self
                .store
                .record_conversation_process(&mut self.run, &p, &now())?;
            self.publication(receipt)?;
        }
        if !matches!(p.state, Process::NotStarted | Process::Ended) || p.generation >= 64 {
            return Err(HostError("native_process_transition_invalid"));
        }
        p.generation += 1;
        p.state = Process::Starting;
        p.child = None;
        p.stop_observation = None;
        let receipt = self
            .store
            .record_conversation_process(&mut self.run, &p, &now())?;
        self.publication(receipt)
    }
    pub(super) fn observe_spawned_process(
        p: &mut NativeOwnedProcess,
        child: recorder::Recorder,
    ) -> Result<(), HostError> {
        if p.state != Process::Starting
            || !child.complete()
            || child.boot_id != p.owner.boot_id
            || child.host_id != p.owner.host_id
            || child.acquired_at != p.owner.acquired_at
        {
            return Err(HostError("native_process_recorder_invalid"));
        }
        crate::recorder::verify_spawned_process_group(child.pid, "native_process_invalid")?;
        p.child = Some(child);
        p.state = Process::Running;
        Ok(())
    }
    fn command_spawned(&mut self, call: &str, child: recorder::Recorder) -> Result<(), HostError> {
        let mut p = self.process(call)?;
        Self::observe_spawned_process(&mut p, child)?;
        let receipt = self
            .store
            .record_conversation_process(&mut self.run, &p, &now())?;
        self.factual_publication(receipt)
    }
    fn connection(
        &mut self,
        grant: &ToolGrant,
        handle: String,
        metadata: Value,
        cancel: CancellationToken,
        driver: crate::effect_admission::ConnectionDriver,
    ) -> Result<(), HostError> {
        let registry = McpRegistryStore::new(&self.home).read()?;
        let manifest = registry
            .inventory
            .manifests
            .iter()
            .find(|m| m["capabilityId"] == grant.capability)
            .ok_or(HostError("mcp_handle_invalid"))?;
        if !grant.capability.starts_with("local.mcp.")
            || metadata["schemaVersion"] != 1
            || metadata["role"] != "connection"
            || metadata["registryRevision"] != self.registry
            || registry.source_revision != self.registry
            || metadata["ownerRecorder"] != json!(self.run.owner())
            || metadata["transport"] != manifest["origin"]["transport"]
            || cancel.is_cancelled()
        {
            return Err(HostError("mcp_handle_invalid"));
        }
        let receipt=self.store.register_conversation_handle(&mut self.run,&json!({"handleId":handle,"toolCallId":grant.call,"state":"active","metadata":{"kind":"mcp_connection","nativeMcp":metadata}}),&now())?;
        self.publication(receipt)?;
        if self
            .live
            .track_handle(&self.identity, &handle, &grant.call, cancel, driver)
            .is_err()
        {
            let receipt = self
                .store
                .end_conversation_handle(&mut self.run, &handle, &now())?;
            self.publication(receipt)?;
            return Err(HostError("mcp_connection_owner_unavailable"));
        }
        Ok(())
    }
}
