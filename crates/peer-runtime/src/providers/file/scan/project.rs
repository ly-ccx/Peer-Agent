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
    let mut pending = vec![(root.to_owned(), Vec::new())];
    let mut files = Vec::new();
    let mut budget = Budget::default();
    let mut checks = AdmissionChecks::new(run, true);
    let mut truncated = false;
    while let Some((dir, mut rules)) = pending.pop() {
        checks.before_item()?;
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
        visit_entries(&dir, run, |name, kind| {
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
        })?;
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
