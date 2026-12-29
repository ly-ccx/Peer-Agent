use super::*;
use crate::{
    protocol::RpcError,
    server::{RpcFuture, ServerContext, ready_rpc},
};
use serde_json::Value;
use std::sync::Arc;
impl ServerContext {
    pub(crate) fn dispatch_directory_rpc<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        cancel: peer_runtime::CancellationToken,
        deadline: std::time::Instant,
    ) -> RpcFuture<'a> {
        Box::pin(async move {
            match method {
                peer_contract::registry::PROVIDER_SELECT => {
                    classic_llm::handle_providers_set_default(self, params, &cancel, deadline).await
                }
                peer_contract::registry::CLASSIC_USAGE_SAVE_CHANNEL_BUDGET => {
                    classic_usage::handle_save_channel_budget(self, params, &cancel, deadline).await
                }
                "classic.llm.pricing.backfill" => {
                    if !params.as_object().is_some_and(|o| o.is_empty()) {
                        return Err(RpcError::invalid_params("INVALID_BACKFILL_REQUEST"));
                    }
                    classic_llm::handle_pricing_backfill(self, &cancel, deadline).await
                }
                _ => self.directory_rpc(method, params, &cancel, deadline).await,
            }
        })
    }
    #[inline(never)]
    pub(crate) fn dispatch_classic_chat_and_workbench_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            "classic.chat.send" => {
                self.input_prediction().preempt();
                Box::pin(classic::handle_send(self, params))
            }
            "classic.chat.start_task" => {
                self.input_prediction().preempt();
                Box::pin(classic::handle_start_task(self, params))
            }
            "classic.chat.abort" => ready_rpc(classic::handle_abort(self, params)),
            "classic.chat.reattach" => ready_rpc(classic::handle_reattach(self, params)),
            "classic.chat.listActive" => ready_rpc(classic::handle_list_active(self)),
            "classic.chat.compact" => Box::pin(classic::handle_compact(self, params)),
            "classic.chat.compaction.get" => {
                ready_rpc(classic::handle_compaction_get(self, params))
            }
            "classic.chat.context_restored" => {
                Box::pin(classic_conversations::handle_context_restored(self, params))
            }
            "task_overview.list" => ready_rpc(crate::task_overview_rpc::handle_list(self, params)),
            "task_overview.mark_read" => {
                Box::pin(crate::task_overview_rpc::handle_mark_read(self, params))
            }
            "diagnostics.prompt_snapshots.list" => {
                ready_rpc(crate::diagnostics_rpc::handle_snapshots_list(self, params))
            }
            "diagnostics.prompt_snapshots.get" => {
                ready_rpc(crate::diagnostics_rpc::handle_snapshots_get(self, params))
            }
            "diagnostics.prompt_context_epochs.list" => ready_rpc(
                crate::diagnostics_rpc::handle_context_epochs_list(self, params),
            ),
            "diagnostics.prompt_context_epochs.events" => ready_rpc(
                crate::diagnostics_rpc::handle_context_epochs_events(self, params),
            ),
            "diagnostics.prompt_context_epochs.chain" => ready_rpc(
                crate::diagnostics_rpc::handle_context_epochs_chain(self, params),
            ),
            "selection.quote" => ready_rpc(crate::selection_rpc::handle_quote(self, params)),
            "selection.create_child" => {
                Box::pin(crate::selection_rpc::handle_create_child(self, params))
            }
            "selection.list_children" => {
                ready_rpc(crate::selection_rpc::handle_list_children(self, params))
            }
            "selection.read_child" => {
                ready_rpc(crate::selection_rpc::handle_read_child(self, params))
            }
            "selection.save_draft" => {
                ready_rpc(crate::selection_rpc::handle_save_draft(self, params))
            }
            "notifications.set_foreground" => ready_rpc(
                crate::notifications_rpc::handle_set_foreground(self, params),
            ),
            "notifications.mark_read" => {
                ready_rpc(crate::notifications_rpc::handle_mark_read(self, params))
            }
            "notifications.evaluate" => {
                Box::pin(crate::notifications_rpc::handle_evaluate(self, params))
            }
            "conversation.browser_partition" => ready_rpc(
                classic_conversations::handle_browser_partition(self, params),
            ),
            "classic.permission.decide" => {
                ready_rpc(classic::handle_permission_decide(self, params))
            }
            "classic.access.set" => ready_rpc(classic::handle_access_set(self, params)),
            "classic.goal.start" => Box::pin(classic_goal::handle_start(self, params)),
            "classic.goal.resume" => Box::pin(classic_goal::handle_resume(self, params)),
            "classic.goal.pause" => Box::pin(classic_goal::handle_pause(self, params)),
            "classic.goal.clear" => Box::pin(classic_goal::handle_clear(self, params)),
            "classic.goal.getState" => ready_rpc(classic_goal::handle_get_state(self, params)),
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }

    #[inline(never)]
    pub(crate) fn dispatch_classic_conversations_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            peer_contract::registry::CLASSIC_CONVERSATIONS_LIST => {
                ready_rpc(classic_conversations::handle_list(self, params))
            }
            "classic.conversations.search" => {
                ready_rpc(classic_conversations::handle_search(self, params))
            }
            "classic.conversations.create" => {
                Box::pin(classic_conversations::handle_create(self, params))
            }
            "classic.conversations.get" => {
                ready_rpc(classic_conversations::handle_get(self, params))
            }
            "classic.conversations.updateTitle" => {
                Box::pin(classic_conversations::handle_update_title(self, params))
            }
            "classic.conversations.updateMode" => {
                Box::pin(classic_conversations::handle_update_mode(self, params))
            }
            "classic.conversations.updateFastMode" => {
                Box::pin(classic_conversations::handle_update_fast_mode(self, params))
            }
            "classic.conversations.updatePreferredExecutionIsolation" => Box::pin(
                classic_conversations::handle_update_preferred_execution_isolation(self, params),
            ),
            "classic.conversations.updateModelEffort" => Box::pin(
                classic_conversations::handle_update_model_effort(self, params),
            ),
            "classic.conversations.appendMessage" => {
                Box::pin(classic_conversations::handle_append_message(self, params))
            }
            "classic.conversations.updateLastMessage" => Box::pin(
                classic_conversations::handle_update_last_message(self, params),
            ),
            "classic.conversations.replaceMessages" => {
                Box::pin(classic_conversations::handle_replace_messages(self, params))
            }
            "classic.conversations.archive" => {
                Box::pin(classic_conversations::handle_archive(self, params))
            }
            "classic.conversations.restore" => {
                Box::pin(classic_conversations::handle_restore(self, params))
            }
            "classic.conversations.pin" => {
                Box::pin(classic_conversations::handle_pin(self, params))
            }
            "classic.conversations.unpin" => {
                Box::pin(classic_conversations::handle_unpin(self, params))
            }
            "classic.conversations.reorderPinned" => {
                Box::pin(classic_conversations::handle_reorder_pinned(self, params))
            }
            "classic.conversations.autoArchive" => {
                Box::pin(classic_conversations::handle_auto_archive(self, params))
            }
            "classic.conversations.delete" => {
                Box::pin(classic_conversations::handle_delete(self, params))
            }
            "classic.conversations.addUsage" => {
                Box::pin(classic_conversations::handle_add_usage(self, params))
            }
            "classic.conversations.markRead" => {
                Box::pin(classic_conversations::handle_mark_read(self, params))
            }
            "classic.conversations.set_active" => {
                Box::pin(classic_conversations::handle_set_active(self, params))
            }
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }

    #[inline(never)]
    pub(crate) fn dispatch_classic_skills_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            peer_contract::registry::CLASSIC_SKILLS_LIST | "classic.skills.refresh" => {
                ready_rpc(classic_skills::handle_list(self, params))
            }
            "classic.skills.getDetail" | "classic.skills.get_detail" => {
                ready_rpc(classic_skills::handle_get_detail(self, params))
            }
            "classic.skills.saveFromPrompt" | "classic.skills.save_from_prompt" => {
                ready_rpc(classic_skills::handle_save_from_prompt(self, params))
            }
            peer_contract::registry::CLASSIC_SKILLS_ENABLE => {
                ready_rpc(classic_skills::handle_set_enabled(self, params, true))
            }
            peer_contract::registry::CLASSIC_SKILLS_DISABLE => {
                ready_rpc(classic_skills::handle_set_enabled(self, params, false))
            }
            "classic.skills.listAvailable" | "classic.skills.list_available" => {
                ready_rpc(classic_skills::handle_list_available(self, params))
            }
            "classic.skills.link" => ready_rpc(classic_skills::handle_link(self, params)),
            "classic.skills.unlink" => ready_rpc(classic_skills::handle_unlink(self, params)),
            "classic.skills.uninstall" => ready_rpc(classic_skills::handle_uninstall(self, params)),
            "classic.skills.install_targets" => {
                Box::pin(classic_skills::handle_install_targets(self, params))
            }
            "classic.skills.upload_zip" => {
                Box::pin(classic_skills::handle_upload_zip(self, params))
            }
            "classic.skills.marketplace_list" => {
                Box::pin(classic_skills::handle_marketplace_list(self, params))
            }
            "classic.skills.marketplace_detail" => {
                Box::pin(classic_skills::handle_marketplace_detail(self, params))
            }
            "classic.skills.marketplace_install" => {
                Box::pin(classic_skills::handle_marketplace_install(self, params))
            }
            peer_contract::registry::CLASSIC_SKILLS_SKILLHUB_QUERY => {
                Box::pin(classic_skills::handle_skillhub_query(self, params))
            }
            "classic.skills.skillhub_detail" => {
                Box::pin(classic_skills::handle_skillhub_detail(params))
            }
            "classic.skills.skillhub_status" => {
                ready_rpc(classic_skills::handle_skillhub_status(self))
            }
            "classic.skills.skillhub_sync" => ready_rpc(classic_skills::handle_skillhub_sync(self)),
            peer_contract::registry::CLASSIC_SKILLS_SKILLHUB_INSTALL => {
                Box::pin(classic_skills::handle_skillhub_install(self, params))
            }
            "classic.skills.skillhub_categories" => {
                Box::pin(classic_skills::handle_skillhub_categories(params))
            }
            peer_contract::registry::CLASSIC_SKILLS_QODER_QUERY => {
                Box::pin(classic_skills::handle_qoder_query(params))
            }
            "classic.skills.qoder_detail" => Box::pin(classic_skills::handle_qoder_detail(params)),
            peer_contract::registry::CLASSIC_SKILLS_QODER_INSTALL => {
                Box::pin(classic_skills::handle_qoder_install(self, params))
            }
            "classic.skills.qoder_taxonomies" => {
                Box::pin(classic_skills::handle_qoder_taxonomies(params))
            }
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }

    #[inline(never)]
    pub(crate) fn dispatch_classic_mcp_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            peer_contract::registry::CLASSIC_MCP_LIST_INSTALLED | "classic.mcp.list_installed" => {
                ready_rpc(classic_mcp::handle_list_installed(self))
            }
            peer_contract::registry::CLASSIC_MCP_LIST_CAPABILITIES
            | "classic.mcp.list_capabilities" => {
                ready_rpc(classic_mcp::handle_list_capabilities(self))
            }
            "classic.mcp.listCredentials" | "classic.mcp.list_credentials" => {
                ready_rpc(classic_mcp::handle_list_credentials(self))
            }
            "classic.mcp.putCredential" | "classic.mcp.credential_put" => {
                Box::pin(classic_mcp::handle_put_credential(self, params))
            }
            "classic.mcp.deleteCredential" | "classic.mcp.credential_delete" => {
                Box::pin(classic_mcp::handle_delete_credential(self, params))
            }
            "classic.mcp.upsertServer" | "classic.mcp.upsert_server" | "classic.mcp.install" => {
                ready_rpc(classic_mcp::handle_upsert_server(self, params))
            }
            "classic.mcp.uninstall" => Box::pin(classic_mcp::handle_uninstall(self, params)),
            peer_contract::registry::CLASSIC_MCP_SET_ENABLED | "classic.mcp.set_enabled" => {
                ready_rpc(classic_mcp::handle_set_enabled(self, params))
            }
            "classic.mcp.setToolVisibility" | "classic.mcp.set_tool_visibility" => {
                ready_rpc(classic_mcp::handle_set_tool_visibility(self, params))
            }
            "classic.mcp.testConnection" | "classic.mcp.test_connection" => {
                Box::pin(classic_mcp::handle_test_connection(self, params))
            }
            peer_contract::registry::CLASSIC_MCP_REFRESH_MANIFEST
            | "classic.mcp.refresh_manifest" => {
                Box::pin(classic_mcp::handle_refresh_manifest(self, params))
            }
            peer_contract::registry::CLASSIC_MCP_CONNECT_AND_REGISTER
            | "classic.mcp.connect_and_register" => {
                Box::pin(classic_mcp::handle_connect_and_register(self, params))
            }
            "classic.mcp.readResource" | "classic.mcp.read_resource" => {
                Box::pin(classic_mcp::handle_read_resource(self, params))
            }
            "classic.mcp.getPrompt" | "classic.mcp.get_prompt" => {
                Box::pin(classic_mcp::handle_get_prompt(self, params))
            }
            peer_contract::registry::CLASSIC_MCP_OAUTH_START
            | "classic.mcp.oauth_start"
            | "classic.mcp.startOAuth" => Box::pin(classic_mcp::handle_oauth_start(self, params)),
            peer_contract::registry::CLASSIC_MCP_OAUTH_FINISH
            | "classic.mcp.oauth_finish"
            | "classic.mcp.finishOAuth" => Box::pin(classic_mcp::handle_oauth_finish(self, params)),
            peer_contract::registry::CLASSIC_MCP_OAUTH_CANCEL
            | "classic.mcp.oauth_cancel"
            | "classic.mcp.cancelOAuth" => Box::pin(classic_mcp::handle_oauth_cancel(self, params)),
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }

    #[inline(never)]
    pub(crate) fn dispatch_classic_llm_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            "classic.llm.subscriptionModels" => {
                Box::pin(classic_llm::handle_subscription_models(self, params))
            }
            peer_contract::registry::CLASSIC_LLM_CATALOG => {
                ready_rpc(classic_llm::handle_catalog(self))
            }
            peer_contract::registry::CLASSIC_LLM_LOCAL_PROBE => {
                Box::pin(classic_llm::handle_local_probe(self))
            }
            "classic.llm.complete" => Box::pin(classic_llm::handle_complete(self, params)),
            "classic.llm.quota" => Box::pin(classic_llm::handle_quota(self, params)),
            "classic.llm.channels.list" => ready_rpc(classic_llm::handle_channels_list()),
            "classic.llm.service_templates.list" => {
                ready_rpc(classic_llm::handle_service_templates_list())
            }
            peer_contract::registry::CLASSIC_LLM_PROVIDERS_LIST => {
                ready_rpc(classic_llm::handle_providers_list(self))
            }
            peer_contract::registry::CLASSIC_LLM_PROVIDERS_GROUPS => {
                ready_rpc(classic_llm::handle_providers_groups(self))
            }
            peer_contract::registry::CLASSIC_LLM_PROVIDERS_ADD
            | peer_contract::registry::CLASSIC_LLM_PROVIDERS_UPDATE
            | peer_contract::registry::CLASSIC_LLM_PROVIDERS_ADD_MODEL
            | peer_contract::registry::CLASSIC_LLM_PROVIDERS_REMOVE
            | peer_contract::registry::CLASSIC_LLM_PROVIDERS_REMOVE_GROUP
            | "classic.llm.providers.duplicate"
            | "classic.llm.providers.duplicate_model"
            | peer_contract::registry::PROVIDER_APPLY => {
                ready_rpc(Err(RpcError::invalid_request("CONDITIONAL_EDIT_REQUIRED")))
            }
            peer_contract::registry::PROVIDER_DIRECTORY_READ => {
                Box::pin(classic_llm::handle_directory(self))
            }
            peer_contract::registry::CLASSIC_LLM_PROVIDERS_SET_DEFAULT => {
                ready_rpc(Err(RpcError::invalid_request("CONDITIONAL_EDIT_REQUIRED")))
            }
            peer_contract::registry::CLASSIC_LLM_PROVIDERS_TEST => {
                Box::pin(classic_llm::handle_providers_test(self, params))
            }
            peer_contract::registry::CLASSIC_LLM_MODELS_LIST => {
                Box::pin(classic_llm::handle_models_list(self, params))
            }
            "classic.llm.models.fetch" => Box::pin(classic_llm::handle_models_fetch(self, params)),
            "classic.llm.account_usage" => {
                Box::pin(classic_llm::handle_account_usage(self, params))
            }
            peer_contract::registry::CLASSIC_LLM_OAUTH_START => {
                Box::pin(classic_llm::handle_oauth_start(self, params))
            }
            peer_contract::registry::CLASSIC_LLM_OAUTH_CANCEL => {
                Box::pin(classic_llm::handle_oauth_cancel(self, params))
            }
            peer_contract::registry::CLASSIC_LLM_OAUTH_PENDING => {
                ready_rpc(classic_llm::handle_oauth_pending(self))
            }
            "classic.llm.infer" => Box::pin(classic_llm::handle_infer(self, params)),
            "classic.llm.countTokens" => Box::pin(classic_llm::handle_count_tokens(self, params)),
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }

    pub(crate) fn dispatch_classic_usage_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            peer_contract::registry::CLASSIC_USAGE_STATS => {
                Box::pin(classic_usage::handle_stats(self, params))
            }
            peer_contract::registry::CLASSIC_USAGE_DAILY => {
                Box::pin(classic_usage::handle_daily(self, params))
            }
            "classic.usage.day" => Box::pin(classic_usage::handle_day(self, params)),
            peer_contract::registry::CLASSIC_USAGE_CHANNEL_BUDGET => {
                Box::pin(classic_usage::handle_channel_budget(self, params))
            }
            "classic.usage.cacheHitRate" => Box::pin(classic_usage::handle_cache_hit_rate(self)),
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }
}
