use super::*;
pub(super) const ACTIONS: &[Action] = &[
    action("summary", false, ""),
    action("global-rules get", false, ""),
    action(
        "global-rules set",
        false,
        "content content-file expected-revision operation-id",
    ),
    action("templates list", false, "cursor limit"),
    action("templates get", true, ""),
    action(
        "templates set",
        true,
        "content content-file expected-revision operation-id",
    ),
    action("templates delete", true, "expected-revision operation-id"),
    Action {
        switches: "include-revoked",
        ..action("rules list", false, "bot cursor limit")
    },
    action(
        "rules update",
        true,
        "expected-revision rule rule-file operation-id",
    ),
    action("rules revoke", true, "expected-revision operation-id"),
];
impl WorkspaceCommand {
    pub(super) async fn vault(&self, client: &mut DaemonClient) -> Reply<Value> {
        let mut p = self.page()?;
        let method = match self.name.as_str() {
            "summary" => "vault.summary",
            "global-rules get" => "vault.global_rules.get",
            "global-rules set" => {
                p = json!({"operationId":self.operation(),"expectedRevision":self.need("expected-revision")?,"content":self.flags.body("content")?});
                "vault.global_rules.set"
            }
            "templates list" => "vault.templates.list",
            "templates get" => {
                p["templateId"] = json!(self.id);
                "vault.templates.get"
            }
            "templates set" => {
                p = json!({"title":self.id,"templateId":self.id,"expectedRevision":self.flag("expected-revision"),"operationId":self.operation(),"content":self.flags.body("content")?});
                "vault.templates.save"
            }
            "templates delete" => {
                p = json!({"templateId":self.id,"expectedRevision":self.need("expected-revision")?,"operationId":self.operation()});
                "vault.templates.delete"
            }
            "rules list" => {
                if let Some(bot) = self.flag("bot") {
                    p["botScope"] = json!({"kind":"bot","botId":bot});
                }
                p["includeRevoked"] = self.flag("include-revoked").is_some().into();
                "vault.rules.list"
            }
            "rules update" => {
                let mut rule: Value = serde_json::from_str(&self.flags.body("rule")?)
                    .map_err(|_| failure("INVALID_INPUT", "Expected a JSON rule draft."))?;
                if !rule.is_object() {
                    return Err(failure("INVALID_INPUT", "Expected a JSON rule draft."));
                }
                rule["id"] = json!(self.id);
                p = json!({"rule":rule,"expectedRevision":self.number("expected-revision")?,"operationId":self.operation()});
                "vault.rules.upsert"
            }
            "rules revoke" => {
                p = json!({"ruleId":self.id,"expectedRevision":self.number("expected-revision")?,"operationId":self.operation()});
                "vault.rules.revoke"
            }
            _ => unreachable!(),
        };
        request(client, method, p).await
    }
}
