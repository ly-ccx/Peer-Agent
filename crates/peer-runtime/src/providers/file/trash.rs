//! On macOS a pinned descriptor and the volume/object namespace avoid
//! resolving a replaced source name at dispatch. Other platforms do not
//! project this capability until a recoverable adapter has been verified.
use super::*;
use std::{os::unix::fs::MetadataExt, process::Stdio};

const TOOL: &str = "/usr/bin/trash";
const CHANGED: HostError = HostError("trash_target_changed");
pub(in crate::providers) struct Provider;

struct Item {
    path: PathBuf,
    file: std::fs::File,
    reference: PathBuf,
    facts: Value,
}
fn stable_path(file: &std::fs::File) -> Result<PathBuf, HostError> {
    use std::os::unix::ffi::OsStrExt;
    let path = rustix::fs::getpath(file).map_err(|_| CHANGED)?;
    Ok(Path::new(std::ffi::OsStr::from_bytes(path.as_bytes())).to_owned())
}
fn tool_available() -> bool {
    std::fs::symlink_metadata(TOOL)
        .is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0)
}
impl Item {
    fn inspect(path: PathBuf) -> Result<Self, HostError> {
        let parent = target::directory(path.parent().ok_or(CHANGED)?)?;
        let pm = parent.metadata().map_err(|_| CHANGED)?;
        let file = open_child(&parent, &path)?;
        let meta = file.metadata().map_err(|_| CHANGED)?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.dev() != pm.dev()
            || meta.uid() != rustix::process::getuid().as_raw()
            || stable_path(&file)? != path
            || !std::env::home_dir()
                .and_then(|home| home.metadata().ok())
                .is_some_and(|home| home.dev() == meta.dev())
        {
            return Err(CHANGED);
        }
        let reference = PathBuf::from(format!("/.vol/{}/{}", meta.dev(), meta.ino()));
        let facts = json!({"action":"trash","path":path,"bytes":meta.blocks().saturating_mul(512),"length":meta.len(),
            "device":meta.dev().to_string(),"id":meta.ino().to_string(),"directoryId":pm.ino().to_string(),
            "changed":[meta.ctime(),meta.ctime_nsec()],"modified":[meta.mtime(),meta.mtime_nsec()]});
        let item = Self {
            path,
            file,
            reference,
            facts,
        };
        item.check()?;
        Ok(item)
    }
    fn check(&self) -> Result<(), HostError> {
        let file = self.file.metadata().map_err(|_| CHANGED)?;
        let reference = self.reference.metadata().map_err(|_| CHANGED)?;
        let parent = target::directory(self.path.parent().ok_or(CHANGED)?)?;
        let pm = parent.metadata().map_err(|_| CHANGED)?;
        let reopened = open_child(&parent, &self.path)?
            .metadata()
            .map_err(|_| CHANGED)?;
        if [reference, reopened]
            .iter()
            .any(|m| (m.dev(), m.ino()) != (file.dev(), file.ino()))
            || stable_path(&self.file)? != self.path
            || self.facts["directoryId"]
                .as_str()
                .and_then(|s| s.parse().ok())
                != Some(pm.ino())
            || self.facts["changed"] != json!([file.ctime(), file.ctime_nsec()])
            || file.nlink() != 1
            || self.facts["length"] != file.len()
        {
            return Err(CHANGED);
        }
        Ok(())
    }
    async fn move_once(&self) -> Result<Value, HostError> {
        let unknown = HostError("execution_outcome_unknown");
        self.check()?;
        if !tool_available() {
            return Err(HostError("trash_unavailable"));
        }
        let child = tokio::process::Command::new(TOOL)
            .arg("-s")
            .arg("-v")
            .arg(&self.reference)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| HostError("trash_unavailable"))?;
        let result =
            tokio::time::timeout(std::time::Duration::from_secs(20), child.wait_with_output())
                .await
                .map_err(|_| unknown)?
                .map_err(|_| unknown)?;
        if !result.status.success() {
            self.check().map_err(|_| unknown)?;
            return Err(HostError("trash_failed"));
        }
        let destination = stable_path(&self.file).map_err(|_| unknown)?;
        let meta = destination.symlink_metadata().map_err(|_| unknown)?;
        let receipt = String::from_utf8(result.stdout).map_err(|_| unknown)?;
        if destination == self.path
            || !receipt
                .trim()
                .ends_with(&format!(" to \"{}\"", destination.display()))
            || self.facts["id"].as_str().and_then(|s| s.parse().ok()) != Some(meta.ino())
            || self.facts["device"].as_str().and_then(|s| s.parse().ok()) != Some(meta.dev())
            || meta.nlink() != 1
        {
            return Err(unknown);
        }
        Ok(
            json!({"path":self.path,"status":"trashed","recoveryRef":{"volume":self.facts["device"],"fileId":self.facts["id"]},"bytes":self.facts["bytes"]}),
        )
    }
}
struct Batch {
    args: Value,
    items: Vec<Item>,
    review: Value,
    port: Option<EffectAdmission>,
}
impl CapabilityProvider for Provider {
    fn manifests(&self) -> Vec<(String, Value)> {
        if !tool_available() {
            return Vec::new();
        }
        vec![(
            "move_to_trash".into(),
            json!({"capabilityId":"local.file.trash","displayName":"Move files to Trash","description":"Request review of up to 16 ordinary local files for recoverable removal. Absolute paths only. No directories, links, wildcards or permanent deletion.","sideEffectLevel":"L3","modeScopes":["chat","project_agent"],"inputSchema":{"type":"object","properties":{"paths":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":16}},"required":["paths"],"additionalProperties":false}}),
        )]
    }
    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        validate_shape(&args, &["paths"])?;
        let raw = args["paths"]
            .as_array()
            .filter(|p| !p.is_empty() && p.len() <= 16 && capability == "local.file.trash")
            .ok_or(HostError("trash_batch_limit"))?;
        let mut paths = std::collections::BTreeSet::new();
        for p in raw {
            let literal = p.as_str().ok_or(CHANGED)?;
            let path = review::candidate(workspace, home, literal, true)?;
            paths.insert(path);
        }
        let items = paths
            .into_iter()
            .map(Item::inspect)
            .collect::<Result<Vec<_>, _>>()?;
        let total = items
            .iter()
            .try_fold(0u64, |n, i| n.checked_add(i.facts["bytes"].as_u64()?))
            .ok_or(CHANGED)?;
        let mut review = json!({"version":1,"method":"trash","totalBytes":total,"items":items.iter().map(|i|&i.facts).collect::<Vec<_>>()});
        review["digest"] =
            json!(peer_protocol::approval_args_digest(&review).map_err(|_| CHANGED)?);
        if review.to_string().len() * 3 + args.to_string().len() * 2 > 24000 {
            return Err(HostError("trash_batch_limit"));
        }
        Ok(Box::new(Batch {
            args,
            items,
            review,
            port: None,
        }))
    }
}
impl PreparedEffect for Batch {
    fn args(&self) -> &Value {
        &self.args
    }
    fn admission(&mut self, port: EffectAdmission) {
        self.port = Some(port);
    }
    fn permission(&self) -> ProviderPermission {
        ProviderPermission::FileWrite
    }
    fn requires_once_approval(&self) -> bool {
        true
    }
    fn destructive_review(&self) -> Option<&'static str> {
        Some("Move only the listed files to Trash. Space is not freed until Trash is emptied.")
    }
    fn write_scope_facts(&self) -> Option<Value> {
        Some(json!({"kind":"recoverable_cleanup","fileReview":self.review}))
    }
    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, HostError> {
        self.items
            .iter()
            .map(|i| {
                i.check()?;
                Ok(ExecutionResourceScope::File {
                    path: i.path.to_str().ok_or(CHANGED)?.into(),
                })
            })
            .collect()
    }
    fn start(
        mut self: Box<Self>,
        _: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, HostError> {
        let port = self
            .port
            .take()
            .ok_or(HostError("execution_admission_closed"))?;
        Ok(Box::pin(async move {
            if self.items.iter().any(|i| i.check().is_err()) {
                return EffectOutcome::not_dispatched(CHANGED.0);
            }
            let mut receipts = Vec::new();
            let mut error = None;
            for item in &self.items {
                if error.is_none() && (cancel.is_cancelled() || port.check().await.is_err()) {
                    error = Some("CANCELLED");
                }
                if error.is_some() {
                    receipts.push(json!({"path":item.path,"status":"not_started"}));
                    continue;
                }
                match item.move_once().await {
                    Ok(v) => receipts.push(v),
                    Err(e) => {
                        error = Some(e.0);
                        receipts.push(json!({"path":item.path,"status":if e.0=="execution_outcome_unknown"{"unknown"}else{"failed"}}));
                    }
                }
            }
            EffectOutcome {
                status: if error.is_none() { "success" } else { "failed" },
                output: json!({"method":"trash","items":receipts,"reviewDigest":self.review["digest"]}),
                error,
                input_diagnostic: None,
                artifacts: vec![],
                ended: true,
                materialization: None,
                not_dispatched: false,
            }
        }))
    }
}

#[cfg(test)]
#[test]
fn reviewed_object_cannot_be_replaced_by_another_file() {
    let tmp = tempfile::tempdir_in("/private/tmp").unwrap();
    let path = tmp.path().join("ordinary");
    std::fs::write(&path, "original").unwrap();
    let item = Item::inspect(path.clone()).unwrap();
    std::fs::rename(&path, tmp.path().join("prior")).unwrap();
    std::fs::write(&path, "replacement").unwrap();
    assert!(item.check().is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "replacement");
}
