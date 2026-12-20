//! Immutable result retrieval uses the same live Host admission as file reads.
use super::*;
use peer_store::{ToolArtifactRef, ToolArtifactStore};
const DEFAULT_READ_BYTES: u64 = 4096;
const MAX_READ_BYTES: u64 = 16384;
pub(super) struct ToolArtifactProvider(pub bool);
struct ReadArtifact {
    args: Value,
    reference: ToolArtifactRef,
    home: PathBuf,
    offset: u64,
    length: usize,
    port: Option<EffectAdmission>,
}
pub(crate) fn bounded_read_length(value: Option<&Value>) -> Result<usize, HostError> {
    let requested = match value {
        None => DEFAULT_READ_BYTES,
        Some(v) => v
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or(HostError("artifact_invalid"))?,
    };
    Ok(requested.min(MAX_READ_BYTES) as usize)
}
fn artifact_error(error: peer_store::ToolArtifactError) -> HostError {
    HostError(if error == peer_store::ToolArtifactError::Cancelled {
        "CANCELLED"
    } else {
        error.code()
    })
}
fn char_count(bytes: &[u8]) -> Result<u64, HostError> {
    std::str::from_utf8(bytes)
        .map(|text| text.chars().count() as u64)
        .map_err(|_| HostError("artifact_invalid"))
}
fn count_artifact_chars(
    store: &Reader,
    conversation: &str,
    reference: &ToolArtifactRef,
    cancel: &CancellationToken,
) -> Result<u64, HostError> {
    let mut offset = 0u64;
    let mut total = 0u64;
    let mut carry = Vec::new();
    loop {
        if cancel.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        let window = store
            .read_window(conversation, reference, offset, 262_144, &|| {
                cancel.is_cancelled()
            })
            .map_err(artifact_error)?;
        if window.bytes.is_empty() {
            break;
        }
        let mut bytes = std::mem::take(&mut carry);
        bytes.extend_from_slice(&window.bytes);
        match std::str::from_utf8(&bytes) {
            Ok(text) => total += text.chars().count() as u64,
            Err(error) if error.error_len().is_none() => {
                let split = error.valid_up_to();
                total += std::str::from_utf8(&bytes[..split])
                    .map_err(|_| HostError("artifact_invalid"))?
                    .chars()
                    .count() as u64;
                carry = bytes[split..].to_vec();
            }
            Err(_) => return Err(HostError("artifact_invalid")),
        }
        offset += window.bytes.len() as u64;
        if offset >= window.total_bytes {
            break;
        }
    }
    if !carry.is_empty() {
        return Err(HostError("artifact_invalid"));
    }
    Ok(total)
}
struct Reader<'a>(
    &'a Path,
    Option<&'a peer_store::matter::v10::ForegroundSession>,
);
impl Reader<'_> {
    fn read_window(
        &self,
        c: &str,
        r: &ToolArtifactRef,
        offset: u64,
        len: usize,
        cancel: &impl Fn() -> bool,
    ) -> Result<peer_store::ToolArtifactWindow, peer_store::ToolArtifactError> {
        if let Some(f) = self.1 {
            f.read_artifact(r, offset, len, cancel)
                .map_err(|_| peer_store::ToolArtifactError::Invalid)
        } else {
            ToolArtifactStore::new(self.0).read_window(c, r, offset, len, cancel)
        }
    }
}
fn present_artifact_read(
    store: Reader,
    conversation: &str,
    reference: &ToolArtifactRef,
    offset: u64,
    length: usize,
    cancel: &CancellationToken,
) -> Result<Value, HostError> {
    if reference.conversation_id != conversation {
        return Err(HostError("artifact_invalid"));
    }
    let window = store
        .read_window(conversation, reference, offset, length, &|| {
            cancel.is_cancelled()
        })
        .map_err(artifact_error)?;
    let bytes = match std::str::from_utf8(&window.bytes) {
        Ok(_) => window.bytes.as_slice(),
        Err(error) if error.error_len().is_none() => &window.bytes[..error.valid_up_to()],
        Err(_) => return Err(HostError("artifact_invalid")),
    };
    if !window.bytes.is_empty() && bytes.is_empty() {
        return Err(HostError("artifact_invalid"));
    }
    let content = std::str::from_utf8(bytes).map_err(|_| HostError("artifact_invalid"))?;
    let end = window.offset + bytes.len() as u64;
    let has_more = end < window.total_bytes;
    let total_chars = if window.offset == 0 && window.bytes.len() as u64 == window.total_bytes {
        char_count(&window.bytes)?
    } else {
        count_artifact_chars(&store, conversation, reference, cancel)?
    };
    Ok(json!({
        "content": content,
        "nativeContentRef": reference,
        "offset": window.offset,
        "bytes": bytes.len(),
        "length": content.chars().count(),
        "totalBytes": window.total_bytes,
        "totalChars": total_chars,
        "hasMore": has_more,
        "nextOffset": if has_more { json!(end) } else { Value::Null },
        "complete": window.complete && bytes.len() == window.bytes.len(),
    }))
}
impl CapabilityProvider for ToolArtifactProvider {
    fn manifests(&self) -> Vec<(String, Value)> {
        let v: Value = serde_json::from_str(include_str!(
            "../../../../packages/protocol/contracts/native-cli/tool-artifacts.json"
        ))
        .expect("compiled artifact manifest");
        let mut manifest = v["readerManifest"].clone();
        if self.0 {
            manifest["modeScopes"] = json!(["chat", "plan", "goal", "project_agent"]);
        }
        vec![("read_tool_result".into(), manifest)]
    }
    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        _workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        if capability != "local.tool-result.read" {
            return Err(HostError("tool_not_projected"));
        }
        validate_shape(&args, &["reference", "offset", "length"])?;
        let reference: ToolArtifactRef = serde_json::from_value(args["reference"].clone())
            .map_err(|_| HostError("artifact_invalid"))?;
        let offset = match args.get("offset") {
            None => 0,
            Some(v) => v.as_u64().ok_or(HostError("artifact_invalid"))?,
        };
        let length = bounded_read_length(args.get("length"))?;
        Ok(Box::new(ReadArtifact {
            args,
            reference,
            home: home.into(),
            offset,
            length,
            port: None,
        }))
    }
}
impl PreparedEffect for ReadArtifact {
    fn admission(&mut self, port: EffectAdmission) {
        self.port = Some(port);
    }
    fn args(&self) -> &Value {
        &self.args
    }
    fn permission(&self) -> ProviderPermission {
        ProviderPermission::Read
    }
    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, HostError> {
        Ok(vec![])
    }
    fn start(
        mut self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, HostError> {
        let conversation = call.conversation_id().to_owned();
        if self.reference.conversation_id != conversation {
            return Ok(Box::pin(async {
                EffectOutcome::not_dispatched("artifact_invalid")
            }));
        }
        let port = self
            .port
            .take()
            .ok_or(HostError("execution_admission_closed"))?;
        let home = self.home;
        let reference = self.reference;
        let offset = self.offset;
        let length = self.length;
        Ok(Box::pin(async move {
            let runtime = tokio::runtime::Handle::current();
            let task = tokio::task::spawn_blocking(move || -> Result<Value, HostError> {
                runtime.block_on(port.check())?;
                let output = present_artifact_read(
                    Reader(&home, call.foreground.as_ref()),
                    &conversation,
                    &reference,
                    offset,
                    length,
                    &cancel,
                )?;
                runtime.block_on(port.check())?;
                Ok(output)
            });
            match task.await {
                Ok(Ok(output)) => EffectOutcome {
                    status: "success",
                    output,
                    error: None,
                    artifacts: vec![],
                    ended: true,
                    materialization: None,
                    input_diagnostic: None,
                    not_dispatched: false,
                },
                Ok(Err(e)) => {
                    let mut out = EffectOutcome::failed(e.0);
                    if e.0 == "CANCELLED" {
                        out.status = "cancelled";
                    }
                    out
                }
                Err(_) => EffectOutcome::failed("artifact_unavailable"),
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_result_content::{ArchivePolicy, ToolOutputKind, publish_tool_output};
    use peer_store::ToolArtifactStore;

    fn home() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("conversations")).unwrap();
        std::fs::write(root.path().join("conversations/c.jsonl"), "{}").unwrap();
        root
    }

    #[test]
    fn read_tool_result_pages_a_large_snapshot_without_rearchiving() {
        let root = home();
        let cancel = CancellationToken::new();
        let body = "H".repeat(25_000);
        let original = json!({"ok": true, "pageId": "01d249b0-page", "format": "html_canvas", "content": body});
        let archived = publish_tool_output(
            ("read_page", "local.page.read"),
            root.path(),
            "c",
            json!({"status": "success", "output": original}),
            ToolOutputKind::Structured,
            ArchivePolicy::LargeOnly,
            &cancel,
        )
        .unwrap();
        assert_eq!(archived["output"]["kind"], "local_tool_result_ref");
        let reference: ToolArtifactRef =
            serde_json::from_value(archived["output"]["nativeContentRef"].clone()).unwrap();
        let stored = std::fs::read(
            ToolArtifactStore::new(root.path())
                .path("c", &reference)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&stored).unwrap(), original);

        let read = |offset: u64, requested: Option<u64>| {
            let length = bounded_read_length(requested.map(Value::from).as_ref()).unwrap();
            let page = present_artifact_read(
                Reader(root.path(), None),
                "c",
                &reference,
                offset,
                length,
                &cancel,
            )
            .unwrap();
            let envelope = json!({"status": "success", "output": page});
            let published = publish_tool_output(
                ("read_tool_result", "local.tool-result.read"),
                root.path(),
                "c",
                envelope,
                ToolOutputKind::Structured,
                ArchivePolicy::LargeOnly,
                &cancel,
            )
            .unwrap();
            let encoded = serde_json::to_string(&published).unwrap();
            assert!(!encoded.contains("local_tool_result_ref"));
            assert_eq!(published["output"]["content"], page["content"]);
            published["output"].clone()
        };

        let default_page = read(0, None);
        assert_eq!(default_page["offset"], 0);
        assert_eq!(default_page["bytes"], 4096);
        assert_eq!(default_page["length"], 4096);
        assert_eq!(default_page["hasMore"], true);
        assert_eq!(default_page["nextOffset"], 4096);
        assert_eq!(
            default_page["totalChars"],
            std::str::from_utf8(&stored).unwrap().chars().count() as u64
        );
        assert!(
            default_page["content"]
                .as_str()
                .unwrap()
                .starts_with("{\"ok\":true")
        );
        assert!(
            !default_page["content"]
                .as_str()
                .unwrap()
                .starts_with("{\"content\":")
        );

        let page_8k = read(0, Some(8000));
        assert_eq!(page_8k["bytes"], 8000);
        assert_eq!(page_8k["length"], 8000);
        assert_eq!(page_8k["hasMore"], true);

        let clamped = read(0, Some(30_000));
        assert_eq!(clamped["bytes"], 16_384);
        assert_eq!(clamped["length"], 16_384);
        assert_eq!(clamped["hasMore"], true);
        assert_eq!(
            bounded_read_length(Some(&json!(9_999_999))).unwrap(),
            16_384
        );
        assert!(bounded_read_length(Some(&json!(0))).is_err());

        let mut offset = 0u64;
        let mut assembled = Vec::new();
        loop {
            let page = read(offset, Some(8000));
            let content = page["content"].as_str().unwrap();
            assembled.extend_from_slice(content.as_bytes());
            assert_eq!(page["offset"], offset);
            assert_eq!(page["bytes"], content.len());
            if page["hasMore"] == false {
                assert!(page["nextOffset"].is_null());
                break;
            }
            offset = page["nextOffset"].as_u64().unwrap();
        }
        assert_eq!(assembled, stored);
        assert_eq!(
            serde_json::from_slice::<Value>(&assembled).unwrap(),
            original
        );
        assert!(
            present_artifact_read(
                Reader(root.path(), None),
                "foreign",
                &reference,
                0,
                4096,
                &cancel,
            )
            .is_err()
        );
    }
}
