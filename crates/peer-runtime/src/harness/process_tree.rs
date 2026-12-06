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

pub(super) struct Tree {
    leader: i32,
    marker: String,
    tracked: HashMap<i32, String>,
    initial_scan_failed: bool,
}

impl Tree {
    pub(super) async fn new(leader: u32, marker: &str, deadline: Instant) -> Self {
        let mut tree = Self {
            leader: leader as i32,
            marker: format!("{CONTAINMENT_ID}={marker}"),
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

async fn snapshot(marker: &str, deadline: Instant) -> io::Result<Snapshot> {
    timeout_at(deadline, platform_snapshot(marker))
        .await
        .map_err(|_| io::Error::other("runtime descendant scan timed out"))?
}

#[cfg(target_os = "macos")]
async fn platform_snapshot(marker: &str) -> io::Result<Snapshot> {
    async fn ps(args: &[&str]) -> io::Result<Vec<u8>> {
        let output = tokio::process::Command::new("/bin/ps")
            .env_clear()
            .env("LC_ALL", "C")
            .kill_on_drop(true)
            .args(args)
            .output()
            .await?;
        if !output.status.success() {
            return Err(io::Error::other("runtime process observation failed"));
        }
        Ok(output.stdout)
    }

    let uid = getuid().as_raw();
    let user = uid.to_string();
    // Collect ancestry and environment markers in the same process snapshot.
    // The previous two ps launches also raced PID exit/reuse while containing a turn.
    let output = ps(&[
        "-wwE",
        "-U",
        &user,
        "-o",
        "pid=,ppid=,pgid=,uid=,stat=,lstart=,command=",
    ])
    .await?;
    let mut marked = HashSet::new();
    let processes = String::from_utf8_lossy(&output)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let process = Process {
                pid: fields.next()?.parse().ok()?,
                parent: fields.next()?.parse().ok()?,
                group: fields.next()?.parse().ok()?,
                uid: fields.next()?.parse().ok()?,
                live: !fields.next()?.starts_with('Z'),
                // lstart under LC_ALL=C is weekday, month, day, time, year.
                start: fields.by_ref().take(5).collect::<Vec<_>>().join(" "),
            };
            if process.uid == uid && fields.any(|field| field == marker) {
                marked.insert(process.pid);
            }
            Some(process)
        })
        .collect();
    Ok(Snapshot { processes, marked })
}

#[cfg(target_os = "linux")]
async fn platform_snapshot(marker: &str) -> io::Result<Snapshot> {
    use std::{fs, io::Read, os::unix::fs::MetadataExt};
    let marker = marker.as_bytes().to_owned();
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
