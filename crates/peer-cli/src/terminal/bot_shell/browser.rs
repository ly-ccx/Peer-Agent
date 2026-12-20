//! Explicit daemon turns are kept separate from the ordinary local composer path.
use super::*;
use crate::workspace_rpc::{connect, failure, request};
use serde_json::json;

impl BotShellState<'_> {
    pub(super) async fn browser_command(&mut self, command: &str) {
        let Some(workspace) = self.active_workspace_id.clone() else {
            return;
        };
        let Some(conversation) = self
            .host
            .profiles()
            .read(&workspace)
            .and_then(|p| p.agent_conversation_id)
        else {
            return;
        };
        if command == "/browser" {
            self.composer.accepted();
            self.directory
                .open(
                    workspace::Location::Browser(workspace, conversation),
                    &self.home,
                    &self.bots,
                )
                .await;
            return;
        }
        let Some((id, body)) = command
            .strip_prefix("/browser run ")
            .and_then(|s| s.trim().split_once(char::is_whitespace))
        else {
            self.notice = Some("/browser run <selection-id> <request>".into());
            return;
        };
        if uuid::Uuid::parse_str(id).is_err() || body.trim().is_empty() {
            self.notice = Some("Select a live attachment and enter a request.".into());
            return;
        }
        let result = self
            .submit_browser_turn(&workspace, &conversation, id, body)
            .await;
        match result {
            Ok(host) => {
                self.composer.accepted();
                self.clear_persisted_draft();
                self.notice = Some(host);
                self.directory
                    .open(
                        workspace::Location::Browser(workspace, conversation),
                        &self.home,
                        &self.bots,
                    )
                    .await;
            }
            Err(error) => {
                self.notice = Some(format!(
                    "{} · {} · /browser",
                    error["code"], error["message"]
                ))
            }
        }
    }

    pub(super) fn local_browser_handoff_ready(&mut self, workspace: &str) -> bool {
        if !self.browser_lease_handoffs.contains(workspace) {
            return true;
        }
        if self.host.holds_lease(workspace) {
            self.browser_lease_handoffs.remove(workspace);
            return true;
        }
        self.notice = Some(if self.prefs.locale.is_zh() {
            "守护进程持有当前工作区。请在 /browser 中完成或取消该回合，再用 /takeover 将普通对话交回本终端。"
        } else {
            "The daemon owns this workspace. Finish or cancel its turn in /browser, then use /takeover to return ordinary chat to this terminal."
        }.into());
        false
    }

    async fn submit_browser_turn(
        &mut self,
        workspace: &str,
        conversation: &str,
        id: &str,
        body: &str,
    ) -> crate::workspace_rpc::Reply<String> {
        let mut client = connect(&self.home).await?;
        let scope = json!({"workspaceId": workspace});
        let status = request(
            &mut client,
            "browser.control",
            json!({"workspaceId": workspace, "conversationId": conversation, "action": "status"}),
        )
        .await?;
        let selected = status["selections"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| {
                s["selectionId"] == id
                    && s["details"]["targetKind"] == "explicit_attach"
                    && s["turnId"].is_null()
            })
            .ok_or_else(|| {
                failure(
                    "BROWSER_ATTACH_SELECTION_EXPIRED",
                    "Select a tab in the daemon again.",
                )
            })?;
        let local_busy = self.foreground_ticks().any(|t| t.workspace_id == workspace)
            || self
                .active_workers
                .values()
                .any(|w| w.workspace_id == workspace)
            || self.host.has_pending_work(workspace);
        if local_busy {
            return Err(failure(
                "WORKSPACE_BUSY",
                "Finish the current local turn first.",
            ));
        }
        let host = request(&mut client, "project.bot.hostStatus", scope.clone()).await?;
        if host["enabled"] != true {
            return Err(failure(
                "DAEMON_NOT_EXECUTION_HOST",
                "Enable the Project Bot host in Desktop before submitting this selection.",
            ));
        }
        if self.host.holds_lease(workspace) {
            self.host
                .release_lease(workspace)
                .map_err(|e| failure(e.code, "The local host could not release this workspace."))?;
            self.browser_lease_handoffs.insert(workspace.to_owned());
        }
        let lease = request(&mut client, "project.bot.takeoverHost", scope).await?;
        if lease["alreadyHost"] != true && lease["acquired"] != true {
            return Err(failure(
                "DAEMON_NOT_EXECUTION_HOST",
                "Check the workspace host before submitting again.",
            ));
        }
        let details = &selected["details"];
        let binding = peer_protocol::browser::BrowserTurnSelection {
            selection_id: id.to_owned(),
            conversation_id: conversation.to_owned(),
            connection_generation: details["connectionGeneration"].as_u64().ok_or_else(|| {
                failure(
                    "BROWSER_ATTACH_SELECTION_EXPIRED",
                    "Select a tab in the daemon again.",
                )
            })?,
        };
        let text = format!(
            "{}\n\nBrowser target: explicit_attach. Selection ID: {id}.",
            body.trim()
        );
        request(
            &mut client,
            "project.bot.submitInput",
            json!({
                "workspaceId": workspace, "surface": "tui", "text": text,
                "inputId": peer_protocol::browser::attach_input_id(id),
                "browserSelection": binding
            }),
        )
        .await?;
        Ok(format!(
            "Daemon · {} · {}",
            details["origin"], details["targetId"]
        ))
    }
}
