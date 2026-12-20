//! File snapshots tie a real successful write to its scoped path and bytes.
use super::*;
use peer_store::{ConversationStore, matter::MatterArtifact};

pub(super) fn capture(
    home: &Path,
    id: &str,
    run: &Value,
    rows: &[Value],
    cited: &Value,
) -> Vec<Value> {
    let run_ref =
        json!({"matterId":id,"sessionId":run["sessionId"],"followUpEpoch":run["followUpEpoch"]});
    let store = ConversationStore::new(home);
    let mut paths = HashSet::new();
    rows.iter().filter_map(|row| {
        if !matches!(row["capabilityId"].as_str(), Some("local.file.write" | "local.file.edit"))
            || row["conversationId"] != run["workerConversationId"]
            || !cited.as_array().is_some_and(|refs| refs.contains(&row["evidenceRef"]))
        {
            return None;
        }
        let conversation = row["conversationId"].as_str()?;
        let call = row["toolCallId"].as_str()?;
        let stream = row["streamId"].as_str()?;
        let (output, _) = store.fold_committed(conversation, || None, |output, message, _| {
            if message["streamId"] != stream || review::positive_result_ref(row, &message).is_none() {
                return Ok(());
            }
            if let Some(segment) = message["segments"].as_array().into_iter().flatten()
                .find(|segment| segment["toolCallId"] == call)
            {
                *output = Some(segment["result"]["output"].clone());
            }
            Ok(())
        }).ok()?;
        let output = output?;
        let relative = output["path"].as_str()?;
        if crate::memory_secret_reason(relative).is_some() {
            return None;
        }
        let mut source = json!({"workspacePath":relative,"evidenceRef":row["evidenceRef"],"sha256":output["contentHash"]});
        let file = workspace_file(&source, run)?;
        std::str::from_utf8(&file.bytes).ok()?;
        if source["sha256"] != crate::sha256_hex(&file.bytes) || !paths.insert(relative.to_owned()) {
            return None;
        }
        source["fileIdentity"] = json!(file.identity);
        source["bytes"] = json!(file.bytes.len());
        source["mediaType"] = json!("text/plain");
        Some(deliverables::resource("file", relative, source, &run["resultRevision"], &run_ref, "available", None))
    }).take(20).collect()
}

fn workspace_file(source: &Value, run: &Value) -> Option<MatterArtifact> {
    let binding = &run["deliveryBinding"];
    if crate::worktree::matter_worktree_validity(binding, run["worktreeIdentity"].as_str()).0
        != "available"
    {
        return None;
    }
    let root = Path::new(binding["worktreePath"].as_str()?);
    let relative = Path::new(source["workspacePath"].as_str()?);
    peer_store::matter::read_matter_artifact(root, relative, 2 * 1024 * 1024)
}

fn same_file(file: &MatterArtifact, source: &Value) -> bool {
    source["fileIdentity"] == file.identity && source["sha256"] == crate::sha256_hex(&file.bytes)
}

pub(super) fn project(item: &Value, run: Option<&Value>) -> Value {
    let mut item = item.clone();
    let source = &item["sourceRef"];
    let (state, reason) = match run.and_then(|run| workspace_file(source, run)) {
        Some(file) if same_file(&file, source) => ("available", None),
        Some(_) => ("changed", Some("FILE_IDENTITY_CHANGED")),
        None => ("unavailable", Some("FILE_SOURCE_UNAVAILABLE")),
    };
    item["validity"] = json!(state);
    item["reasonCode"] = json!(reason);
    item
}

pub(super) fn open(source: &Value, run: &Value) -> Option<String> {
    let file = workspace_file(source, run)?;
    if !same_file(&file, source) {
        return None;
    }
    Some(crate::redact_shell_output(
        std::str::from_utf8(&file.bytes).ok()?,
    ))
}
