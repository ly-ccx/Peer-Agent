//! OS observations of the complete recording-process tuple. Missing runtime
//! tokens, a bare PID, permission errors and a failed query are never death proof.
pub use peer_protocol::NativeProcessRecorder as Recorder;
#[cfg(target_os = "macos")]
mod mac;
mod recovery;
pub(crate) use recovery::stop_recorded_group;
#[cfg(target_os = "linux")]
use std::io::Read;
use std::time::Duration;

#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(crate) fn kill_process_tree(pid: u32) {
    #[cfg(unix)]
    {
        if let Some(group) = rustix::process::Pid::from_raw(pid as i32) {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if pid != 0 && pid <= i32::MAX as u32 {
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/T", "/PID", &pid.to_string()])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
    }
}

pub(crate) fn verify_spawned_process_group(
    pid: u32,
    invalid_code: &'static str,
) -> Result<(), crate::capability::CapabilityError> {
    #[cfg(unix)]
    {
        let pid = rustix::process::Pid::from_raw(pid as i32)
            .ok_or(crate::capability::CapabilityError(invalid_code))?;
        let proven = match rustix::process::getpgid(Some(pid)) {
            Ok(group) => group == pid,
            // Darwin returns ESRCH for an exited, unreaped child while ps
            // still observes its start identity. Preserve this owned launch
            // as running/unsettled; only the actual Child wait plus group
            // absence may later prove completion. This is no death proof.
            Err(rustix::io::Errno::SRCH) => true,
            Err(_) => false,
        };
        if !proven {
            return Err(crate::capability::CapabilityError(
                "native_process_group_unproven",
            ));
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        if pid == 0 || pid > i32::MAX as u32 {
            return Err(crate::capability::CapabilityError(invalid_code));
        }
        Ok(())
    }
}

pub(crate) fn group_absent(pid: u32) -> bool {
    #[cfg(unix)]
    {
        rustix::process::Pid::from_raw(pid as i32).is_some_and(|group| {
            rustix::process::test_kill_process_group(group) == Err(rustix::io::Errno::SRCH)
        })
    }
    #[cfg(windows)]
    {
        if pid == 0 || pid > i32::MAX as u32 {
            return false;
        }
        windows_process_snapshot(pid)
            .is_some_and(|sys| sys.process(sysinfo::Pid::from_u32(pid)).is_none())
    }
}

/// A reaped leader can leave descendants in its group until their reaper runs.
/// Both observations share one deadline and must succeed before reporting stop.
pub(crate) async fn stop_owned_group(
    child: &mut tokio::process::Child,
    pid: u32,
    budget: Duration,
) -> bool {
    use tokio::time::{Instant, sleep_until, timeout_at};

    let deadline = Instant::now() + budget;
    kill_process_tree(pid);
    let _ = child.start_kill();
    #[cfg(target_os = "macos")]
    mac::finish_group_signal(pid, deadline).await;
    if !timeout_at(deadline, child.wait())
        .await
        .is_ok_and(|result| result.is_ok())
    {
        return false;
    }
    while !group_absent(pid) {
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        sleep_until((now + Duration::from_millis(10)).min(deadline)).await;
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecorderProof {
    Alive,
    Dead,
    Reused,
    DifferentBoot,
    Unproven,
}
impl RecorderProof {
    pub fn allows_settlement(self) -> bool {
        matches!(self, Self::Dead | Self::Reused | Self::DifferentBoot)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Alive => "alive",
            Self::Dead => "dead",
            Self::Reused => "reused",
            Self::DifferentBoot => "different_boot",
            Self::Unproven => "unproven",
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum ProcessStart {
    Present(String),
    Absent,
    Unavailable,
}
pub struct RecorderObservation {
    pub boot_before: Option<String>,
    pub process: ProcessStart,
    pub boot_after: Option<String>,
}
// The value stays opaque in persisted v1 records. Only this OS Adapter can
// interpret its current version; old local-time display strings remain unknown.
fn macos_start(value: &str) -> Option<(u64, u64)> {
    let (sec, micros) = value.strip_prefix("macos-v2:")?.split_once(':')?;
    let sec = sec.parse::<u64>().ok()?;
    let micros = micros.parse::<u64>().ok()?;
    (sec > 0 && micros < 1_000_000 && value == format!("macos-v2:{sec}:{micros}"))
        .then_some((sec, micros))
}

const LEGACY_WINDOWS_BOOT_PREFIX: &str = "win-boottime:";
const WINDOWS_BOOT_PREFIX: &str = "win-boot-v2:";

fn windows_filetime(value: &str) -> Option<u64> {
    let ticks = value.parse::<u64>().ok()?;
    (ticks > 116_444_736_000_000_000 && value == ticks.to_string()).then_some(ticks)
}

/// Pure proof classifier over an actual host observation. A failed observation
/// is distinct from an observed missing process; boot changes during probing fail.
pub fn classify(recorded: &Recorder, observed: &RecorderObservation) -> RecorderProof {
    if !recorded.complete() {
        return RecorderProof::Unproven;
    }
    let Some(boot) = observed.boot_before.as_deref().filter(|s| !s.is_empty()) else {
        return RecorderProof::Unproven;
    };
    if observed.boot_after.as_deref() != Some(boot) {
        return RecorderProof::Unproven;
    }
    // The old Windows wall-clock-minus-uptime estimate is not comparable to
    // the OS boot timestamp. A format change must never prove another boot.
    if boot.starts_with(LEGACY_WINDOWS_BOOT_PREFIX)
        || recorded.boot_id.starts_with(LEGACY_WINDOWS_BOOT_PREFIX)
        || [boot, &recorded.boot_id].iter().any(|id| {
            id.strip_prefix(WINDOWS_BOOT_PREFIX)
                .is_some_and(|ticks| windows_filetime(ticks).is_none())
        })
    {
        return RecorderProof::Unproven;
    }
    if boot != recorded.boot_id {
        if boot.starts_with(WINDOWS_BOOT_PREFIX)
            && matches!(&observed.process, ProcessStart::Present(start) if start == &recorded.pid_start)
        {
            return RecorderProof::Unproven;
        }
        return RecorderProof::DifferentBoot;
    }
    match &observed.process {
        ProcessStart::Present(start)
            if start.starts_with("macos") || recorded.pid_start.starts_with("macos") =>
        {
            match (macos_start(&recorded.pid_start), macos_start(start)) {
                (Some(old), Some(current)) if old == current => RecorderProof::Alive,
                (Some(_), Some(_)) => RecorderProof::Reused,
                _ => RecorderProof::Unproven,
            }
        }
        ProcessStart::Present(start)
            if start.starts_with("win-v") || recorded.pid_start.starts_with("win-v") =>
        {
            let current = start.strip_prefix("win-v2:").and_then(windows_filetime);
            let previous = recorded
                .pid_start
                .strip_prefix("win-v2:")
                .and_then(windows_filetime);
            match (previous, current) {
                (Some(old), Some(new)) if old == new => RecorderProof::Alive,
                (Some(_), Some(_)) => RecorderProof::Reused,
                _ => RecorderProof::Unproven,
            }
        }
        ProcessStart::Present(start) if start == &recorded.pid_start => RecorderProof::Alive,
        ProcessStart::Present(start) if !start.is_empty() => RecorderProof::Reused,
        ProcessStart::Absent => RecorderProof::Dead,
        _ => RecorderProof::Unproven,
    }
}
#[cfg(target_os = "linux")]
fn bounded_file(path: &std::path::Path) -> Option<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(8193)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 8192 {
        return None;
    }
    String::from_utf8(bytes).ok()
}
#[cfg(any(target_os = "macos", windows))]
async fn command(
    path: &std::path::Path,
    args: &[&str],
    budget: Duration,
    configure: impl FnOnce(&mut tokio::process::Command),
) -> Option<String> {
    use tokio::io::AsyncReadExt;
    let mut command = tokio::process::Command::new(path);
    configure(&mut command);
    let mut child = command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let read = async {
        let mut bytes = Vec::new();
        (&mut stdout)
            .take(8193)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if bytes.len() > 8192 || !child.wait().await.ok()?.success() {
            return None;
        }
        String::from_utf8(bytes).ok()
    };
    match tokio::time::timeout(budget, read).await {
        Ok(Some(result)) => Some(result),
        Ok(None) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            None
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            None
        }
    }
}
async fn boot_id() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        bounded_file(std::path::Path::new("/proc/sys/kernel/random/boot_id"))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }
    #[cfg(target_os = "macos")]
    {
        let s = command(
            "/usr/sbin/sysctl".as_ref(),
            &["-n", "kern.boottime"],
            Duration::from_secs(2),
            |_| {},
        )
        .await?;
        let sec = s
            .split("sec = ")
            .nth(1)?
            .split(',')
            .next()?
            .trim()
            .parse::<u64>()
            .ok()?;
        let usec = s
            .split("usec = ")
            .nth(1)?
            .split('}')
            .next()?
            .trim()
            .parse::<u64>()
            .ok()?;
        Some(format!("boottime:{sec}.{usec}"))
    }
    #[cfg(windows)]
    {
        static BOOT: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
        // An OS process cannot survive a reboot. Reuse a successful query in
        // this process and allow a later observation to retry a failed query.
        BOOT.get_or_try_init(windows_boot_id).await.ok().cloned()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        None
    }
}

#[cfg(windows)]
async fn windows_boot_id() -> Result<String, ()> {
    // sysinfo's Windows boot_time subtracts a coarse tick count from a sampled
    // wall clock. Two observations can land on opposite sides of a second.
    let powershell = peer_store::windows_system_directory()
        .ok_or(())?
        .join("WindowsPowerShell/v1.0");
    let output = command(
        &powershell.join("powershell.exe"),
        &[
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(CimCmdlets\\Get-CimInstance -ClassName Win32_OperatingSystem -Property LastBootUpTime -ErrorAction Stop).LastBootUpTime.ToUniversalTime().ToFileTimeUtc().ToString([Globalization.CultureInfo]::InvariantCulture)",
        ],
        Duration::from_secs(10),
        |command| {
            command
                .creation_flags(CREATE_NO_WINDOW)
                .env("PSModulePath", powershell.join("Modules"));
        },
    )
    .await
    .ok_or(())?;
    let ticks = windows_filetime(output.trim()).ok_or(())?;
    Ok(format!("{WINDOWS_BOOT_PREFIX}{ticks}"))
}

#[cfg(windows)]
fn windows_process_start(pid: u32) -> Option<String> {
    if pid == 0 || pid > i32::MAX as u32 {
        return None;
    }
    let start = peer_store::windows_process_creation_filetime(pid)?.to_string();
    windows_filetime(&start).map(|_| format!("win-v2:{start}"))
}

#[cfg(windows)]
fn windows_process_snapshot(pid: u32) -> Option<sysinfo::System> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let current = Pid::from_u32(std::process::id());
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[Pid::from_u32(pid), current]),
        true,
        ProcessRefreshKind::nothing(),
    );
    // A failed enumeration and an absent target both produce no target row.
    // Require a known live process from this same enumeration as a witness.
    sys.process(current)?;
    Some(sys)
}
#[cfg(unix)]
fn confirmed_absent(pid: u32) -> bool {
    rustix::process::Pid::from_raw(pid as i32)
        .is_some_and(|pid| rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH))
}
async fn process_start(pid: u32) -> ProcessStart {
    if pid == 0 || pid > i32::MAX as u32 {
        return ProcessStart::Unavailable;
    }
    #[cfg(target_os = "linux")]
    {
        let path = std::path::PathBuf::from(format!("/proc/{pid}/stat"));
        match bounded_file(&path) {
            Some(s) => s
                .rsplit_once(')')
                .and_then(|(_, tail)| tail.split_whitespace().nth(19))
                .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                .map(|s| ProcessStart::Present(format!("linux:{s}")))
                .unwrap_or(ProcessStart::Unavailable),
            None if confirmed_absent(pid) => ProcessStart::Absent,
            None => ProcessStart::Unavailable,
        }
    }
    #[cfg(target_os = "macos")]
    {
        mac::process_start(pid)
    }
    #[cfg(windows)]
    {
        let Some(sys) = windows_process_snapshot(pid) else {
            return ProcessStart::Unavailable;
        };
        if sys.process(sysinfo::Pid::from_u32(pid)).is_none() {
            return ProcessStart::Absent;
        }
        windows_process_start(pid)
            .map(ProcessStart::Present)
            .unwrap_or(ProcessStart::Unavailable)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        ProcessStart::Unavailable
    }
}
pub async fn local_recorder(host_id: &str, acquired_at: &str) -> Option<Recorder> {
    process_recorder(std::process::id(), host_id, acquired_at).await
}
pub async fn process_recorder(pid: u32, host_id: &str, acquired_at: &str) -> Option<Recorder> {
    let boot = boot_id().await?;
    // The owner still holds its child handle even if the process already
    // exited and no longer appears in the Windows process enumeration.
    #[cfg(windows)]
    let pid_start = windows_process_start(pid)?;
    #[cfg(not(windows))]
    let ProcessStart::Present(pid_start) = process_start(pid).await else {
        return None;
    };
    if boot_id().await.as_deref() != Some(boot.as_str()) {
        return None;
    }
    let recorder = Recorder {
        boot_id: boot,
        pid,
        pid_start,
        host_id: host_id.into(),
        acquired_at: acquired_at.into(),
    };
    recorder.complete().then_some(recorder)
}
pub async fn prove(recorded: &Recorder) -> RecorderProof {
    if !recorded.complete() {
        return RecorderProof::Unproven;
    }
    let before = boot_id().await;
    let process = process_start(recorded.pid).await;
    classify(
        recorded,
        &RecorderObservation {
            boot_before: before,
            process,
            boot_after: boot_id().await,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_boot_estimates_and_disagreeing_live_identity_never_prove_reboot() {
        const CURRENT: &str = "win-boot-v2:134409888000000000";
        const PREVIOUS: &str = "win-boot-v2:134409887000000000";
        let recorded = Recorder {
            boot_id: CURRENT.into(),
            pid: 42,
            pid_start: "win-v2:134409889000000032".into(),
            host_id: "test".into(),
            acquired_at: "2026-12-05T00:00:00.000Z".into(),
        };
        let prove = |recorded: &Recorder, boot: &str, process| {
            classify(
                recorded,
                &RecorderObservation {
                    boot_before: Some(boot.into()),
                    boot_after: Some(boot.into()),
                    process,
                },
            )
        };
        let live = || ProcessStart::Present(recorded.pid_start.clone());
        assert_eq!(prove(&recorded, CURRENT, live()), RecorderProof::Alive);
        assert_eq!(prove(&recorded, PREVIOUS, live()), RecorderProof::Unproven);
        assert_eq!(
            prove(&recorded, PREVIOUS, ProcessStart::Absent),
            RecorderProof::DifferentBoot
        );
        assert_eq!(
            prove(&recorded, "win-boot-v2:0", ProcessStart::Absent),
            RecorderProof::Unproven
        );
        let legacy = Recorder {
            boot_id: "win-boottime:1796515200".into(),
            pid_start: "win-v1:1796515200".into(),
            ..recorded.clone()
        };
        assert_eq!(prove(&legacy, CURRENT, live()), RecorderProof::Unproven);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_independent_boot_observations_agree_across_tick_boundaries() {
        let first = windows_boot_id().await.expect("Windows boot timestamp");
        tokio::time::sleep(Duration::from_millis(30)).await;
        let second = windows_boot_id().await.expect("Windows boot timestamp");
        assert_eq!(first, second);
        let owner = local_recorder("test-windows", "2026-12-05T00:00:00.000Z")
            .await
            .expect("Windows recorder");
        assert_eq!(owner.boot_id, first);
        assert_eq!(prove(&owner).await, RecorderProof::Alive);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_can_record_a_quick_child_while_its_owner_holds_the_handle() {
        use std::os::windows::process::CommandExt;
        let mut child = std::process::Command::new(
            peer_store::windows_system_directory()
                .unwrap()
                .join("cmd.exe"),
        )
        .args(["/d", "/c", "exit", "0"])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .unwrap();
        let pid = child.id();
        assert!(child.wait().unwrap().success());
        let recorder = process_recorder(pid, "test-windows", "2026-12-05T00:00:00.000Z")
            .await
            .expect("the retained process handle keeps its creation time queryable");
        assert_eq!(recorder.pid, pid);
        assert!(recorder.pid_start.starts_with("win-v2:"));
    }

    #[test]
    fn macos_start_versions_and_invalid_values_never_masquerade_as_pid_reuse() {
        for (old, current, expected) in [
            (
                "macos:Tue Nov 17 23:50:38 2026",
                "macos-v2:1794959438:123456",
                RecorderProof::Unproven,
            ),
            (
                "macos:Tue Nov 17 23:50:38 2026",
                "macos:Tue Nov 17 23:50:38 2026",
                RecorderProof::Unproven,
            ),
            (
                "macos-v3:future",
                "macos-v2:1794959438:123456",
                RecorderProof::Unproven,
            ),
            (
                "macos-v2:1794959438:123456",
                "macos-v2:1794959438:123456",
                RecorderProof::Alive,
            ),
            (
                "macos-v2:1794959438:123456",
                "macos-v2:1794959438:123457",
                RecorderProof::Reused,
            ),
            (
                "macos-v2:1794959438:1000000",
                "macos-v2:1794959438:123456",
                RecorderProof::Unproven,
            ),
            (
                "macos-v2:0:1",
                "macos-v2:1794959438:123456",
                RecorderProof::Unproven,
            ),
            (
                "macos-v2:1794959438:123456",
                "macos-v2:1794959438:bad",
                RecorderProof::Unproven,
            ),
        ] {
            let recorder = Recorder {
                boot_id: "boot".into(),
                pid: 123,
                pid_start: old.into(),
                host_id: "host".into(),
                acquired_at: "at".into(),
            };
            let observation = RecorderObservation {
                boot_before: Some("boot".into()),
                process: ProcessStart::Present(current.into()),
                boot_after: Some("boot".into()),
            };
            assert_eq!(
                classify(&recorder, &observation),
                expected,
                "{old} -> {current}"
            );
        }
    }
    #[test]
    fn absence_requires_complete_tuple_and_available_stable_boot() {
        let r = Recorder {
            boot_id: "boot".into(),
            pid: 123,
            pid_start: "start".into(),
            host_id: "host".into(),
            acquired_at: "at".into(),
        };
        let observe = |boot: Option<&str>, process| RecorderObservation {
            boot_before: boot.map(str::to_owned),
            boot_after: boot.map(str::to_owned),
            process,
        };
        assert_eq!(
            classify(
                &r,
                &observe(Some("boot"), ProcessStart::Present("start".into()))
            ),
            RecorderProof::Alive
        );
        assert_eq!(
            classify(
                &r,
                &observe(Some("boot"), ProcessStart::Present("other".into()))
            ),
            RecorderProof::Reused
        );
        assert_eq!(
            classify(&r, &observe(Some("other"), ProcessStart::Unavailable)),
            RecorderProof::DifferentBoot
        );
        assert_eq!(
            classify(&r, &observe(Some("boot"), ProcessStart::Absent)),
            RecorderProof::Dead
        );
        assert_eq!(
            classify(&r, &observe(Some("boot"), ProcessStart::Unavailable)),
            RecorderProof::Unproven
        );
        assert_eq!(
            classify(&r, &observe(None, ProcessStart::Absent)),
            RecorderProof::Unproven
        );
        let mut incomplete = r.clone();
        incomplete.pid_start.clear();
        assert_eq!(
            classify(&incomplete, &observe(Some("boot"), ProcessStart::Absent)),
            RecorderProof::Unproven
        );
        let mut changed = observe(Some("boot"), ProcessStart::Absent);
        changed.boot_after = Some("other".into());
        assert_eq!(classify(&r, &changed), RecorderProof::Unproven);
    }
    #[tokio::test]
    async fn current_os_process_is_live_and_start_mismatch_is_reused() {
        let r = local_recorder("native-test-host", "2026-11-14T04:00:00.000Z")
            .await
            .expect("native recorder observation");
        assert_eq!(prove(&r).await, RecorderProof::Alive);
        let mut changed = r;
        changed.pid_start = if let Some((sec, micros)) = macos_start(&changed.pid_start) {
            format!("macos-v2:{}:{micros}", sec + 1)
        } else if let Some(ticks) = changed
            .pid_start
            .strip_prefix("win-v2:")
            .and_then(windows_filetime)
        {
            format!("win-v2:{}", ticks + 1)
        } else {
            "not-the-current-start".into()
        };
        assert_eq!(prove(&changed).await, RecorderProof::Reused);
    }
}
