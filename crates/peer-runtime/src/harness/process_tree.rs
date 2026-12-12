use super::CONTAINMENT_ID;
use rustix::process::{Pid, Signal, getuid, kill_process};
use std::{
    collections::{HashMap, HashSet},
    io,
    time::Duration,
};
use tokio::time::{Instant, sleep, timeout_at};

struct Process {
    pid: i32,
    parent: i32,
    group: i32,
    uid: u32,
    live: bool,
    start: String,
}

struct Snapshot {
    processes: Vec<Process>,
    marked: HashSet<i32>,
}

#[derive(Clone)]
pub(super) struct Marker {
    value: String,
    #[cfg(target_os = "macos")]
    prior: std::sync::Arc<HashSet<(u32, u64, u64)>>,
}

impl Marker {
    #[cfg(target_os = "macos")]
    fn needs_marker_scan(&self, identity: Option<(u32, u64, u64)>) -> bool {
        identity.is_none_or(|id| !self.prior.contains(&id))
    }

    pub(super) async fn before_spawn(value: &str) -> Self {
        Self {
            value: format!("{CONTAINMENT_ID}={value}"),
            #[cfg(target_os = "macos")]
            prior: tokio::task::spawn_blocking(|| {
                use libproc::processes::{ProcFilter, pids_by_type};
                let owned = pids_by_type(ProcFilter::ByUID {
                    uid: getuid().as_raw(),
                });
                owned
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(process_identity)
                    .collect::<HashSet<_>>()
            })
            .await
            .unwrap_or_default()
            .into(),
        }
    }
}

#[cfg(target_os = "macos")]
fn process_identity(pid: u32) -> Option<(u32, u64, u64)> {
    use libproc::{bsd_info::BSDInfo, proc_pid::pidinfo};
    let info = pidinfo::<BSDInfo>(pid as i32, 1).ok()?;
    (info.pbi_pid == pid).then_some((pid, info.pbi_start_tvsec, info.pbi_start_tvusec))
}

pub(super) struct Tree {
    leader: i32,
    marker: Marker,
    tracked: HashMap<i32, String>,
    initial_scan_failed: bool,
}

impl Tree {
    pub(super) async fn new(leader: u32, marker: &Marker, deadline: Instant) -> Self {
        let mut tree = Self {
            leader: leader as i32,
            marker: marker.clone(),
            tracked: HashMap::new(),
            initial_scan_failed: false,
        };
        tree.initial_scan_failed = match snapshot(&tree.marker, deadline).await {
            Ok(snapshot) => {
                tree.update(snapshot);
                false
            }
            Err(_) => true,
        };
        tree
    }

    fn update(&mut self, snapshot: Snapshot) {
        let uid = getuid().as_raw();
        let mut descendants = HashSet::from([self.leader]);
        loop {
            let previous = descendants.len();
            for process in &snapshot.processes {
                if process.uid == uid && descendants.contains(&process.parent) {
                    descendants.insert(process.pid);
                }
            }
            if descendants.len() == previous {
                break;
            }
        }

        self.tracked = snapshot
            .processes
            .into_iter()
            .filter(|p| {
                p.uid == uid
                    && p.live
                    && p.pid != self.leader
                    && (descendants.contains(&p.pid)
                        || p.group == self.leader
                        || snapshot.marked.contains(&p.pid)
                        || self.tracked.get(&p.pid) == Some(&p.start))
            })
            .map(|p| (p.pid, p.start))
            .collect();
    }

    pub(super) async fn stop(&mut self, deadline: Instant) -> io::Result<()> {
        self.signal(Signal::TERM);
        let force_at = Instant::now() + Duration::from_millis(35);
        loop {
            self.update(snapshot(&self.marker, deadline).await?);
            if self.tracked.is_empty() {
                return if self.initial_scan_failed {
                    Err(io::Error::other("runtime ancestry scan unavailable"))
                } else {
                    Ok(())
                };
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other("runtime descendants still live"));
            }
            self.signal(if Instant::now() >= force_at {
                Signal::KILL
            } else {
                Signal::TERM
            });
            sleep(Duration::from_millis(5)).await;
        }
    }

    fn signal(&self, signal: Signal) {
        for pid in self.tracked.keys().filter_map(|pid| Pid::from_raw(*pid)) {
            let _ = kill_process(pid, signal);
        }
    }
}

async fn snapshot(marker: &Marker, deadline: Instant) -> io::Result<Snapshot> {
    timeout_at(deadline, platform_snapshot(marker))
        .await
        .map_err(|_| io::Error::other("runtime descendant scan timed out"))?
}

#[cfg(target_os = "macos")]
async fn platform_snapshot(marker: &Marker) -> io::Result<Snapshot> {
    use libproc::{
        bsd_info::BSDInfo,
        proc_pid::pidinfo,
        processes::{ProcFilter, pids_by_type},
    };
    use sysinfo::{Pid as SystemPid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    // Seatbelt prevents executing the setuid /bin/ps. Query the same ancestry,
    // process groups, start identity and containment markers without privilege.
    let marker = marker.to_owned();
    tokio::task::spawn_blocking(move || {
        let uid = getuid().as_raw();
        let owned = pids_by_type(ProcFilter::ByUID { uid })?;
        // An identity already alive before the guardian spawned cannot be
        // its detached descendant. Keep all ancestry and process group checks.
        // Unknown identities and reused PIDs still require a marker scan.
        let ids: Vec<_> = owned
            .iter()
            .copied()
            .filter(|&pid| marker.needs_marker_scan(process_identity(pid)))
            .map(SystemPid::from_u32)
            .collect();
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&ids),
            false,
            ProcessRefreshKind::nothing().with_environ(UpdateKind::Always),
        );

        let mut processes = Vec::new();
        let mut marked = HashSet::new();
        for pid in owned {
            let Ok(info) = pidinfo::<BSDInfo>(pid as i32, 1) else {
                continue;
            };
            if info.pbi_uid != uid || info.pbi_pid != pid {
                continue;
            }
            let live = info.pbi_status != libc::SZOMB;
            if live
                && system
                    .process(SystemPid::from_u32(pid))
                    .is_some_and(|process| {
                        process.start_time() == info.pbi_start_tvsec
                            && process
                                .environ()
                                .iter()
                                .any(|entry| entry == marker.value.as_str())
                    })
            {
                marked.insert(pid as i32);
            }
            processes.push(Process {
                pid: pid as i32,
                parent: info.pbi_ppid as i32,
                group: info.pbi_pgid as i32,
                uid,
                live,
                start: format!("{}:{}", info.pbi_start_tvsec, info.pbi_start_tvusec),
            });
        }
        Ok(Snapshot { processes, marked })
    })
    .await
    .map_err(io::Error::other)?
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn only_exact_prelaunch_identities_skip_the_marker_scan() {
        let marker = Marker {
            value: "fixture".into(),
            prior: HashSet::from([(7, 42, 30)]).into(),
        };
        assert!(!marker.needs_marker_scan(Some((7, 42, 30))));
        assert!(marker.needs_marker_scan(Some((7, 42, 31))));
        assert!(marker.needs_marker_scan(Some((7, 43, 30))));
        assert!(marker.needs_marker_scan(Some((8, 42, 30))));
        assert!(marker.needs_marker_scan(None));
    }

    #[tokio::test]
    async fn seatbelt_snapshot_observes_process_groups_and_containment_markers() {
        let child = tokio::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", "(version 1) (allow default)"])
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "harness::tests::stop_reaps_group_and_marked_detached_descendant",
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(6), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(
            result.status.success(),
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
    }
}

#[cfg(target_os = "linux")]
async fn platform_snapshot(marker: &Marker) -> io::Result<Snapshot> {
    use std::{fs, io::Read, os::unix::fs::MetadataExt};
    let marker = marker.value.as_bytes().to_owned();
    tokio::task::spawn_blocking(move || {
        let uid = getuid().as_raw();
        let mut processes = Vec::new();
        let mut marked = HashSet::new();
        for entry in fs::read_dir("/proc")?.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok())
            else {
                continue;
            };
            let path = entry.path();
            let Ok(metadata) = path.metadata() else {
                continue;
            };
            if metadata.uid() != uid {
                continue;
            }
            let Ok(stat) = fs::read_to_string(path.join("stat")) else {
                continue;
            };
            let Some((_, fields)) = stat.rsplit_once(") ") else {
                continue;
            };
            let fields: Vec<_> = fields.split_ascii_whitespace().collect();
            let Some((parent, group, start)) = fields.get(1).and_then(|ppid| {
                Some((
                    ppid.parse().ok()?,
                    fields.get(2)?.parse().ok()?,
                    fields.get(19)?,
                ))
            }) else {
                continue;
            };
            let live = fields[0] != "Z" && fields[0] != "X";
            if live && let Ok(environ) = fs::File::open(path.join("environ")) {
                let mut buffer = Vec::new();
                if environ
                    .take(4 * 1024 * 1024)
                    .read_to_end(&mut buffer)
                    .is_ok()
                    && buffer.split(|byte| *byte == 0).any(|entry| entry == marker)
                {
                    marked.insert(pid);
                }
            }
            processes.push(Process {
                pid,
                parent,
                group,
                uid,
                live,
                start: (*start).to_owned(),
            });
        }
        Ok(Snapshot { processes, marked })
    })
    .await
    .map_err(io::Error::other)?
}

pub(super) fn collect_members(
    root: u32,
    members: &mut std::collections::BTreeMap<u32, u64>,
) -> Option<()> {
    let mut queue = vec![root];
    while let Some(parent) = queue.pop() {
        #[cfg(target_os = "macos")]
        let children =
            libproc::processes::pids_by_type(libproc::processes::ProcFilter::ByParentProcess {
                ppid: parent,
            })
            // Darwin can report a spurious errno on an empty child list.
            // Fall back only to this guardian's own process group and
            // still require the direct parent and creation identity below.
            .or_else(|_| {
                libproc::processes::pids_by_type(libproc::processes::ProcFilter::ByProgramGroup {
                    pgrpid: root,
                })
            })
            .ok()?;
        #[cfg(target_os = "linux")]
        let children = {
            let mut ids = Vec::<u32>::new();
            for task in std::fs::read_dir(format!("/proc/{parent}/task"))
                .ok()?
                .take(1024)
            {
                let children = std::fs::read_to_string(task.ok()?.path().join("children")).ok()?;
                ids.extend(
                    children
                        .split_ascii_whitespace()
                        .filter_map(|s| s.parse::<u32>().ok()),
                );
            }
            ids
        };
        for pid in children {
            if members.len() >= 256 {
                return None;
            }
            let Some((start, ppid)) = super::worker_process_identity(pid) else {
                continue;
            };
            if ppid == parent && start >= members[&parent] && members.insert(pid, start).is_none() {
                queue.push(pid);
            }
        }
        if super::worker_process_identity(parent)?.0 != members[&parent] {
            return None;
        }
    }
    Some(())
}
