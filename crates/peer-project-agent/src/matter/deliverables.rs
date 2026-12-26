//! Typed resource identities projected from host Git and indexed Evidence.
use super::*;
use peer_store::ToolProvenance;

impl MatterService {
    pub(super) fn project_deliverables(
        &self,
        read: &dyn ReviewSource,
        scope: &str,
        id: &str,
        delivery: &Value,
        runs: &[Value],
    ) -> Vec<Value> {
        let mut values = Vec::new();
        for run in runs {
            let version = run["resultRevision"].clone();
            let binding = &run["deliveryBinding"];
            if run["git"]["isolation"] == "worktree" {
                let validity = crate::worktree::matter_worktree_validity(
                    binding,
                    run["worktreeIdentity"].as_str(),
                );
                let run_ref = json!({"matterId":id, "sessionId":run["sessionId"], "followUpEpoch":run["followUpEpoch"]});
                let commit = if delivery["sessionId"] == run["sessionId"]
                    && delivery["followUpEpoch"] == run["followUpEpoch"]
                {
                    delivery["commit"].as_str()
                } else {
                    run["resultCommit"].as_str()
                };
                for (kind, label, source) in [
                    (
                        "worktree",
                        "Worktree",
                        json!({"repoKey":binding["repoKey"]}),
                    ),
                    (
                        "branch",
                        run["git"]["taskBranch"].as_str().unwrap_or("Branch"),
                        json!({"repoKey":binding["repoKey"],"ref":run["git"]["taskBranch"],"commit":commit}),
                    ),
                ] {
                    let (state, reason) = if kind == "branch" {
                        crate::worktree::matter_git_validity(binding, commit, true)
                    } else {
                        validity
                    };
                    values.push(resource(
                        kind, label, source, &version, &run_ref, state, reason,
                    ));
                }
                if let Some(commit) = commit {
                    let frozen = &delivery["review"]["candidateVersion"];
                    let matched = frozen["result"]["resultRevision"] == version
                        && version.is_string()
                        && frozen["result"]["sessionId"] == run["sessionId"]
                        && frozen["result"]["followUpEpoch"] == run["followUpEpoch"]
                        && frozen["git"]["commit"] == commit
                        && frozen["git"]["baseSha"] == binding["baselineCommit"];
                    let base = if matched {
                        &frozen["git"]["baseSha"]
                    } else {
                        &run["git"]["baseSha"]
                    };
                    let source =
                        json!({"repoKey":binding["repoKey"],"commit":commit,"baseSha":base});
                    let (state, reason) =
                        crate::worktree::matter_git_validity(binding, Some(commit), false);
                    values.push(resource(
                        "commit",
                        commit,
                        source.clone(),
                        &version,
                        &run_ref,
                        state,
                        reason,
                    ));
                    if let Ok(diff) = serde_json::from_value::<peer_store::ToolArtifactRef>(
                        delivery["diffArtifact"].clone(),
                    ) && delivery["sessionId"] == run["sessionId"]
                        && delivery["followUpEpoch"] == run["followUpEpoch"]
                    {
                        let available = matched
                            && run["workerConversationId"].as_str().is_some_and(|worker| {
                                peer_store::ToolArtifactStore::new(&self.home)
                                    .read_window(worker, &diff, 0, 1, &|| false)
                                    .is_ok()
                            });
                        values.push(resource("diff", "Frozen candidate diff",
                            json!({"toolArtifact":diff,"baseSha":source["baseSha"],"commit":commit}),
                            &version,&run_ref,if available { "available" } else { "unavailable" },
                            (!available).then_some("DIFF_SOURCE_UNAVAILABLE")));
                    } else if (matched && frozen["git"]["clean"] == true)
                        || run["resultClean"] == true
                    {
                        values.push(resource(
                            "diff",
                            "Commit diff",
                            source,
                            &version,
                            &run_ref,
                            state,
                            reason,
                        ));
                    }
                }
            }
        }
        let refs: Vec<String> = delivery["evidenceRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .take(100)
            .collect();
        let provenance = ToolProvenance::new(&self.home);
        let direct = delivery["review"]["candidateVersion"]["kind"] == "direct"
            && read.require_never_dispatched(id).is_ok();
        let mut indexed: Vec<Value> = if direct {
            self.bound_observations(read, id, &refs)
                .unwrap_or_default()
                .into_iter()
                .map(|o| o.row)
                .collect()
        } else {
            vec![]
        };
        for plan_id in runs
            .iter()
            .filter(|run| {
                run["sessionId"] == delivery["sessionId"]
                    && run["followUpEpoch"] == delivery["followUpEpoch"]
                    && run["workspaceId"] == scope
            })
            .filter_map(|run| run["planId"].as_str())
        {
            indexed.extend(provenance.list_for_plan(plan_id, None).unwrap_or_default());
        }
        let run_ref = if delivery["sessionId"].is_string() {
            json!({"matterId":id,"sessionId":delivery["sessionId"],"followUpEpoch":delivery["followUpEpoch"]})
        } else {
            Value::Null
        };
        for reference in refs {
            let row = indexed.iter().find(|row| row["evidenceRef"] == reference);
            let trusted = row.filter(|row| {
                direct
                    || runs.iter().any(|run| {
                        run["sessionId"] == delivery["sessionId"]
                            && run["followUpEpoch"] == delivery["followUpEpoch"]
                            && run["workspaceId"] == scope
                            && (row["planId"].is_string() && run["planId"] == row["planId"]
                                || row["planId"].is_null()
                                    && run["workerConversationId"].is_string()
                                    && row["conversationId"] == run["workerConversationId"])
                    })
            });
            let (state, reason) = if trusted.is_some() {
                ("available", None)
            } else {
                ("unavailable", Some("EVIDENCE_SOURCE_UNAVAILABLE"))
            };
            let label = trusted
                .and_then(|row| row["toolName"].as_str())
                .unwrap_or("Evidence");
            values.push(resource(
                "evidence",
                label,
                json!({"evidenceRef":reference}),
                &delivery["targetVersion"],
                &run_ref,
                state,
                reason,
            ));
            let Some(row) = trusted else { continue };
            for artifact in row["artifactRefs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if let Some((kind, label, artifact_id)) = registered_artifact(row, artifact) {
                    let archived = delivery["deliverables"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|item| item["sourceRef"]["artifactRef"] == artifact);
                    let proof = artifact_bytes(&self.home, row, artifact).and_then(|(media, artifact)| {
                        (media != "text/plain" || std::str::from_utf8(&artifact.bytes).is_ok()).then(|| {
                            json!({"sha256":crate::sha256_hex(&artifact.bytes),"bytes":artifact.bytes.len(),
                                "mediaType":media,"fileIdentity":artifact.identity})
                        })
                    });
                    let frozen = archived.map(|item| item["sourceRef"]["artifactVersion"].clone());
                    let (validity, reason) = match (proof.as_ref(), frozen.as_ref()) {
                        (Some(current), Some(archived)) if current != archived => {
                            ("changed", Some("ARTIFACT_IDENTITY_CHANGED"))
                        }
                        (Some(_), _) => ("available", None),
                        (None, _) => ("unavailable", Some("ARTIFACT_SOURCE_UNAVAILABLE")),
                    };
                    let source = json!({"artifactRef":artifact,"evidenceRef":reference,"artifactId":artifact_id,
                        "artifactVersion":frozen.or(proof)});
                    values.push(resource(
                        kind,
                        label,
                        source,
                        &delivery["targetVersion"],
                        &run_ref,
                        validity,
                        reason,
                    ));
                }
            }
        }
        values.extend(
            delivery["fileSnapshots"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| {
                    let reference = &item["runRef"];
                    let run = runs.iter().find(|run| {
                        run["sessionId"] == reference["sessionId"]
                            && run["followUpEpoch"] == reference["followUpEpoch"]
                    });
                    file_resources::project(item, run)
                }),
        );
        values
    }
    /// Re-read the source under its exact owning epoch before returning an open target.
    pub fn resolve_deliverable(
        &self,
        scope: &str,
        id: &str,
        deliverable_id: &str,
    ) -> Result<Value> {
        validate_key(id)?;
        validate_key(deliverable_id)?;
        let ((doc, facts), receipt) = self.projection_input(
            scope,
            peer_store::matter::MatterQuery::deliverable(id, deliverable_id),
        )?;
        let result = self.resolve_snapshot(&facts, doc, scope, id, deliverable_id)?;
        Ok(receipt.adopt(result)?)
    }

    fn resolve_snapshot(
        &self,
        read: &dyn ReviewSource,
        doc: Value,
        scope: &str,
        id: &str,
        deliverable_id: &str,
    ) -> Result<Value> {
        if !activity::protected_history(&doc) {
            return Err(MatterError::Rejected("MATTER_HISTORY_WITHHELD"));
        }
        let deliveries = std::iter::once(&doc["delivery"])
            .chain(doc["deliveryHistory"].as_array().into_iter().flatten());
        for delivery in deliveries {
            let found = delivery["deliverables"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|item| item["deliverableId"] == deliverable_id);
            if let Some(snapshot) = found {
                let run_ref = &snapshot["runRef"];
                let run = run_ref["sessionId"]
                    .as_str()
                    .zip(run_ref["followUpEpoch"].as_u64())
                    .map(|(session, epoch)| match read.run(id, session, epoch) {
                        Ok(row) => Ok(Some(row)),
                        Err(MatterStoreError::NotFound) => Ok(None),
                        Err(e) => Err(e),
                    })
                    .transpose()?
                    .flatten();
                if snapshot["kind"] == "pr" {
                    let current = self.revalidate_pull_request(
                        read,
                        snapshot,
                        run.as_ref().map(|run| &run["deliveryBinding"]),
                    );
                    return self.open_deliverable(read, &current, run.as_ref());
                }
                let resources =
                    self.project_deliverables(read, scope, id, delivery, run.as_slice());
                let current = resources
                    .into_iter()
                    .find(|item| item["deliverableId"] == deliverable_id)
                    .ok_or(MatterError::Rejected("DELIVERABLE_SOURCE_UNAVAILABLE"))?;
                return self.open_deliverable(read, &current, run.as_ref());
            }
        }
        let runs = read.runs(id, 0, 100, false)?;
        if let Some(current) = self
            .pull_request_deliverables(read, &doc, &runs)
            .iter()
            .find(|resource| resource["deliverableId"] == deliverable_id)
        {
            return self.open_deliverable(read, current, None);
        }
        for run in runs {
            let resources = self.project_deliverables(
                read,
                scope,
                id,
                &Value::Null,
                std::slice::from_ref(&run),
            );
            if let Some(current) = resources
                .iter()
                .find(|item| item["deliverableId"] == deliverable_id)
            {
                return self.open_deliverable(read, current, Some(&run));
            }
        }
        Err(MatterStoreError::NotFound.into())
    }

    fn open_deliverable(
        &self,
        read: &dyn ReviewSource,
        item: &Value,
        run: Option<&Value>,
    ) -> Result<Value> {
        let unavailable = || MatterError::Rejected("DELIVERABLE_SOURCE_UNAVAILABLE");
        if item["validity"] != "available" {
            return Ok(
                json!({"ok":false,"version":VERSION,"code":item["reasonCode"],"deliverable":item}),
            );
        }
        let source = &item["sourceRef"];
        let mut result = json!({"ok":true,"version":VERSION,"deliverable":item});
        match item["kind"].as_str() {
            Some("worktree") => {
                let binding = &run.ok_or_else(unavailable)?["deliveryBinding"];
                if crate::worktree::matter_worktree_validity(
                    binding,
                    run.and_then(|run| run["worktreeIdentity"].as_str()),
                )
                .0 != "available"
                {
                    return Err(unavailable());
                }
                result["path"] = binding["worktreePath"].clone();
            }
            Some("diff") => {
                let binding = &run.ok_or_else(unavailable)?["deliveryBinding"];
                if let Ok(reference) = serde_json::from_value::<peer_store::ToolArtifactRef>(
                    source["toolArtifact"].clone(),
                ) {
                    let id = run.ok_or_else(unavailable)?["workerConversationId"]
                        .as_str()
                        .ok_or_else(unavailable)?;
                    let window = peer_store::ToolArtifactStore::new(&self.home)
                        .read_window(id, &reference, 0, reference.bytes as usize, &|| false)
                        .map_err(|_| unavailable())?;
                    result["text"] =
                        json!(std::str::from_utf8(&window.bytes).map_err(|_| unavailable())?);
                } else {
                    let base = source["baseSha"].as_str().ok_or_else(unavailable)?;
                    let commit = source["commit"].as_str().ok_or_else(unavailable)?;
                    result["text"] = json!(
                        crate::worktree::matter_commit_diff(binding, base, commit)
                            .ok_or_else(unavailable)?
                    );
                }
            }
            Some("file") if source["workspacePath"].is_string() => {
                result["text"] = json!(
                    file_resources::open(source, run.ok_or_else(unavailable)?)
                        .ok_or_else(unavailable)?
                );
            }
            Some("file" | "screenshot") => {
                let artifact = source["artifactRef"].as_str().ok_or_else(unavailable)?;
                let reference = source["evidenceRef"].as_str().ok_or_else(unavailable)?;
                let provenance = ToolProvenance::new(&self.home);
                let matter = item["runRef"]["matterId"]
                    .as_str()
                    .or_else(|| source["matterId"].as_str())
                    .ok_or_else(unavailable)?;
                let mut rows: Vec<Value> =
                    if run.is_none() && read.require_never_dispatched(matter).is_ok() {
                        self.bound_observations(read, matter, &[reference.to_owned()])?
                            .into_iter()
                            .map(|o| o.row)
                            .collect()
                    } else {
                        vec![]
                    };
                if let Some(plan) = run.and_then(|value| value["planId"].as_str()) {
                    rows.extend(
                        provenance
                            .list_for_plan(plan, None)
                            .map_err(|_| unavailable())?,
                    );
                }
                let indexed = rows
                    .into_iter()
                    .find(|row| row["evidenceRef"] == reference)
                    .ok_or_else(unavailable)?;
                let (media, captured) =
                    artifact_bytes(&self.home, &indexed, artifact).ok_or_else(unavailable)?;
                let bytes = captured.bytes;
                if source["artifactVersion"]["sha256"] != crate::sha256_hex(&bytes)
                    || source["artifactVersion"]["fileIdentity"] != captured.identity
                {
                    return Err(unavailable());
                }
                if media == "image/png" {
                    use base64::Engine;
                    result["dataUrl"] = json!(format!(
                        "data:{media};base64,{}",
                        base64::engine::general_purpose::STANDARD.encode(bytes)
                    ));
                } else {
                    result["text"] = json!(crate::redact_shell_output(
                        std::str::from_utf8(&bytes).map_err(|_| unavailable())?
                    ));
                }
            }
            Some("pr") => result["url"] = source["url"].clone(),
            Some("branch" | "commit" | "evidence") => {}
            _ => return Err(unavailable()),
        }
        Ok(result)
    }
}

fn artifact_bytes(
    home: &Path,
    indexed: &Value,
    artifact: &str,
) -> Option<(&'static str, peer_store::matter::MatterArtifact)> {
    let (kind, _, id) = registered_artifact(indexed, artifact)?;
    let date = indexed["createdAt"].as_str()?.get(..10)?;
    if !date.bytes().enumerate().all(|(index, byte)| {
        if index == 4 || index == 7 {
            byte == b'-'
        } else {
            byte.is_ascii_digit()
        }
    }) {
        return None;
    }
    let (folder, leaf, mime) = if kind == "screenshot" {
        ("browser-artifacts", "screenshot.png", "image/png")
    } else {
        let leaf = match artifact.rsplit_once('/')?.1 {
            "stdout" => "stdout.txt",
            "stderr" => "stderr.txt",
            "metadata" => "metadata.json",
            _ => return None,
        };
        ("shell-artifacts", leaf, "text/plain")
    };
    let path = Path::new(folder).join(date).join(id).join(leaf);
    let artifact = peer_store::matter::read_matter_artifact(home, &path, 2 * 1024 * 1024)?;
    let bytes = &artifact.bytes;
    if kind == "screenshot"
        && (!bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.get(12..16) != Some(b"IHDR"))
    {
        return None;
    }
    Some((mime, artifact))
}

fn registered_artifact<'a>(
    row: &Value,
    value: &'a str,
) -> Option<(&'static str, &'static str, &'a str)> {
    fn valid_id(value: &str) -> bool {
        !value.is_empty()
            && value.len() <= 160
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
    }
    if let Some(reference) = value.strip_prefix("local-browser-artifact://")
        && let Some((id, "screenshot")) = reference.split_once('/')
        && valid_id(id)
        && row["capabilityId"]
            .as_str()
            .is_some_and(|cap| cap.starts_with("local.browser."))
    {
        return Some(("screenshot", "Screenshot", id));
    }
    if let Some(reference) = value.strip_prefix("local-shell-artifact://")
        && let Some((id, "stdout" | "stderr" | "metadata")) = reference.split_once('/')
        && valid_id(id)
        && row["capabilityId"]
            .as_str()
            .is_some_and(|cap| cap.starts_with("local.shell."))
    {
        return Some(("file", "Shell artifact", id));
    }
    None
}

pub(super) fn resource(
    kind: &str,
    label: &str,
    source: Value,
    version: &Value,
    run_ref: &Value,
    validity: &str,
    reason: Option<&str>,
) -> Value {
    let id = crate::sha256_hex(
        json!([kind, source, version, run_ref])
            .to_string()
            .as_bytes(),
    );
    json!({
        "deliverableId":id,"kind":kind,"label":label,"sourceRef":source,
        "candidateVersion":version,"runRef":run_ref,"validity":validity,"reasonCode":reason,
    })
}
