use super::*;

pub(super) const ACTIONS: &[Action] = &[
    action("status", false, "workspace conversation-id"),
    action("sessions", false, "workspace conversation-id"),
    action("profiles", false, "workspace conversation-id"),
    action("create-profile", false, "workspace conversation-id name"),
    action("select-profile", true, "workspace conversation-id"),
    action("delete-profile", true, "workspace conversation-id"),
    action("discover", false, "workspace conversation-id endpoint-file"),
    action(
        "attach",
        true,
        "workspace conversation-id target-id ttl-seconds",
    ),
    action("detach", true, "workspace conversation-id"),
    action("revoke", true, "workspace conversation-id"),
];
impl WorkspaceCommand {
    pub(super) async fn browser(&self, home: &Path, client: &mut DaemonClient) -> Reply<Value> {
        let ws = workspace(home, self.flag("workspace"))?;
        let conversation = match self.flag("conversation-id") {
            Some(id) => id.to_owned(),
            None => peer_project_agent::BotProfileStore::new(home)
                .read(&ws)
                .and_then(|p| p.agent_conversation_id)
                .ok_or_else(|| failure("SCOPE_DENIED", "Select a bound Bot conversation."))?,
        };
        let mut params = json!({"workspaceId":ws,"conversationId":conversation,"action":self.name.replace('-', "_")});
        match self.name.as_str() {
            "create-profile" => params["name"] = self.need("name")?.into(),
            "select-profile" | "delete-profile" => params["profileId"] = json!(self.id),
            "discover" => params["endpointFile"] = self.need("endpoint-file")?.into(),
            "attach" => {
                params["instanceId"] = json!(self.id);
                params["targetId"] = self.need("target-id")?.into();
                params["ttlSeconds"] = self.number("ttl-seconds")?.into();
            }
            "detach" | "revoke" => params["selectionId"] = json!(self.id),
            _ => (),
        }
        request(client, "browser.control", params).await
    }
}
