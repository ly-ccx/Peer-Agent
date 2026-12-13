//! Authenticate the OS peer before revealing the descriptor token. The Core
//! owns the lifetime lock, stale-file removal and the last-client decision.
use super::*;
use std::{
    fs::{self, OpenOptions},
    os::fd::AsRawFd,
    os::unix::{
        ffi::OsStrExt,
        fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
        net::UnixStream,
    },
    path::Path,
};

fn reject() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "untrusted Core endpoint")
}
fn private(meta: &fs::Metadata) -> io::Result<()> {
    // SAFETY: geteuid has no preconditions.
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o777 != 0o600 {
        return Err(reject());
    }
    Ok(())
}
fn verify_peer(socket: &UnixStream, pid: i32) -> io::Result<()> {
    let mut actual = 0i32;
    let mut len = size_of_val(&actual) as libc::socklen_t;
    let mut path = [0u8; 4096];
    let (mut uid, mut gid) = (0, 0);
    let fd = socket.as_raw_fd();
    // SAFETY: fd is borrowed for all calls. The output buffers and lengths
    // match the Darwin LOCAL_PEERPID and proc_pidpath ABIs.
    unsafe {
        if libc::getpeereid(fd, &mut uid, &mut gid) != 0
            || uid != libc::geteuid()
            || libc::getsockopt(
                fd,
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&raw mut actual).cast(),
                &mut len,
            ) != 0
            || actual != pid
            || libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) <= 0
        {
            return Err(reject());
        }
    }
    let bytes = path.split(|b| *b == 0).next().unwrap_or_default();
    if Path::new(std::ffi::OsStr::from_bytes(bytes)).file_name() != Some("peer-native".as_ref()) {
        return Err(reject());
    }
    Ok(())
}
fn probe(path: &Path) -> io::Result<Option<(UnixStream, u32, V)>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let meta = file.metadata()?;
    private(&meta)?;
    if !meta.is_file() || meta.len() > 16384 {
        return Err(reject());
    }
    let d: V = serde_json::from_reader(file.take(16384)).map_err(|_| reject())?;
    let pid = d["pid"]
        .as_i64()
        .and_then(|p| i32::try_from(p).ok())
        .filter(|p| *p > 1)
        .ok_or_else(reject)?;
    let endpoint = Path::new(d["endpoint"].as_str().ok_or_else(reject)?);
    if d["version"] != 1
        || d["transport"] != "unix"
        || !endpoint.is_absolute()
        || d["authToken"].as_str().is_none_or(|s| s.trim().is_empty())
    {
        return Err(reject());
    }
    let meta = match fs::symlink_metadata(endpoint) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    private(&meta)?;
    if !meta.file_type().is_socket() {
        return Err(reject());
    }
    let socket = match UnixStream::connect(endpoint) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            return Ok(None);
        }
        other => other?,
    };
    verify_peer(&socket, pid)?;
    Ok(Some((socket, pid as u32, d["authToken"].clone())))
}
// A live owner can be between acquiring the Core lock and publishing
// its descriptor. Wait in that case instead of spawning a losing process.
fn locked(path: &Path) -> io::Result<bool> {
    let lock = match OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    match lock.try_lock() {
        Ok(()) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(err)) => Err(err),
    }
}
pub(super) fn connect(cmd: &mut Command, mut init: V) -> io::Result<Connection> {
    let descriptor = data_home()?.join("core-daemon.json");
    let mut child: Option<Child> = None;
    let mut attempted = false;
    for _ in 0..400 {
        if let Some((socket, pid, token)) = probe(&descriptor)? {
            let owner = match child.take() {
                Some(mut c) if c.id() != pid => {
                    // A racing launcher won. Reap our unsuccessful child only.
                    thread::spawn(move || {
                        let _ = c.wait();
                    });
                    None
                }
                owner => owner,
            };
            let lease = Lease::Daemon {
                pid,
                owner,
                disconnect: socket.try_clone()?,
            };
            init["authToken"] = token;
            return Ok((lease, Box::new(socket.try_clone()?), Box::new(socket), init));
        }
        if !attempted && !locked(&descriptor.with_file_name(".core-daemon.lock"))? {
            attempted = true;
            child = Some(cmd.stdin(Stdio::null()).stdout(Stdio::null()).spawn()?);
        }
        if let Some(c) = child.as_mut()
            && c.try_wait()?.is_some()
        {
            // Another launcher may have won Core's exclusive lifetime lock.
            child = None;
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err(io::Error::other("daemon unavailable"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::{
        fs::{PermissionsExt, symlink},
        net::UnixListener,
    };
    #[test]
    fn distrust_links_public_files_and_unrelated_listener() {
        let dir = std::env::temp_dir().join(crate::session::id());
        fs::create_dir(&dir).unwrap();
        let desc = dir.join("descriptor");
        let path = dir.join("s");
        let _server = UnixListener::bind(&path).unwrap();
        fs::write(&desc,json!({"version":1,"pid":std::process::id(),"authToken":"fixture","transport":"unix","endpoint":path}).to_string()).unwrap();
        let link = dir.join("link");
        symlink(&desc, &link).unwrap();
        assert!(probe(&link).is_err());
        for (file, socket) in [(0o644, 0o600), (0o600, 0o666), (0o600, 0o600)] {
            fs::set_permissions(&desc, fs::Permissions::from_mode(file)).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(socket)).unwrap();
            assert!(probe(&desc).is_err());
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
