//! Project searches keep a stable subset when either collection budget fills.
//! Ordinary search_files and directory listing retain hard-limit errors.
use super::*;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::{collections::BTreeMap, sync::Arc};

fn ignored(rules: &[Arc<Gitignore>], path: &Path, dir: bool) -> bool {
    for scope in rules.iter().rev() {
        let result = scope.matched(path, dir);
        if !result.is_none() {
            return result.is_ignore();
        }
    }
    false
}

fn private_key(name: &std::ffi::OsStr) -> bool {
    let lower = name.to_string_lossy().to_ascii_lowercase();
    matches!(lower.as_str(), "id_ed25519" | "id_dsa" | "id_ecdsa")
        || [".pem", ".key", ".p12", ".pfx"]
            .iter()
            .any(|suffix| lower.ends_with(suffix))
}

pub(super) fn collect(root: &Path, run: &RunGuard) -> Result<(Vec<PathBuf>, bool), HostError> {
    collect_inner(root, run, |_| {})
}

fn collect_inner(
    root: &Path,
    run: &RunGuard,
    mut before_open: impl FnMut(&Path),
) -> Result<(Vec<PathBuf>, bool), HostError> {
    let root_meta = std::fs::metadata(root).map_err(|_| HostError("file_unavailable"))?;
    let mut pending = vec![(root.to_owned(), Vec::new())];
    let mut files = Vec::new();
    let mut budget = Budget::default();
    let mut checks = AdmissionChecks::new(run, true);
    let mut truncated = false;
    while let Some((dir, mut rules)) = pending.pop() {
        checks.before_item()?;
        before_open(&dir);
        // Never let the ignore parser open files outside the admitted directory.
        if let Ok(mut handle) = run.open_read(&dir.join(".gitignore"))
            && let Ok(bytes) = read_handle_bytes(&mut handle, SEARCH_BYTES)
        {
            let mut builder = GitignoreBuilder::new(&dir);
            for line in String::from_utf8_lossy(&bytes).lines() {
                run.cancel()?;
                let _ = builder.add_line(None, line);
            }
            if let Ok(ignore) = builder.build() {
                rules.push(Arc::new(ignore));
            }
        }
        // Filesystem iteration order varies. Retain at most the remaining
        // lexicographically first names, even for one huge flat directory.
        let mut entries = BTreeMap::new();
        let visited = visit_entries(&dir, run, |name, kind| {
            checks.before_item()?;
            let is_dir = matches!(kind, EntryType::Dir);
            if matches!(kind, EntryType::Other) || skip_directory(&name) || private_key(&name) {
                return Ok(());
            }
            let path = dir.join(&name);
            if crate::harness::permissions::protected_runtime_path(
                path.strip_prefix(root).unwrap_or(&path),
            ) || (name.eq_ignore_ascii_case("hosts.yml")
                && crate::harness::permissions::protected_runtime_path(&path))
                || ignored(&rules, &path, is_dir)
            {
                return Ok(());
            }
            entries.insert(path, is_dir);
            if entries.len() > ITEMS - budget.items {
                entries.pop_last();
                truncated = true;
            }
            Ok(())
        });
        if let Err(error) = visited {
            // Only tolerate a vanished descendant after confirming the root is intact.
            if dir == root
                || !matches!(error.0, "file_parent_changed" | "file_unavailable")
                || !std::fs::symlink_metadata(&dir)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                return Err(error);
            }
            run.check()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let now = target::directory(root)?
                    .metadata()
                    .map_err(|_| HostError("file_parent_changed"))?;
                if (now.dev(), now.ino()) != (root_meta.dev(), root_meta.ino()) {
                    return Err(HostError("file_parent_changed"));
                }
            }
            #[cfg(windows)]
            target::verify_directory(root)?;
            run.port
                .scan
                .partial
                .store(true, std::sync::atomic::Ordering::Relaxed);
            truncated = true;
            continue;
        }
        let first = pending.len();
        for (path, is_dir) in entries {
            if budget.path(&path).is_err() {
                return Ok((files, true));
            }
            if is_dir {
                pending.push((path, rules.clone()));
            } else {
                files.push(path);
            }
        }
        if truncated || budget.items == ITEMS && !pending.is_empty() {
            truncated = true;
            break;
        }
        pending[first..].reverse();
    }
    Ok((files, truncated))
}

#[tokio::test]
async fn project_collect_vanished_queued_child_marks_partial_and_keeps_siblings() {
    use crate::effect_admission::AdmissionRequest;
    use std::sync::atomic::Ordering;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let lost = root.join("a_lost");
    let kept = root.join("b_kept");
    std::fs::create_dir(&lost).unwrap();
    std::fs::create_dir(&kept).unwrap();
    let file = kept.join("ok.txt");
    std::fs::write(&file, "keep").unwrap();
    // Pre-remove descendant right after root exists via a deterministic hook wrapper.
    let cancel = CancellationToken::new();
    let (mut port, mut receive) = EffectAdmission::channel(&cancel);
    port.confined_reads = true;
    let run = RunGuard {
        cancel,
        port,
        runtime: tokio::runtime::Handle::current(),
    };
    let scan = std::sync::Arc::clone(&run.port.scan);
    let lost_clone = lost.clone();
    let walk = tokio::task::spawn_blocking(move || {
        // Test the helper directly by invoking collect_with_hook so the removal
        // happens strictly between enqueue and open of `a_lost`.
        collect_inner(&root, &run, |dir| {
            if dir == lost_clone {
                std::fs::remove_dir(dir).unwrap();
            }
        })
    });
    while let Some(request) = receive.recv().await {
        if let AdmissionRequest::Check(reply) = request {
            let _ = reply.send(Ok(()));
        } else {
            panic!("unexpected admission")
        }
    }
    let (paths, truncated) = walk.await.unwrap().unwrap();
    assert_eq!(paths, [file]);
    assert!(truncated);
    assert!(scan.partial.load(Ordering::Relaxed));
}
