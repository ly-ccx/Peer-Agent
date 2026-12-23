//! An external write is a single leaf under an existing, verified parent.
//! It never extends the roots of any process or subsequent provider call.
use super::*;

pub(super) fn candidate(
    workspace: &Path,
    home: &Path,
    raw: &str,
    cleanup: bool,
) -> Result<PathBuf, HostError> {
    let denied = HostError("write_scope_denied");
    // This check also covers the external worker and Trash providers, where
    // the verified checkout may arrive without a task repository handle.
    let home_root = home.canonicalize().map_err(|_| denied)?;
    let execution_root = workspace.canonicalize().map_err(|_| denied)?;
    if execution_root.starts_with(home_root.join("goal-plans/worktrees"))
        || !Path::new(raw).is_absolute()
        || raw.trim() != raw
        || raw.contains("..")
        || raw.contains(['*', '?', '[', ']'])
        || raw.len() > 4096
    {
        return Err(denied);
    }
    let path = super::super::local_access::literal(workspace, raw)?;
    let parent = path.parent().ok_or(denied)?;
    let lower = path.to_string_lossy().to_lowercase();
    if (!cleanup && path.starts_with(workspace))
        || super::super::local_access::private(&path, home)
        || parent.parent().is_none()
        || parent.canonicalize().as_deref().ok() != Some(parent)
        || std::env::home_dir().as_deref() == Some(parent)
        || [
            "/system",
            "/usr",
            "/library",
            "/applications",
            "/bin",
            "/sbin",
            "/etc",
            "/private/etc",
            "/private/var/db",
            "/opt",
            "/boot",
            "/root",
        ]
        .iter()
        .any(|p| Path::new(&lower).starts_with(p))
        || path
            .file_name()
            .is_none_or(|n| n.to_string_lossy().starts_with('.'))
        || target::resolve_write(workspace, raw)? != path
    {
        return Err(denied);
    }
    Ok(path)
}

#[cfg(unix)]
pub(super) fn freeze(path: &Path, args: &Value) -> Result<Value, HostError> {
    use std::os::unix::fs::MetadataExt;
    let changed = HostError("file_changed");
    let dir = target::directory(path.parent().ok_or(changed)?)?;
    let m = dir.metadata().map_err(|_| changed)?;
    let leaf = path.file_name().ok_or(changed)?;
    let (action, prior) = match rustix::fs::statat(
        &dir,
        leaf,
        rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
    ) {
        Err(rustix::io::Errno::NOENT) => ("create", Value::Null),
        Ok(_) => {
            let mut file = open_child(&dir, path)?;
            let meta = file.metadata().map_err(|_| changed)?;
            let (_, hash) = read_handle(&mut file)?;
            (
                "modify",
                json!({"device":meta.dev().to_string(),"id":meta.ino().to_string(),"sha256":hash,"length":meta.len()}),
            )
        }
        _ => return Err(changed),
    };
    let bytes = args["content"].as_str().map(str::len);
    let mut plan = json!({"version":1,"method":"write","items":[{"path":path,"action":action,"bytes":bytes,"prior":prior}],"totalBytes":bytes,"directory":path.parent(),"device":m.dev().to_string(),"directoryId":m.ino().to_string()});
    plan["digest"] = json!(
        peer_protocol::approval_args_digest(&json!({"fileReview":plan,"arguments":args}))
            .map_err(|_| changed)?
    );
    Ok(plan)
}

#[cfg(not(unix))]
pub(super) fn freeze(_: &Path, _: &Value) -> Result<Value, HostError> {
    Err(HostError("write_scope_denied"))
}
