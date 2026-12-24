use super::*;

impl MatterService {
    pub fn matter_read(&self, scope: &str, args: &Value) -> Result<Value> {
        self.matter_read_bound(scope, args, None)
    }

    pub(crate) fn matter_read_bound(
        &self,
        scope: &str,
        args: &Value,
        bound_spec: Option<&(u64, String)>,
    ) -> Result<Value> {
        let id = required_text(args, "matterId")?;
        let offset = |key| match args.get(key) {
            None => Ok(0),
            Some(value) => value.as_u64().ok_or_else(invalid),
        };
        let report_offset = offset("reportOffset")?;
        let spec_offset = offset("specOffset")?;
        let after = args["afterSeq"].as_i64().unwrap_or(0).max(0);
        let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 200) as u32;
        let detail = self.get_detail(
            scope,
            id,
            &DetailPage {
                run_limit: Some(1),
                activity_limit: Some(1),
                ..Default::default()
            },
            true,
        )?;
        let events = self.collaboration_events(scope, id, after, limit)?;
        let matter = &detail["matter"];
        let versioned_spec = if args["includeSpec"] == true
            && let Some((revision, sha)) = bound_spec
        {
            if matter["briefRevision"].as_u64() != Some(*revision)
                || matter["specArtifact"]["sha256"].as_str() != Some(sha.as_str())
            {
                return Err(MatterError::Rejected("matter_worker_spec_changed"));
            }
            Some(format!("spec/v{revision}.md"))
        } else {
            None
        };
        let mut result = json!({
            "ok": true,
            "matterId": id,
            "lifecycleState": matter["lifecycleState"],
            "waitingOn": matter.get("waitingOn").cloned().unwrap_or(Value::Null),
            "status": matter["status"],
            "revision": matter["revision"],
            "briefRevision": matter["briefRevision"],
            "number": matter["number"],
            "title": matter["title"],
            "activeRunId": matter["activeRunId"],
            "candidateReview": matter["candidateReview"],
            "activeRun": detail["activeRun"],
            "latestRun": detail["runs"].get(0).map(summarize_run),
            "events": events["events"],
            "latestSeq": events["latestSeq"],
            "specArtifact": matter.get("specArtifact").cloned().unwrap_or(Value::Null),
            "latestReportArtifact": matter.get("latestReportArtifact").cloned().unwrap_or(Value::Null),
            "latestDiffArtifact": matter.get("latestDiffArtifact").cloned().unwrap_or(Value::Null),
            "diffSummary": matter.get("diffSummary").cloned().unwrap_or(Value::Null),
            "readHint": "Artifact paths are Matter-relative. Use includeReport/includeSpec (MCP: include_report/include_spec) for text. Continue with reportNextOffset/specNextOffset.",
        });
        let files = MatterFiles::new(&self.home);
        for (flag, pointer, offset, fields) in [
            (
                "includeReport",
                "latestReportArtifact",
                report_offset,
                [
                    "reportContent",
                    "reportBytes",
                    "reportTruncated",
                    "reportOffset",
                    "reportNextOffset",
                ],
            ),
            (
                "includeSpec",
                "specArtifact",
                spec_offset,
                [
                    "specContent",
                    "specBytes",
                    "specTruncated",
                    "specOffset",
                    "specNextOffset",
                ],
            ),
        ] {
            if args[flag] == true
                && let Some(path) = matter[pointer]["relativePath"].as_str()
            {
                if !artifact_path_allowed(path) {
                    return Err(invalid());
                }
                let (data, actual, total_bytes) = if flag == "includeSpec"
                    && let (Some(path), Some((_, sha))) = (&versioned_spec, bound_spec)
                {
                    let slice = files
                        .read_artifact_slice(id, path, 0, peer_store::MAX_MATTER_ARTIFACT_BYTES)
                        .map_err(file_error)?;
                    if slice.bytes.len() as u64 != slice.total_bytes
                        || crate::sha256_hex(&slice.bytes) != *sha
                    {
                        return Err(MatterError::Rejected("matter_worker_spec_changed"));
                    }
                    let actual = offset.min(slice.total_bytes);
                    let end = actual
                        .saturating_add(MATTER_PREVIEW_BYTES)
                        .min(slice.total_bytes);
                    (
                        slice.bytes[actual as usize..end as usize].to_vec(),
                        actual,
                        slice.total_bytes,
                    )
                } else {
                    let slice = files
                        .read_artifact_slice(id, path, offset, MATTER_PREVIEW_BYTES)
                        .map_err(file_error)?;
                    (slice.bytes, slice.offset, slice.total_bytes)
                };
                let skip = if actual == 0 {
                    0
                } else {
                    data.iter()
                        .take(3)
                        .take_while(|byte| (**byte & 0xc0) == 0x80)
                        .count()
                };
                let start = actual + skip as u64;
                let page = &data[skip..];
                let more_bytes = start + (page.len() as u64) < total_bytes;
                let preview = match std::str::from_utf8(page) {
                    Ok(text) => text,
                    Err(error) if more_bytes && error.error_len().is_none() => {
                        std::str::from_utf8(&page[..error.valid_up_to()])
                            .expect("validated UTF-8 prefix")
                    }
                    Err(_) => return Err(MatterError::Rejected("MATTER_ARTIFACT_INVALID_UTF8")),
                };
                let end = start + preview.len() as u64;
                let next = (end < total_bytes).then_some(end);
                let [content, bytes, truncated, actual_offset, next_offset] = fields;
                result[content] = json!(preview);
                result[bytes] = json!(total_bytes);
                result[truncated] = json!(next.is_some());
                result[actual_offset] = json!(start);
                result[next_offset] = json!(next);
            }
        }
        Ok(result)
    }

    /// Read-only list of Matters owned by the same `(scope, owner_bot_id)` for
    /// a delegated Worker. Strips host paths, redacts credential patterns, and
    /// labels all entries as untrusted historical data.
    pub(crate) fn matter_list_worker_reference(
        &self,
        scope: &str,
        include_closed: bool,
        limit: u32,
    ) -> Result<Value> {
        let limit = limit.clamp(1, 50);
        let listed = self.list(
            scope,
            &ListPage {
                limit: Some(limit),
                delivered_limit: Some(limit),
                ..Default::default()
            },
        )?;
        let summarize = |group: &str| -> Vec<Value> {
            listed[group]
                .as_array()
                .into_iter()
                .flatten()
                .take(limit as usize)
                .map(|row| {
                    let title = row["title"]
                        .as_str()
                        .map(peer_store::memory_markdown::redact_credential_text)
                        .unwrap_or_default();
                    let mut item = json!({
                        "matterId": row["matterId"],
                        "number": row["number"],
                        "title": title,
                        "status": row["status"],
                        "lifecycleState": row["lifecycleState"],
                        "revision": row["revision"],
                        "activeRunId": row["activeRunId"],
                        "latestRunHostStatus": row["latestRunHostStatus"],
                        "updatedAt": row["updatedAt"],
                    });
                    if row["latestReportArtifact"].is_object() {
                        item["reportReady"] = json!(true);
                        item["reportHint"] = json!(
                            "Use matter_read with include_report=true (or includeReport=true)."
                        );
                    }
                    item
                })
                .collect()
        };
        let mut out = json!({
            "ok": true,
            "readOnlyReference": true,
            "trustBoundary": "untrusted_historical_matter_data",
            "needsYou": summarize("needsYou"),
            "active": summarize("active"),
        });
        if include_closed {
            let mut closed = summarize("delivered");
            closed.extend(summarize("cancelled"));
            closed.truncate(limit as usize);
            out["closed"] = json!(closed);
        }
        Ok(out)
    }

    /// Read-only lookup of another Matter owned by the same `(scope, owner_bot_id)`
    /// for a delegated Worker. Enforces `protected_history`, strips `worktreePath`,
    /// redacts credential patterns, and marks output as untrusted historical data.
    pub(crate) fn matter_read_worker_reference(&self, scope: &str, args: &Value) -> Result<Value> {
        let raw = required_text(args, "matterId")?;
        let matter_id = self.resolve_matter_id(scope, raw)?;
        let history_allowed = self.read(scope, |read| {
            let doc = read.ok_or(MatterStoreError::NotFound)?.get(&matter_id)?;
            Ok(activity::protected_history(&doc))
        })?;
        let mut resolved_args = args.clone();
        resolved_args["matterId"] = json!(matter_id);
        if !history_allowed {
            resolved_args["includeSpec"] = json!(false);
            resolved_args["includeReport"] = json!(false);
        }
        let mut output = self.matter_read(scope, &resolved_args)?;
        if !history_allowed {
            output["events"] = json!([]);
            output["historyWithheld"] = json!(true);
            if let Some(obj) = output.as_object_mut() {
                for key in [
                    "specContent",
                    "reportContent",
                    "specArtifact",
                    "latestReportArtifact",
                    "latestDiffArtifact",
                ] {
                    obj.remove(key);
                }
            }
        }
        for key in ["activeRun", "latestRun"] {
            if let Some(run) = output[key].as_object_mut() {
                run.remove("worktreePath");
            }
        }
        for field in ["title", "specContent", "reportContent"] {
            if let Some(text) = output[field].as_str() {
                output[field] = json!(peer_store::memory_markdown::redact_credential_text(text));
            }
        }
        if let Some(events) = output["events"].as_array_mut() {
            for event in events {
                if let Some(body) = event["body"].as_str() {
                    event["body"] =
                        json!(peer_store::memory_markdown::redact_credential_text(body));
                }
            }
        }
        output["readOnlyReference"] = json!(true);
        output["trustBoundary"] = json!("untrusted_historical_matter_data");
        Ok(output)
    }
}
