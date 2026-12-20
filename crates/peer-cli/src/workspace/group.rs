use super::*;

pub(super) const ACTIONS: &[Action] = &[
    action("list", false, "cursor limit"),
    Action {
        repeated: "member",
        ..action("create", false, "name member coordinator operation-id")
    },
    action("get", true, ""),
    Action {
        repeated: "add-member remove-member",
        ..action(
            "update",
            true,
            "expected-revision name add-member remove-member coordinator operation-id",
        )
    },
    action("archive", true, "expected-revision operation-id"),
    action("window", true, "before-cursor after-seq limit"),
    Action {
        repeated: "mention",
        switches: "cancel-pending",
        ..action(
            "send",
            true,
            "text text-file mention on-busy correct-turn correct-approval answer-turn answer-question input-id",
        )
    },
    action("cancel", true, "turn-id scope"),
    action("new-conversation", true, "operation-id expected-revision"),
];

impl WorkspaceCommand {
    pub(super) async fn group(&self, client: &mut DaemonClient, input: &str) -> Reply<Value> {
        let mut p = self.page()?;
        if let Some(id) = &self.id {
            p["groupChatId"] = id.clone().into();
        }
        let method = match self.name.as_str() {
            "list" => "group.chat.list",
            "get" => "group.chat.get",
            "create" => {
                p["operationId"] = self.operation().into();
                p["title"] = self.need("name")?.into();
                p["memberBotIds"] = json!(self.flags.values("member").collect::<Vec<_>>());
                self.copy(&mut p, &[("coordinator", "coordinatorBotId")]);
                "group.chat.create"
            }
            "update" => {
                let mut patch = json!({});
                self.copy(
                    &mut patch,
                    &[("name", "title"), ("coordinator", "coordinatorBotId")],
                );
                if self.flag("add-member").is_some() || self.flag("remove-member").is_some() {
                    let view = request(client, "group.chat.get", p.clone()).await?;
                    let mut ids: Vec<String> =
                        serde_json::from_value(view["meta"]["memberBotIds"].clone())
                            .map_err(|_| failure("INVALID_REPLY", "Missing group roster."))?;
                    ids.retain(|id| {
                        !self
                            .flags
                            .values("remove-member")
                            .any(|remove| id == remove)
                    });
                    for id in self.flags.values("add-member") {
                        if !ids.iter().any(|s| s == id) {
                            ids.push(id.to_owned());
                        }
                    }
                    patch["memberBotIds"] = json!(ids);
                }
                if patch == json!({}) {
                    return Err(failure("INVALID_INPUT", "Specify a group change."));
                }
                p["patch"] = patch;
                p["expectedRevision"] = self.number("expected-revision")?.into();
                p["operationId"] = self.operation().into();
                "group.chat.update"
            }
            "archive" => {
                p["expectedRevision"] = self.number("expected-revision")?.into();
                p["operationId"] = self.operation().into();
                "group.chat.archive"
            }
            "new-conversation" => {
                if self.flag("expected-revision").is_some() {
                    p["expectedRevision"] = self.number("expected-revision")?.into();
                }
                p["operationId"] = self.operation().into();
                "group.chat.newConversation"
            }
            "window" => {
                if self.flag("before-cursor").is_some() && self.flag("after-seq").is_some() {
                    return Err(failure("INVALID_INPUT", "Choose one window direction."));
                }
                self.copy(&mut p, &[("before-cursor", "beforeCursor")]);
                if self.flag("after-seq").is_some() {
                    p["afterSeq"] = self.number("after-seq")?.into();
                }
                "group.chat.window"
            }
            "cancel" => {
                p["turnId"] = self.need("turn-id")?.into();
                p["scope"] = self.flag("scope").unwrap_or("turn").into();
                "group.chat.cancel"
            }
            "send" => {
                p["text"] = self.flags.body("text")?.into();
                p["operationId"] = input.into();
                p["inputId"] = input.into();
                self.copy(&mut p, &[("on-busy", "onBusy")]);
                let mut mentions = Vec::new();
                for item in self.flags.values("mention") {
                    let invalid = || {
                        failure(
                            "INVALID_INPUT",
                            "Mention must be BOT_ID:START:END in UTF-16 units.",
                        )
                    };
                    let (prefix, end) = item.rsplit_once(':').ok_or_else(invalid)?;
                    let (bot, start) = prefix.rsplit_once(':').ok_or_else(invalid)?;
                    mentions.push(json!({"botId":bot,"start":start.parse::<usize>().map_err(|_|invalid())?,"end":end.parse::<usize>().map_err(|_|invalid())?}));
                }
                p["mentions"] = mentions.into();
                if ["correct-turn", "correct-approval", "cancel-pending"]
                    .iter()
                    .any(|f| self.flag(f).is_some())
                {
                    p["correction"] = json!({"turnId":self.need("correct-turn")?,"approvalId":self.need("correct-approval")?,"cancelPending":self.flag("cancel-pending").is_some()});
                }
                if self.flag("answer-turn").is_some() || self.flag("answer-question").is_some() {
                    p["answerTo"] = json!({"turnId":self.need("answer-turn")?,"questionId":self.need("answer-question")?});
                }
                "group.chat.send"
            }
            _ => unreachable!(),
        };
        request(client, method, p).await
    }
}
