//! Fixed, local, UID-filtered probe. No target, command, or environment from
//! the model enters argv. Match only identities collected by descriptor walk.
use super::*;
#[cfg(target_os = "macos")]
pub(super) async fn inspect(
    ids: &std::collections::HashMap<(u64, u64), PathBuf>,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Option<Vec<String>> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;
    let uid = rustix::process::getuid().as_raw();
    if uid == 0 || uid != rustix::process::geteuid().as_raw() {
        return None;
    }
    let probe = async {
        let mut child = tokio::process::Command::new("/usr/sbin/lsof")
            .env_clear()
            .current_dir("/")
            .args(["-nP", "-l", "-a", "-u", &uid.to_string(), "-FpcufDi"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let mut buf = Vec::new();
        child
            .stdout
            .take()?
            .take(4_194_305)
            .read_to_end(&mut buf)
            .await
            .ok()?;
        if buf.len() > 4_194_304 || !child.wait().await.ok()?.success() {
            return None;
        }
        let mut pid = None;
        let mut owner = None;
        let mut name = String::new();
        let mut dev = None;
        let mut found = std::collections::BTreeSet::new();
        for line in String::from_utf8_lossy(&buf).lines() {
            let Some((key, value)) = line.split_at_checked(1) else {
                continue;
            };
            match key {
                "p" => {
                    pid = value.parse::<u32>().ok();
                    owner = None;
                    name.clear();
                    dev = None;
                }
                "c" => {
                    name = value
                        .chars()
                        .filter(|c| c.is_alphanumeric() || "-_.".contains(*c))
                        .take(40)
                        .collect()
                }
                "u" => owner = value.parse::<u32>().ok(),
                "f" => dev = None,
                "D" => dev = u64::from_str_radix(value.trim_start_matches("0x"), 16).ok(),
                "i" if owner == Some(uid) => {
                    if let (Some(pid), Some(d), Ok(i)) = (pid, dev, value.parse::<u64>())
                        && pid != std::process::id()
                        && let Some(path) = ids.get(&(d, i))
                        && let Some(parent) = path.parent().and_then(|p| unix::directory(p).ok())
                        && let Some(leaf) = path.file_name()
                        && let Ok(stat) =
                            rustix::fs::statat(&parent, leaf, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
                        && stat.st_dev as u64 == d
                        && stat.st_ino == i
                        && (stat.st_nlink == 1
                            || rustix::fs::FileType::from_raw_mode(stat.st_mode)
                                == rustix::fs::FileType::Directory)
                    {
                        found.insert(format!("{}\t{name} {pid} · 占用中", path.display()));
                        if found.len() == 32 {
                            break;
                        }
                    }
                }
                _ => (),
            }
        }
        Some(found.into_iter().collect())
    };
    tokio::select! {_ = cancel.cancelled()=>None, r=tokio::time::timeout_at(deadline.into(),probe)=>r.ok().flatten()}
}
#[cfg(not(target_os = "macos"))]
pub(super) async fn inspect(
    _: &std::collections::HashMap<(u64, u64), PathBuf>,
    _: Instant,
    _: &CancellationToken,
) -> Option<Vec<String>> {
    None
}
