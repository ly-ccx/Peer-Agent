use super::*;
pub(super) const ACTIONS: &[Action] = &[
    Action {
        switches: "pinned",
        ..action("list", false, "kind query cursor limit")
    },
    action("get", true, "revision"),
    Action {
        switches: "pinned",
        ..action(
            "create",
            false,
            "title format content content-file workspace operation-id",
        )
    },
    action(
        "update",
        true,
        "expected-revision title content content-file restore-revision operation-id",
    ),
    action("revisions", true, "cursor limit"),
    action(
        "pin",
        true,
        "expected-revision pinned group-id operation-id",
    ),
    action("archive", true, "expected-revision operation-id"),
];
impl WorkspaceCommand {
    pub(super) async fn pages(&self, client: &mut DaemonClient, home: &Path) -> Reply<Value> {
        let mut p = self.page()?;
        if let Some(id) = &self.id {
            p["pageId"] = id.clone().into();
        }
        if matches!(self.name.as_str(), "create" | "update" | "pin" | "archive") {
            p["operationId"] = self.operation().into();
            if self.id.is_some() {
                p["expectedRevision"] = self.number("expected-revision")?.into();
            }
        }
        let method = match self.name.as_str() {
            "list" => {
                match self.flag("kind").unwrap_or("all") {
                    "all" => (),
                    "matter" => p["kind"] = "matter_dossier".into(),
                    "doc" | "canvas" => p["kind"] = "document".into(),
                    _ => {
                        return Err(failure(
                            "INVALID_INPUT",
                            "Expected all, matter, doc or canvas.",
                        ));
                    }
                }
                self.copy(&mut p, &[("query", "query")]);
                if self.flag("pinned").is_some() {
                    p["pinned"] = true.into();
                }
                "page.list"
            }
            "get" => {
                if self.flag("revision").is_some() {
                    p["revision"] = self.number("revision")?.into();
                }
                "page.get"
            }
            "revisions" => "page.revisions",
            "create" => {
                p["title"] = self.need("title")?.into();
                p["format"] = match self.need("format")? {
                    "html" => "html_canvas",
                    "markdown" => "markdown",
                    _ => {
                        return Err(failure(
                            "UNSUPPORTED_PAGE_FORMAT",
                            "Page format must be markdown or html.",
                        ));
                    }
                }
                .into();
                p["content"] = self.flags.body("content")?.into();
                p["ownerBotId"] = workspace(home, self.flag("workspace"))?.into();
                "page.create"
            }
            "update" => {
                let mut patch = json!({});
                self.copy(&mut patch, &[("title", "title")]);
                if self.flag("content").is_some() || self.flag("content-file").is_some() {
                    patch["content"] = self.flags.body("content")?.into();
                }
                if self.flag("restore-revision").is_some() {
                    if patch != json!({}) {
                        return Err(failure(
                            "INVALID_INPUT",
                            "Restore one revision or submit edits.",
                        ));
                    }
                    p["restoreRevision"] = self.number("restore-revision")?.into();
                } else {
                    p["patch"] = patch;
                }
                "page.update"
            }
            "pin" => {
                self.copy(&mut p, &[("group-id", "groupChatId")]);
                p["pinned"] = self.boolean("pinned")?.into();
                "page.pin"
            }
            "archive" => "page.archive",
            _ => unreachable!(),
        };
        if method == "page.list"
            && let Some(kind @ ("doc" | "canvas")) = self.flag("kind")
        {
            return list_format(client, p, kind).await;
        }
        let op = p["operationId"].clone();
        let mut result = request(client, method, p).await.map_err(|mut error| {
            if error["code"] == "USE_MATTER_RPC" {
                error["hint"] = "Use peer matter show with the returned matterRef.".into();
            }
            error
        })?;
        if self.name == "create" && self.flag("pinned").is_some() {
            let pin = json!({"pageId":result["record"]["id"],"pinned":true,"operationId":format!("{}-pin",op.as_str().unwrap_or_default()),"expectedRevision":0});
            match request(client, "page.pin", pin).await {
                Ok(receipt) => result["pinReceipt"] = receipt,
                Err(mut err) => {
                    err["created"] = result;
                    err["operationId"] = op;
                    return Err(err);
                }
            }
        }
        Ok(result)
    }
}

async fn list_format(client: &mut DaemonClient, mut params: Value, kind: &str) -> Reply<Value> {
    let format = if kind == "canvas" {
        "html_canvas"
    } else {
        "markdown"
    };
    let limit = params["limit"].as_u64().unwrap_or(30).clamp(1, 100) as usize;
    if let Some(cursor) = params["cursor"].as_str() {
        let (_, inner) = cursor
            .split_once(':')
            .filter(|(scope, _)| *scope == kind)
            .ok_or_else(|| failure("STALE_CURSOR", "Restart the list for this page kind."))?;
        params["cursor"] = inner.into();
    }
    let mut matches = Vec::new();
    loop {
        params["limit"] = (limit - matches.len()).into();
        let mut page = request(client, "page.list", params.clone()).await?;
        let items = page["items"]
            .as_array_mut()
            .ok_or_else(|| failure("INVALID_REPLY", "Page list has no items array."))?;
        matches.extend(items.drain(..).filter(|item| item["format"] == format));
        if matches.len() == limit || page["nextCursor"].is_null() {
            if let Some(cursor) = page["nextCursor"].as_str() {
                page["nextCursor"] = format!("{kind}:{cursor}").into();
            }
            page["items"] = matches.into();
            return Ok(page);
        }
        params["cursor"] = page["nextCursor"].take();
    }
}
