//! Temporary profiles and process trees are owned by the manager, including pending launches.
use crate::lease::ProfileLease;
use crate::named_profile::{NamedLease, ProfileCatalog};
use crate::{
    BrowserError, CancellationToken, TargetKind,
    egress::{OriginAdmission, Proxy},
    supervisor::CdpSupervisor,
    transport::{CdpTarget, CdpTransport, Method, WebSocketCdpTransport},
};
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use serde_json::json;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
#[cfg(unix)]
use tokio::io::AsyncWriteExt;
use tokio::sync::OnceCell;

type Result<T> = std::result::Result<T, BrowserError>;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct Owner {
    pub bot: String,
    pub conversation: String,
    pub target_key: String,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Headless,
    Headed,
}

pub struct ManagedTarget {
    pub(crate) transport: Arc<dyn CdpTransport>,
    pub supervisor: CdpSupervisor,
    pub(crate) proxy: Arc<Proxy>,
    pub(crate) snapshots: crate::observation::AxSnapshotEngine,
    pub visibility: Visibility,
    pub(crate) downloads: crate::transfer::Downloads,
    pub(crate) capture_gate: tokio::sync::Mutex<()>,
    process: tokio::sync::Mutex<ProcessReaper>,
}

impl ManagedTarget {
    pub fn guest_generation(&self) -> Option<&str> {
        self.transport.guest_generation()
    }
    pub fn desktop_connection(&self) -> Option<&str> {
        self.transport.desktop_connection()
    }
    pub async fn begin_observation(&self, cancel: &CancellationToken) -> Result<Option<String>> {
        self.transport.begin_observation(cancel).await
    }
    pub async fn finish_observation(
        &self,
        token: Option<&str>,
        tool_call: &str,
        epoch: u64,
        goal: Option<&serde_json::Value>,
        cancel: &CancellationToken,
    ) -> Result<Option<String>> {
        if self.supervisor.document_epoch()? != epoch {
            return Err(BrowserError::StaleElementRef);
        }
        if goal.is_some() && token.is_none() {
            return Err(BrowserError::GuiUnavailable);
        }
        if let Some(token) = token {
            return self
                .transport
                .finish_observation(token, tool_call, epoch, goal, cancel)
                .await;
        }
        Ok(None)
    }
    pub fn kind(&self) -> TargetKind {
        self.proxy.kind()
    }

    pub(crate) async fn download_directory(&self) -> Result<tempfile::TempDir> {
        let process = self.process.lock().await;
        let dir = process
            .profile
            .as_ref()
            .ok_or(BrowserError::TargetKindUnavailable)?
            .path();
        tempfile::Builder::new()
            .prefix("download-")
            .tempdir_in(dir)
            .map_err(|_| BrowserError::ProfileUnavailable)
    }
    pub(crate) async fn stage_upload(
        &self,
        selection: &crate::transfer::UploadSelection,
        cancel: &CancellationToken,
    ) -> Result<(tempfile::TempDir, PathBuf, serde_json::Value)> {
        let process = self.process.lock().await;
        let profile = process
            .profile
            .as_ref()
            .ok_or(BrowserError::TargetKindUnavailable)?;
        selection.stage(profile.path(), cancel)
    }
    pub fn bind_admission(&self, owner: &Owner, policy: Arc<dyn OriginAdmission>) -> Result<()> {
        self.proxy.bind_admission(owner, policy)
    }
    pub async fn pause_and_drain(&self, limit: Duration) -> Result<()> {
        // Close the dispatch gate on the first poll, before waiting for the listener.
        if self.kind() == TargetKind::EmbeddedWorkbench {
            return self.transport.pause_and_drain(limit).await;
        }
        let (drained, _) =
            tokio::join!(biased; self.transport.pause_and_drain(limit), self.proxy.close());
        drained
    }
    pub(crate) async fn retire_uncertain_input(&self) {
        // A partially delivered key or mouse chord cannot be reset by sending
        // more input after a stop. Only tear down this manager-owned process tree.
        self.proxy.close().await;
        let _ = self.process.lock().await.reap().await;
    }
    pub async fn disconnected(&self) {
        self.transport.disconnected().await;
    }
}

struct ProcessReaper {
    named: Option<NamedLease>,
    child: Option<Box<dyn ChildWrapper>>,
    profile: Option<ProfileLease>,
}
impl ProcessReaper {
    async fn reap(&mut self) -> Result<()> {
        if let Some(child) = self.child.as_mut() {
            let graceful_wait = if self.named.is_some() { 4000 } else { 400 };
            #[cfg(unix)]
            if let Some(mut guardian) = child.stdin().take()
                && self.named.is_some()
            {
                // Browser.close lets Chromium finish writing the persistent profile.
                // A Core crash still closes stdin without this explicit flush request.
                let _ = guardian.write_all(b"flush\n").await;
            }
            let wait = |time| tokio::time::sleep(Duration::from_millis(time));
            let clean = tokio::select! { status=child.wait()=>status.is_ok(), _=wait(graceful_wait)=>false };
            if !clean {
                #[cfg(unix)]
                {
                    let _ = child.signal(15);
                }
                if !matches!(
                    tokio::time::timeout(Duration::from_millis(250), child.wait()).await,
                    Ok(Ok(_))
                ) {
                    child
                        .start_kill()
                        .map_err(|_| BrowserError::CleanupIncomplete)?;
                    tokio::time::timeout(Duration::from_secs(4), child.wait())
                        .await
                        .map_err(|_| BrowserError::CleanupIncomplete)?
                        .map_err(|_| BrowserError::CleanupIncomplete)?;
                }
            }
        }
        self.child.take();
        self.named.take();
        if let Some(profile) = self.profile.take() {
            profile
                .close()
                .map_err(|_| BrowserError::CleanupIncomplete)?;
        }
        Ok(())
    }
}
impl Drop for ProcessReaper {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
            let profile = self.profile.take();
            let named = self.named.take();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    let _ = child.wait().await;
                    drop(profile);
                    drop(named);
                });
            } else if let Some(profile) = profile {
                // Recovery must prove the tree has exited before removing the lease.
                profile.keep();
            }
        }
    }
}

struct Slot {
    named_id: Option<String>,
    kind: TargetKind,
    visibility: Visibility,
    cancel: CancellationToken,
    launch: OnceCell<Arc<ManagedTarget>>,
    gate: tokio::sync::RwLock<()>,
}
#[derive(Default)]
pub struct TargetManager {
    slots: Mutex<HashMap<Owner, Arc<Slot>>>,
    #[cfg(test)]
    strict_hidpi_fixture: bool,
}
impl TargetManager {
    #[cfg(test)]
    pub(crate) fn strict_hidpi_fixture() -> Self {
        Self {
            strict_hidpi_fixture: true,
            ..Self::default()
        }
    }

    pub fn available() -> bool {
        executable().is_ok()
    }

    pub fn profile_kind(&self, profile: &str) -> Option<TargetKind> {
        self.slots
            .lock()
            .ok()?
            .values()
            .filter(|slot| !slot.cancel.is_cancelled())
            .filter_map(|slot| slot.launch.get())
            .find(|t| t.profile_id() == profile)
            .map(|t| t.kind())
    }
    /// Existing actions may never create a replacement for a closed or missing target.
    pub fn target(&self, owner: &Owner) -> Result<Arc<ManagedTarget>> {
        self.slots
            .lock()
            .expect("managed targets")
            .get(owner)
            .filter(|slot| !slot.cancel.is_cancelled())
            .and_then(|slot| slot.launch.get())
            .cloned()
            .ok_or(BrowserError::TargetKindUnavailable)
    }

    /// Storage root and owner are supplied by the host. No process receives a caller-selected profile.
    /// At Core startup, inspect only the managed profile root. Never launch or signal a browser.
    pub fn recover_after_restart(data_home: &Path) -> Result<()> {
        let parent = data_home.join("project-runtime");
        match fs::symlink_metadata(&parent) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Ok(m) if m.is_dir() && !m.is_symlink() => {
                crate::lease::recover_owned(&parent.join("browser-profiles"))
            }
            _ => Err(BrowserError::CleanupIncomplete),
        }
    }
    pub async fn open(
        &self,
        root: &Path,
        owner: Owner,
        kind: TargetKind,
        visibility: Visibility,
        cancel: &CancellationToken,
    ) -> Result<Arc<ManagedTarget>> {
        self.open_selected(root, owner, kind, visibility, None, cancel)
            .await
    }

    /// A named profile must be selected by the local user for this exact owner.
    pub async fn open_selected(
        &self,
        root: &Path,
        owner: Owner,
        kind: TargetKind,
        visibility: Visibility,
        named: Option<(&ProfileCatalog, &str, &str)>,
        cancel: &CancellationToken,
    ) -> Result<Arc<ManagedTarget>> {
        if named.is_some() && kind != TargetKind::ManagedIsolated {
            return Err(BrowserError::ProfileUnavailable);
        }
        if kind == TargetKind::ExplicitAttach
            || kind == TargetKind::EmbeddedWorkbench && visibility != Visibility::Headed
        {
            return Err(BrowserError::TargetKindUnavailable);
        }
        if [&owner.bot, &owner.conversation, &owner.target_key]
            .iter()
            .any(|id| id.is_empty() || id.len() > 200)
        {
            return Err(BrowserError::ProfileUnavailable);
        }
        let slot = self
            .slots
            .lock()
            .expect("managed targets")
            .entry(owner.clone())
            .or_insert_with(|| {
                Arc::new(Slot {
                    named_id: named.map(|(_, _, id)| id.to_owned()),
                    kind,
                    visibility,
                    cancel: CancellationToken::new(),
                    launch: OnceCell::new(),
                    gate: Default::default(),
                })
            })
            .clone();
        let _admission = slot.gate.write().await;
        if slot.named_id.as_deref() != named.map(|(_, _, id)| id)
            || slot.kind != kind
            || slot.visibility != visibility
            || slot.cancel.is_cancelled()
        {
            return Err(BrowserError::TargetKindUnavailable);
        }
        let target = tokio::select! {biased;
            _=cancel.cancelled()=>Err(BrowserError::Cancelled),
            _=slot.cancel.cancelled()=>Err(BrowserError::Cancelled),
            result=slot.launch.get_or_try_init(|| async { if kind == TargetKind::EmbeddedWorkbench {self.attach(root, &owner, &slot.cancel).await} else {self.launch(root, visibility, &owner, named).await} })=>result.cloned(),
        };
        if target.is_err() && slot.launch.get().is_none() {
            slot.cancel.cancel();
            self.slots
                .lock()
                .expect("managed targets")
                .retain(|_, stored| !Arc::ptr_eq(stored, &slot));
        }
        target
    }
    pub async fn open_external(
        &self,
        owner: Owner,
        tab: &crate::explicit_attach::SelectedTab,
        cancel: &CancellationToken,
    ) -> Result<Arc<ManagedTarget>> {
        let slot = Arc::new(Slot {
            kind: TargetKind::ExplicitAttach,
            visibility: Visibility::Headed,
            named_id: None,
            cancel: tab.connection(),
            launch: OnceCell::new(),
            gate: Default::default(),
        });
        {
            let mut guard = self.slots.lock().expect("managed targets");
            guard.retain(|_, value| {
                value.kind != TargetKind::ExplicitAttach || !value.cancel.is_cancelled()
            });
            if guard.contains_key(&owner) {
                return Err(BrowserError::Busy);
            }
            guard.insert(owner.clone(), slot.clone());
        }
        let _admission = slot.gate.read().await;
        let opened = async {
            tab.verify(cancel).await?;
            let profile_id = format!("attached-{}", uuid::Uuid::new_v4());
            let proxy = Arc::new(Proxy::external(
                owner.clone(),
                profile_id,
                tab.origin.clone(),
            ));
            let supervisor = CdpSupervisor::start_embedded(
                tab.transport.clone(),
                proxy.clone(),
                tab.target_id.clone(),
                Duration::ZERO,
            )
            .await?;
            Ok(Arc::new(ManagedTarget {
                transport: tab.transport.clone(),
                supervisor,
                proxy,
                snapshots: Default::default(),
                downloads: Default::default(),
                capture_gate: Default::default(),
                visibility: Visibility::Headed,
                process: tokio::sync::Mutex::new(ProcessReaper {
                    child: None,
                    profile: None,
                    named: None,
                }),
            }))
        };
        let result = tokio::select! {biased;_=cancel.cancelled()=>Err(BrowserError::Cancelled),_=slot.cancel.cancelled()=>Err(BrowserError::Disconnected),result=slot.launch.get_or_try_init(||opened)=>result.cloned()};
        if result.is_err() {
            tab.disconnect();
            self.slots
                .lock()
                .expect("managed targets")
                .retain(|_, stored| !Arc::ptr_eq(stored, &slot));
        }
        result
    }
    pub async fn close_all(&self) -> Result<()> {
        let owners: Vec<_> = self
            .slots
            .lock()
            .expect("managed targets")
            .keys()
            .cloned()
            .collect();
        let mut result = Ok(());
        for owner in owners {
            if let Err(error) = self.close(&owner).await {
                result = Err(error);
            }
        }
        result
    }
    pub async fn close(&self, owner: &Owner) -> Result<()> {
        let slot = self
            .slots
            .lock()
            .expect("managed targets")
            .get(owner)
            .cloned();
        let Some(slot) = slot else { return Ok(()) };
        slot.cancel.cancel();
        let _exclusive = slot.gate.write().await;
        if let Some(target) = slot.launch.get() {
            target.proxy.close().await;
            // Closing the owned process is the final fallback even when the protocol has disconnected.
            let control = if target.kind() != TargetKind::ManagedIsolated {
                target.transport.unbind().await
            } else {
                let _ = target
                    .transport
                    .call(
                        &CdpTarget::Browser,
                        Method::Close,
                        json!({}),
                        &CancellationToken::new(),
                        Duration::from_millis(250),
                    )
                    .await;
                Ok(())
            };
            target.process.lock().await.reap().await?;
            control?;
        }
        self.slots
            .lock()
            .expect("managed targets")
            .retain(|_, value| !Arc::ptr_eq(value, &slot));
        Ok(())
    }
}

pub(crate) fn executable() -> Result<PathBuf> {
    if let Some(explicit) = std::env::var_os("PEER_BROWSER_EXECUTABLE") {
        let path = PathBuf::from(explicit);
        return path
            .is_absolute()
            .then_some(path)
            .filter(|p| p.is_file())
            .ok_or(BrowserError::BrowserUnavailable);
    }
    let mut candidates = Vec::new();
    #[cfg(target_os = "macos")]
    for (app, bin) in [
        ("Google Chrome for Testing", "Google Chrome for Testing"),
        ("Google Chrome", "Google Chrome"),
        ("Chromium", "Chromium"),
        ("Microsoft Edge", "Microsoft Edge"),
    ] {
        candidates.push(Path::new("/Applications").join(format!("{app}.app/Contents/MacOS/{bin}")));
    }
    #[cfg(windows)]
    for suffix in [
        "Google/Chrome for Testing/Application/chrome.exe",
        "Google/Chrome/Application/chrome.exe",
        "Chromium/Application/chrome.exe",
        "Microsoft/Edge/Application/msedge.exe",
    ] {
        for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(std::env::var_os)
        {
            candidates.push(PathBuf::from(root).join(suffix));
        }
    }
    for name in [
        "chrome-for-testing",
        "google-chrome",
        "chromium",
        "chromium-browser",
        "microsoft-edge",
        "chrome-headless-shell",
    ] {
        if let Some(path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path).filter(|p| p.is_absolute()) {
                candidates.push(dir.join(name));
            }
        }
    }
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .ok_or(BrowserError::BrowserUnavailable)
}

impl TargetManager {
    async fn attach(
        &self,
        home: &Path,
        owner: &Owner,
        cancel: &CancellationToken,
    ) -> Result<Arc<ManagedTarget>> {
        let directory = home.join("project-runtime/browser-profiles");
        fs::create_dir_all(&directory).map_err(|_| BrowserError::ProfileUnavailable)?;
        let staging = ProfileLease::create(&directory)?;
        let profile = staging
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(BrowserError::ProfileUnavailable)?
            .to_owned();
        let began = tokio::time::Instant::now();
        let bridge = Arc::new(
            crate::host_bridge::HostBridgeCdpTransport::attach(home, owner, &profile, cancel)
                .await?,
        );
        let root_id = bridge.root_id().to_owned();
        let proxy = Arc::new(Proxy::embedded(owner.clone(), profile));
        let supervisor =
            CdpSupervisor::start_embedded(bridge.clone(), proxy.clone(), root_id, began.elapsed())
                .await?;
        Ok(Arc::new(ManagedTarget {
            transport: bridge,
            proxy,
            supervisor,
            snapshots: Default::default(),
            downloads: Default::default(),
            capture_gate: Default::default(),
            visibility: Visibility::Headed,
            process: tokio::sync::Mutex::new(ProcessReaper {
                child: None,
                named: None,
                profile: Some(staging),
            }),
        }))
    }
    async fn launch(
        &self,
        root: &Path,
        visibility: Visibility,
        owner: &Owner,
        named: Option<(&ProfileCatalog, &str, &str)>,
    ) -> Result<Arc<ManagedTarget>> {
        #[cfg(target_os = "linux")]
        if visibility == Visibility::Headed
            && std::env::var_os("DISPLAY").is_none()
            && std::env::var_os("WAYLAND_DISPLAY").is_none()
        {
            return Err(BrowserError::GuiUnavailable);
        }
        let exe = executable()?;
        fs::create_dir_all(root).map_err(|_| BrowserError::ProfileUnavailable)?;
        crate::lease::recover(root).await?;
        let root = fs::canonicalize(root).map_err(|_| BrowserError::ProfileUnavailable)?;
        let profile = ProfileLease::create(&root)?;
        let (named_lease, profile_id) = if let Some((catalog, workspace, id)) = named {
            (
                Some(catalog.acquire(workspace, &owner.bot, id)?),
                id.to_owned(),
            )
        } else {
            (
                None,
                profile
                    .path()
                    .file_name()
                    .and_then(|v| v.to_str())
                    .ok_or(BrowserError::ProfileUnavailable)?
                    .to_owned(),
            )
        };
        let mut process = ProcessReaper {
            child: None,
            profile: Some(profile),
            named: named_lease,
        };
        let dir = process
            .named
            .as_ref()
            .map(NamedLease::directory)
            .unwrap_or_else(|| process.profile.as_ref().expect("new lease").path());
        let port_file = dir.join("DevToolsActivePort");
        if named.is_some() {
            match fs::remove_file(&port_file) {
                Ok(()) => (),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(_) => return Err(BrowserError::ProfileUnavailable),
            }
        }
        let proxy = Arc::new(Proxy::bind(owner.clone(), profile_id).await?);
        // The guardian is the process-group leader. EOF on its private stdin is an
        // OS-owned Core death notification. Chromium never inherits that descriptor.
        // Arguments are passed through as separate OS strings, never as shell source.
        #[cfg(unix)]
        let program = Path::new("/bin/sh");
        #[cfg(windows)]
        let program = &exe;
        let mut command = CommandWrap::with_new(program, |cmd| {
            #[cfg(unix)]
            cmd.arg("-c")
                .arg(
                    r#"IFS= read -r ready || exit 0
[ "$ready" = start ] || exit 1
"$@" </dev/null &
browser=$!
trap '' TERM
IFS= read -r closed || :
if [ "$closed" = flush ]; then wait "$browser"; fi
kill -TERM "-$$"
/bin/sleep 0.2
kill -KILL "-$$"
"#,
                )
                .arg("peer-browser-guardian")
                .arg(&exe);
            let mut argument = std::ffi::OsString::from("--user-data-dir=");
            argument.push(dir);
            cmd.arg(argument).args([
                "--remote-debugging-port=0",
                "--remote-debugging-address=127.0.0.1",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-sync",
                "--disable-extensions",
                "--disable-component-update",
                "--disable-default-apps",
                "--disable-quic",
                "--disable-breakpad",
                "--disable-crash-reporter",
                "--disable-features=MediaRouter",
                "--no-pings",
                "--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1",
                "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
                "--disable-http2",
                "--dns-prefetch-disable",
                "--proxy-bypass-list=<-loopback>",
            ]);
            cmd.arg(format!(
                "--proxy-server=http://{}",
                proxy.address.expect("bound managed proxy")
            ));
            #[cfg(test)]
            if self.strict_hidpi_fixture {
                cmd.args([
                    "--force-device-scale-factor=2",
                    "--window-size=1600,1000",
                    "--enable-features=StrictOriginIsolation",
                ]);
            }
            if visibility == Visibility::Headless {
                cmd.arg("--headless=new");
            }
            #[cfg(unix)]
            cmd.stdin(Stdio::piped());
            #[cfg(windows)]
            cmd.stdin(Stdio::null());
            cmd.arg("about:blank")
                .stdout(Stdio::null())
                .stderr(Stdio::null());
        });
        command.wrap(KillOnDrop);
        #[cfg(unix)]
        command.wrap(process_wrap::tokio::ProcessGroup::leader());
        #[cfg(windows)]
        command.wrap(process_wrap::tokio::JobObject);
        process.child = Some(
            command
                .spawn()
                .map_err(|_| BrowserError::BrowserUnavailable)?,
        );
        let child = process.child.as_mut().expect("spawned browser");
        process
            .profile
            .as_mut()
            .expect("registered lease")
            .started(child.id().ok_or(BrowserError::BrowserUnavailable)?)?;
        if let Some(lease) = process.named.as_ref() {
            lease.started(child.id().ok_or(BrowserError::BrowserUnavailable)?)?;
        }
        #[cfg(unix)]
        child
            .stdin()
            .as_mut()
            .ok_or(BrowserError::BrowserUnavailable)?
            .write_all(b"start\n")
            .await
            .map_err(|_| BrowserError::BrowserUnavailable)?;
        let connected = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if process
                    .child
                    .as_mut()
                    .expect("spawned browser")
                    .try_wait()
                    .map_err(|_| BrowserError::Disconnected)?
                    .is_some()
                {
                    return Err(if visibility == Visibility::Headed {
                        BrowserError::GuiUnavailable
                    } else {
                        BrowserError::BrowserUnavailable
                    });
                }
                if let Ok(meta) = fs::symlink_metadata(&port_file)
                    && meta.is_file()
                    && meta.len() < 512
                    && let Ok(text) = fs::read_to_string(&port_file)
                {
                    let mut lines = text.lines();
                    if let (Some(port), Some(path)) =
                        (lines.next().and_then(|p| p.parse().ok()), lines.next())
                    {
                        proxy.protect(port);
                        return WebSocketCdpTransport::connect(port, path).await;
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .map_err(|_| BrowserError::Timeout)?;
        let transport = Arc::new(connected?);
        let supervisor = if named.is_some() {
            CdpSupervisor::start_persistent(transport.clone(), proxy.clone()).await?
        } else {
            CdpSupervisor::start(transport.clone(), proxy.clone()).await?
        };
        Ok(Arc::new(ManagedTarget {
            transport,
            proxy,
            supervisor,
            snapshots: Default::default(),
            downloads: Default::default(),
            capture_gate: Default::default(),
            visibility,
            process: tokio::sync::Mutex::new(process),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "30 real Chromium sessions with a pending renderer receipt"]
    async fn drains_inflight_renderer_write_before_returning_paused() {
        let root = tempfile::tempdir().unwrap();
        let manager = TargetManager::default();
        let owner = Owner {
            bot: "drain-bot".into(),
            conversation: "drain-conversation".into(),
            target_key: "page".into(),
        };
        let cancel = CancellationToken::new();
        let limit = Duration::from_secs(2);
        let mut samples = Vec::new();
        for _ in 0..30 {
            let target = manager
                .open(
                    root.path(),
                    owner.clone(),
                    TargetKind::ManagedIsolated,
                    Visibility::Headless,
                    &cancel,
                )
                .await
                .unwrap();
            let page = target
                .supervisor
                .documents()
                .unwrap()
                .into_iter()
                .find(|doc| doc.main)
                .unwrap()
                .target;
            let write = target.transport.call(&page, Method::Evaluate,
                json!({"expression":"globalThis.drainStarted = true; new Promise(r => setTimeout(() => r('completed'), 120))", "awaitPromise":true, "returnByValue":true}),
                &cancel, limit);
            let pause = async {
                tokio::time::timeout(limit, async {
                    loop {
                        let probe = target.transport.call(&page, Method::Evaluate,
                            json!({"expression":"globalThis.drainStarted === true","returnByValue":true}), &cancel, limit).await.unwrap();
                        if probe["result"]["value"] == true { break; }
                        tokio::task::yield_now().await;
                    }
                }).await.unwrap();
                let start = tokio::time::Instant::now();
                target
                    .pause_and_drain(Duration::from_millis(300))
                    .await
                    .unwrap();
                start.elapsed().as_micros()
            };
            let (result, elapsed) = tokio::join!(write, pause);
            assert_eq!(result.unwrap()["result"]["value"], "completed");
            let blocked = target
                .transport
                .call(
                    &page,
                    Method::Navigate,
                    json!({"url":"about:blank#unexpected"}),
                    &cancel,
                    limit,
                )
                .await;
            assert_eq!(blocked, Err(BrowserError::Paused));
            let tree = target
                .transport
                .call(&page, Method::FrameTree, json!({}), &cancel, limit)
                .await
                .unwrap();
            assert_eq!(tree["frameTree"]["frame"]["url"], "about:blank");
            samples.push(elapsed);
            manager.close(&owner).await.unwrap();
            assert_eq!(root.path().read_dir().unwrap().count(), 0);
        }
        println!("inflight_drain_us={}", json!(samples));
    }
    #[tokio::test]
    #[ignore = "requires an installed Chromium executable"]
    async fn managed_chromium_single_flight_and_drain() {
        let root = tempfile::tempdir().unwrap();
        let manager = TargetManager::default();
        let owner = Owner {
            bot: "fixture-bot".into(),
            conversation: "fixture-turn".into(),
            target_key: "page".into(),
        };
        let cancel = CancellationToken::new();
        let open = || {
            manager.open(
                root.path(),
                owner.clone(),
                TargetKind::ManagedIsolated,
                Visibility::Headless,
                &cancel,
            )
        };
        let (a, b) = tokio::join!(open(), open());
        let a = a.unwrap();
        assert!(Arc::ptr_eq(&a, &b.unwrap()));
        assert_eq!(root.path().read_dir().unwrap().count(), 1);
        assert!(a.supervisor.document_epoch().unwrap() > 0);
        let limit = Duration::from_secs(3);
        let version = a
            .transport
            .call(
                &CdpTarget::Browser,
                Method::Version,
                json!({}),
                &cancel,
                limit,
            )
            .await
            .unwrap();
        assert!(
            version["product"]
                .as_str()
                .is_some_and(|product| product.contains("Chrome"))
        );
        assert_eq!(
            a.transport
                .call(
                    &CdpTarget::Browser,
                    Method::AxTree,
                    json!({}),
                    &cancel,
                    limit
                )
                .await,
            Err(BrowserError::UnsupportedCapability)
        );
        let stopped = CancellationToken::new();
        stopped.cancel();
        assert_eq!(
            a.transport
                .call(
                    &CdpTarget::Browser,
                    Method::Version,
                    json!({}),
                    &stopped,
                    limit
                )
                .await,
            Err(BrowserError::Cancelled)
        );
        a.transport.pause_and_drain(limit).await.unwrap();
        assert_eq!(
            a.transport
                .call(
                    &CdpTarget::Browser,
                    Method::CreateTarget,
                    json!({"url":"about:blank"}),
                    &cancel,
                    limit
                )
                .await,
            Err(BrowserError::Paused)
        );
        manager.close(&owner).await.unwrap();
        tokio::time::timeout(limit, a.transport.disconnected())
            .await
            .unwrap();
        assert_eq!(root.path().read_dir().unwrap().count(), 0);
    }
}
