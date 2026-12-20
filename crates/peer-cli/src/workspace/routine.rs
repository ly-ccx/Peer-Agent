use super::*;
const DEFINITION: &str = "name target-kind target-id cron timezone interval-seconds prompt prompt-file output-mode page-id misfire operation-id";
pub(super) const ACTIONS: &[Action] = &[
    action("list", false, "cursor limit"),
    action("create", false, DEFINITION),
    action(
        "update",
        true,
        "expected-revision name target-kind target-id cron timezone interval-seconds prompt prompt-file output-mode page-id misfire operation-id",
    ),
    action("toggle", true, "expected-revision enabled operation-id"),
    action("run-now", true, "expected-revision retry-of operation-id"),
    action("runs", true, "cursor limit"),
    action("delete", true, "expected-revision operation-id"),
    Action {
        switches: "confirmed",
        ..action("cutover-legacy", false, "mode")
    },
];
impl WorkspaceCommand {
    fn definition(&self, create: bool) -> Reply<Value> {
        let mut d = if create {
            json!({"enabled":true,"outputMode":"chat_only","misfirePolicy":"skip_to_next"})
        } else {
            json!({})
        };
        self.copy(
            &mut d,
            &[
                ("name", "name"),
                ("target-id", "targetId"),
                ("page-id", "targetPageId"),
            ],
        );
        if create || self.flag("prompt").is_some() || self.flag("prompt-file").is_some() {
            d["prompt"] = self.flags.body("prompt")?.into();
        }
        if let Some(kind) = self.flag("target-kind") {
            d["targetKind"] = match kind {
                "bot" => "bot",
                "group" => "group_chat",
                _ => return Err(failure("INVALID_INPUT", "Expected bot or group.")),
            }
            .into();
        }
        if let Some(mode) = self.flag("output-mode") {
            d["outputMode"] = match mode {
                "chat" => "chat_only",
                "page" => "update_page",
                _ => return Err(failure("INVALID_INPUT", "Expected chat or page output.")),
            }
            .into();
        }
        if let Some(mode) = self.flag("misfire") {
            d["misfirePolicy"] = match mode {
                "skip" => "skip_to_next",
                "coalesce" => "run_once_coalesced",
                _ => return Err(failure("INVALID_INPUT", "Expected skip or coalesce.")),
            }
            .into();
        }
        match (
            self.flag("cron"),
            self.flag("timezone"),
            self.flag("interval-seconds"),
        ) {
            (Some(expr), Some(tz), None) => {
                d["trigger"] = json!({"kind":"cron","timezone":tz,"expression":expr})
            }
            (None, None, Some(_)) => {
                d["trigger"] =
                    json!({"kind":"interval_secs","seconds":self.number("interval-seconds")?})
            }
            (None, None, None) if !create => (),
            _ => {
                return Err(failure(
                    "INVALID_INPUT",
                    "Choose --cron with --timezone or --interval-seconds.",
                ));
            }
        }
        Ok(d)
    }
    pub(super) async fn routine(&self, client: &mut DaemonClient) -> Reply<Value> {
        let mut p = self.page()?;
        if let Some(id) = &self.id {
            p["routineId"] = id.clone().into();
        }
        if matches!(
            self.name.as_str(),
            "create" | "update" | "run-now" | "delete" | "toggle"
        ) {
            p["operationId"] = self.operation().into();
            if self.id.is_some() {
                p["expectedRevision"] = self.number("expected-revision")?.into();
            }
        }
        let method = match self.name.as_str() {
            "list" => "routine.list",
            "runs" => "routine.runs",
            "create" => {
                p["definition"] = self.definition(true)?;
                "routine.create"
            }
            "update" => {
                p["patch"] = self.definition(false)?;
                "routine.update"
            }
            "run-now" => {
                self.copy(&mut p, &[("retry-of", "retryOf")]);
                "routine.run_now"
            }
            "toggle" => {
                p["enabled"] = self.boolean("enabled")?.into();
                "routine.toggle"
            }
            "delete" => {
                p["confirmed"] = true.into();
                "routine.delete"
            }
            "cutover-legacy" => {
                p = json!({"confirmed":true,"mode":"offline"});
                "routine.cutover_legacy"
            }
            _ => unreachable!(),
        };
        let mut receipt = request(client, method, p).await?;
        if method == "routine.runs"
            && let Some(runs) = receipt["items"].as_array_mut()
        {
            for run in runs {
                run["runId"] = run["id"].clone();
            }
        }
        Ok(receipt)
    }
}
