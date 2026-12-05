//! Freeze the physical file selected for an upload and stage a private copy for Chromium.
use crate::{BrowserError, CancellationToken};
use same_file::Handle;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};
use tempfile::TempDir;

const MAX_UPLOAD_BYTES: u64 = 32 * 1024 * 1024;
const INVALID: BrowserError = BrowserError::TransferRequired;

fn canonical_file(path: &Path) -> Result<PathBuf, BrowserError> {
    if !path.is_absolute()
        || path
            .components()
            .any(|p| matches!(p, Component::ParentDir | Component::CurDir))
    {
        return Err(INVALID);
    }
    for p in path.ancestors() {
        let meta = fs::symlink_metadata(p).map_err(|_| INVALID)?;
        if meta.is_symlink() {
            return Err(INVALID);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err(INVALID);
            }
        }
    }
    fs::canonicalize(path).map_err(|_| INVALID)
}

pub struct UploadSelection {
    path: PathBuf,
    identity: Handle,
    version: String,
}
impl UploadSelection {
    /// Only file identity and metadata are inspected before the local decision.
    pub fn observe(path: &Path) -> Result<Self, BrowserError> {
        let path = canonical_file(path)?;
        let meta = fs::metadata(&path).map_err(|_| INVALID)?;
        if !meta.is_file() || meta.len() > MAX_UPLOAD_BYTES {
            return Err(INVALID);
        }
        let identity = Handle::from_path(&path).map_err(|_| INVALID)?;
        Ok(Self {
            path,
            identity,
            version: peer_store::file_stat_token(&meta),
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    fn current(&self, file: &File) -> Result<(), BrowserError> {
        if canonical_file(&self.path)? != self.path
            || Handle::from_path(&self.path).map_err(|_| INVALID)? != self.identity
            || Handle::from_file(file.try_clone().map_err(|_| INVALID)?).map_err(|_| INVALID)?
                != self.identity
            || peer_store::file_stat_token(&file.metadata().map_err(|_| INVALID)?) != self.version
        {
            return Err(INVALID);
        }
        Ok(())
    }
    pub(crate) fn stage(
        &self,
        profile: &Path,
        cancel: &CancellationToken,
    ) -> Result<(TempDir, PathBuf, Value), BrowserError> {
        let mut source = File::open(&self.path).map_err(|_| INVALID)?;
        self.current(&source)?;
        let directory = tempfile::Builder::new()
            .prefix("upload-")
            .tempdir_in(profile)
            .map_err(|_| INVALID)?;
        let path = directory.path().join(self.path.file_name().ok_or(INVALID)?);
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| INVALID)?;
        let mut total = 0;
        let mut digest = Sha256::new();
        let mut prefix = Vec::new();
        let mut buf = [0; 64 * 1024];
        loop {
            if cancel.is_cancelled() {
                return Err(BrowserError::Cancelled);
            }
            let n = source.read(&mut buf).map_err(|_| INVALID)?;
            if n == 0 {
                break;
            }
            digest.update(&buf[..n]);
            if prefix.len() < 512 {
                prefix.extend_from_slice(&buf[..n.min(512 - prefix.len())]);
            }
            total += n as u64;
            if total > MAX_UPLOAD_BYTES {
                return Err(INVALID);
            }
            output.write_all(&buf[..n]).map_err(|_| INVALID)?;
        }
        self.current(&source)?;
        if total != source.metadata().map_err(|_| INVALID)?.len() {
            return Err(INVALID);
        }
        Ok((
            directory,
            path,
            json!({"sha256":format!("{:x}",digest.finalize()),"bytes":total,"actualMime":sniff(&prefix),"sensitivityClass":"D3"}),
        ))
    }
}

use crate::{
    managed::ManagedTarget,
    supervisor::command,
    transport::{CdpTarget, Method},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, time::Duration};
use tokio::sync::{Mutex, mpsc};

const MAX_DOWNLOAD_BYTES: u64 = 16 * 1024 * 1024;
struct Download {
    _directory: TempDir,
    path: PathBuf,
    sha: String,
    bytes: u64,
    mime: &'static str,
    dangerous: bool,
    epoch: u64,
}
#[derive(Default)]
pub(crate) struct Downloads {
    active: Mutex<()>,
    frozen: Mutex<HashMap<String, Download>>,
}
fn sniff(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else if bytes.starts_with(b"%PDF-") {
        "application/pdf"
    } else if std::str::from_utf8(bytes).is_ok() && !bytes.contains(&0) {
        "text/plain"
    } else {
        "application/octet-stream"
    }
}
impl Download {
    fn inspect(
        directory: TempDir,
        guid: &str,
        name: &str,
        epoch: u64,
    ) -> Result<Self, BrowserError> {
        if !uuid::Uuid::parse_str(guid).is_ok_and(|u| u.to_string() == guid) {
            return Err(INVALID);
        }
        let path = canonical_file(&directory.path().join(guid))?;
        if path.parent() != Some(directory.path()) {
            return Err(INVALID);
        }
        let selected = UploadSelection::observe(&path)?;
        let file = File::open(&path).map_err(|_| INVALID)?;
        selected.current(&file)?;
        let mut bytes = Vec::new();
        (&file)
            .take(MAX_DOWNLOAD_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| INVALID)?;
        selected.current(&file)?;
        if bytes.len() as u64 > MAX_DOWNLOAD_BYTES {
            return Err(INVALID);
        }
        let mime = sniff(&bytes);
        // All candidates require a second user decision. Unknown binary or text
        // files can be scripts even with a misleading extension.
        let ext = Path::new(name)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let dangerous = matches!(
            ext.as_str(),
            "sh" | "command"
                | "dmg"
                | "pkg"
                | "exe"
                | "bat"
                | "cmd"
                | "ps1"
                | "msi"
                | "vbs"
                | "js"
                | "app"
                | "html"
                | "svg"
                | "jar"
                | "scr"
        ) || matches!(mime, "application/octet-stream" | "text/plain");
        Ok(Self {
            _directory: directory,
            path,
            sha: format!("{:x}", Sha256::digest(&bytes)),
            bytes: bytes.len() as u64,
            mime,
            dangerous,
            epoch,
        })
    }
}
impl ManagedTarget {
    fn download_params(&self, mut params: Value) -> Value {
        if !self.supervisor.context_id.is_empty() {
            params["browserContextId"] = json!(self.supervisor.context_id);
        }
        params
    }
    /// Downloads first complete in a new private directory. A separate approved call
    /// publishes the immutable result. The page's suggested filename is never used as a path.
    pub async fn download(&self, url: &str, c: &CancellationToken) -> Result<Value, BrowserError> {
        let _slot = self
            .downloads
            .active
            .try_lock()
            .map_err(|_| BrowserError::Busy)?;
        if self.downloads.frozen.lock().await.len() >= 4 {
            return Err(BrowserError::Busy);
        }
        self.proxy.check_request(url, "GET").await?;
        let dir = self.download_directory().await?;
        let (tx, mut events) = mpsc::channel(64);
        let watch = self.supervisor.watch_download(tx)?;
        let root = CdpTarget::Browser;
        let mut active_id = None;
        let result = async {
            command(
                &self.transport,
                &root,
                Method::SetDownload,
                self.download_params(json!({"behavior":"allowAndName","downloadPath":dir.path(),"eventsEnabled":true})),
                c,
            )
            .await?;
            let target = self
                .supervisor
                .documents()?
                .into_iter()
                .find(|d| d.main)
                .ok_or(BrowserError::Disconnected)?
                .target;
            let tree = command(&self.transport, &target, Method::FrameTree, json!({}), c).await?;
            let frame = tree["frameTree"]["frame"]["id"].as_str().ok_or(INVALID)?;
            let receipt = command(
                &self.transport,
                &target,
                Method::Navigate,
                json!({"url":url}),
                c,
            )
            .await?;
            if receipt["isDownload"] != true {
                return Err(INVALID);
            }
            let mut identity: Option<(String, String)> = None;
            while let Some(event) = events.recv().await {
                let guid = event["guid"].as_str().ok_or(INVALID)?;
                if uuid::Uuid::parse_str(guid).is_err() {
                    return Err(INVALID);
                }
                active_id = Some(guid.to_owned());
                if event.get("suggestedFilename").is_some() {
                    if identity.is_some() || event["url"] != url || event["frameId"] != frame {
                        return Err(INVALID);
                    }
                    identity = Some((
                        guid.into(),
                        event["suggestedFilename"]
                            .as_str()
                            .ok_or(INVALID)?
                            .to_string(),
                    ));
                } else {
                    let Some((expected, _)) = &identity else {
                        return Err(INVALID);
                    };
                    if expected != guid
                        || event["receivedBytes"].as_f64().unwrap_or(f64::INFINITY)
                            > MAX_DOWNLOAD_BYTES as f64
                        || event["totalBytes"].as_f64().unwrap_or(f64::INFINITY)
                            > MAX_DOWNLOAD_BYTES as f64
                    {
                        return Err(INVALID);
                    }
                    match event["state"].as_str() {
                        Some("completed") => return identity.ok_or(INVALID),
                        Some("inProgress") => {}
                        _ => return Err(INVALID),
                    }
                }
            }
            Err(BrowserError::Disconnected)
        };
        let capture = tokio::select! {biased;_=c.cancelled()=>Err(BrowserError::Cancelled),
        result=tokio::time::timeout(Duration::from_secs(25),result)=>result.map_err(|_|BrowserError::Timeout).and_then(|r|r)};
        // Restore deny mode even when an approved operation was interrupted.
        let reset = command(
            &self.transport,
            &root,
            Method::SetDownload,
            self.download_params(json!({"behavior":"deny","eventsEnabled":true})),
            &CancellationToken::new(),
        )
        .await;
        if capture.is_err()
            && let Some(id) = active_id
        {
            let _ = command(
                &self.transport,
                &root,
                Method::CancelDownload,
                self.download_params(json!({"guid":id})),
                &CancellationToken::new(),
            )
            .await;
        }
        drop(watch);
        if reset.is_err() {
            self.proxy.close().await;
            return Err(BrowserError::Unknown);
        }
        let (guid, name) = capture?;
        self.proxy.check_request(url, "GET").await?;
        let epoch = self.supervisor.document_epoch()?;
        let download = Download::inspect(dir, &guid, &name, epoch)?;
        let receipt = json!({"transferRef":guid,"sha256":download.sha,"bytes":download.bytes,"actualMime":download.mime,
            "extraConfirmationRequired":download.dangerous,"documentEpoch":epoch,"sensitivityClass":"D3"});
        self.downloads.frozen.lock().await.insert(guid, download);
        Ok(receipt)
    }

    pub async fn publish_download(
        &self,
        id: &str,
        digest: &str,
        store: &peer_store::ToolArtifactStore,
        confirm_executable: bool,
        authorize: impl FnOnce(
            u64,
        ) -> Result<
            peer_store::vault_rules::browser::BrowserImageGate,
            BrowserError,
        >,
        c: &CancellationToken,
    ) -> Result<Value, BrowserError> {
        let mut frozen = self.downloads.frozen.lock().await;
        let file = frozen.get(id).ok_or(INVALID)?;
        if file.sha != digest
            || file.epoch != self.supervisor.document_epoch()?
            || (file.dangerous && !confirm_executable)
            || c.is_cancelled()
        {
            return Err(INVALID);
        }
        let _original_grant = authorize(file.epoch)?;
        let source = UploadSelection::observe(&file.path)?;
        let input = File::open(&file.path).map_err(|_| INVALID)?;
        source.current(&input)?;
        let mut bytes = Vec::new();
        (&input)
            .take(MAX_DOWNLOAD_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| INVALID)?;
        source.current(&input)?;
        if bytes.len() as u64 != file.bytes || format!("{:x}", Sha256::digest(&bytes)) != file.sha {
            return Err(INVALID);
        }
        let artifact = store
            .publish_browser_download(&self.proxy.owner().conversation, &bytes, &|| {
                c.is_cancelled()
            })
            .map_err(|_| INVALID)?;
        if artifact.sha256 != file.sha {
            return Err(INVALID);
        }
        let receipt = json!({"published":true,"actualMime":file.mime,"sha256":file.sha,"bytes":file.bytes,"sensitivityClass":"D3","artifactRef":artifact});
        frozen.remove(id);
        Ok(receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_upload_rechecks_file_identity_before_creating_stage() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let stage = root.join("stage");
        fs::create_dir(&stage).unwrap();
        let source = root.join("selected.txt");
        fs::write(&source, b"approved fixture").unwrap();
        let selected = UploadSelection::observe(&source).unwrap();
        fs::rename(&source, root.join("original")).unwrap();
        fs::write(&source, b"replaced fixture").unwrap();
        assert!(matches!(
            selected.stage(&stage, &CancellationToken::new()),
            Err(BrowserError::TransferRequired)
        ));
        assert_eq!(fs::read_dir(&stage).unwrap().count(), 0);
        #[cfg(unix)]
        {
            fs::remove_file(&source).unwrap();
            std::os::unix::fs::symlink(root.join("original"), &source).unwrap();
            assert!(matches!(
                selected.stage(&stage, &CancellationToken::new()),
                Err(BrowserError::TransferRequired)
            ));
            assert_eq!(fs::read_dir(&stage).unwrap().count(), 0);
        }
    }
}
