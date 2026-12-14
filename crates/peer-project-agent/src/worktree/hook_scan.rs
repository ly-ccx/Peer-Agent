//! The hooks scan bytes from the exact Git objects a transaction will use.
//! Added/copied files scan the full blob; modified/type-changed files scan only
//! newly added or modified lines from a zero-context unified diff so untouched
//! historical lines and large-file unchanged bodies do not cause false denials.
use super::*;
use peer_runtime::{
    CancellationToken,
    sandbox_runtime::{
        Action, HookPhase, LifecycleIdentity, RuntimeSandboxFacade, ScanInput, digest,
    },
};
use std::collections::HashMap;

const MAX_OBJECTS: usize = 256;
const MAX_BYTES: usize = 1024 * 1024;
const SCAN_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChangeKind {
    FullBlob,
    AddedDiff,
}

pub(super) fn candidate(
    repo: &Path,
    before: &str,
    after: &str,
    environment: GitEnvironment<'_>,
) -> Option<Vec<Vec<u8>>> {
    if !valid_oid(before) || !valid_oid(after) {
        return None;
    }
    let deadline = std::time::Instant::now() + SCAN_BUDGET;
    let git = |args: &[&str]| local_checkout_output_with_environment(repo, args, environment);
    let output = git(&[
        "diff-tree",
        "-r",
        "--no-commit-id",
        "--name-status",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--diff-filter=ACMT",
        "-z",
        before,
        after,
        "--",
    ])
    .ok()?;
    if !output.status.success() || output.stdout.len() > MAX_BYTES {
        return None;
    }
    let entries = parse_name_status(&output.stdout)?;
    let numstat_output = if entries
        .iter()
        .any(|(kind, _)| *kind == ChangeKind::AddedDiff)
    {
        if std::time::Instant::now() >= deadline {
            return None;
        }
        let out = git(&[
            "diff-tree",
            "-r",
            "--no-commit-id",
            "--numstat",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--diff-filter=ACMT",
            "-z",
            before,
            after,
            "--",
        ])
        .ok()?;
        if !out.status.success() || out.stdout.len() > MAX_BYTES {
            return None;
        }
        Some(out.stdout)
    } else {
        None
    };
    let numstat = match numstat_output.as_deref() {
        Some(bytes) => parse_numstat(bytes)?,
        None => HashMap::new(),
    };
    let mut remaining = MAX_BYTES;
    let mut objects = Vec::with_capacity(entries.len());
    for (kind, path) in entries {
        if std::time::Instant::now() >= deadline {
            return None;
        }
        let tree = git_result(
            git(&[
                "--literal-pathspecs",
                "ls-tree",
                "--format=%(objectmode) %(objectname)",
                after,
                "--",
                path,
            ])
            .ok()?,
        )
        .ok()?;
        let (mode, oid) = tree.split_once(' ')?;
        // Symlinks, submodules, trees and malformed records have no reviewed
        // content policy in this candidate.
        if !matches!(mode, "100644" | "100755") || !valid_oid(oid) {
            return None;
        }
        let bytes = match kind {
            ChangeKind::FullBlob => read_full_blob(&git, oid, &mut remaining, deadline)?,
            ChangeKind::AddedDiff => {
                if numstat.get(path) != Some(&true) {
                    return None;
                }
                read_added_diff(&git, before, after, path, &mut remaining, deadline)?
            }
        };
        objects.push(bytes);
    }
    (std::time::Instant::now() < deadline).then_some(objects)
}

fn parse_name_status(stdout: &[u8]) -> Option<Vec<(ChangeKind, &str)>> {
    if !stdout.is_empty() && !stdout.ends_with(b"\0") {
        return None;
    }
    let text = std::str::from_utf8(stdout).ok()?;
    let mut fields = text.split_terminator('\0');
    let mut entries = Vec::new();
    while let Some(status) = fields.next() {
        if entries.len() >= MAX_OBJECTS {
            return None;
        }
        let (kind, path) = if status == "A" {
            (ChangeKind::FullBlob, fields.next()?)
        } else if let Some(score) = status.strip_prefix('C') {
            if !score.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let _source = fields.next()?;
            (ChangeKind::FullBlob, fields.next()?)
        } else if matches!(status, "M" | "T") {
            (ChangeKind::AddedDiff, fields.next()?)
        } else {
            return None;
        };
        if path.is_empty() {
            return None;
        }
        entries.push((kind, path));
    }
    Some(entries)
}

fn parse_numstat(stdout: &[u8]) -> Option<HashMap<&str, bool>> {
    if !stdout.is_empty() && !stdout.ends_with(b"\0") {
        return None;
    }
    let text = std::str::from_utf8(stdout).ok()?;
    let mut stats = HashMap::new();
    for record in text.split_terminator('\0') {
        let (added, rest) = record.split_once('\t')?;
        let (deleted, path) = rest.split_once('\t')?;
        if path.is_empty() {
            return None;
        }
        let is_text = if added == "-" && deleted == "-" {
            false
        } else if added.parse::<u64>().is_ok() && deleted.parse::<u64>().is_ok() {
            true
        } else {
            return None;
        };
        stats
            .entry(path)
            .and_modify(|existing| *existing &= is_text)
            .or_insert(is_text);
    }
    Some(stats)
}

fn read_full_blob<F>(
    git: &F,
    oid: &str,
    remaining: &mut usize,
    deadline: std::time::Instant,
) -> Option<Vec<u8>>
where
    F: Fn(&[&str]) -> Result<Output, ProjectError>,
{
    let size = git_result(git(&["cat-file", "-s", oid]).ok()?)
        .ok()?
        .parse::<usize>()
        .ok()?;
    *remaining = remaining.checked_sub(size)?;
    let blob = git(&["cat-file", "blob", oid]).ok()?;
    if !blob.status.success()
        || blob.stdout.len() != size
        || std::time::Instant::now() >= deadline
        || blob.stdout.contains(&0)
        || std::str::from_utf8(&blob.stdout).is_err()
    {
        return None;
    }
    Some(blob.stdout)
}

fn read_added_diff<F>(
    git: &F,
    before: &str,
    after: &str,
    path: &str,
    remaining: &mut usize,
    deadline: std::time::Instant,
) -> Option<Vec<u8>>
where
    F: Fn(&[&str]) -> Result<Output, ProjectError>,
{
    let patch = git(&[
        "-c",
        "diff.suppressBlankEmpty=false",
        "--literal-pathspecs",
        "diff-tree",
        "-r",
        "-p",
        "-U0",
        "--inter-hunk-context=0",
        "--submodule=short",
        "--no-commit-id",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--no-color",
        before,
        after,
        "--",
        path,
    ])
    .ok()?;
    if !patch.status.success() || std::time::Instant::now() >= deadline {
        return None;
    }
    extract_added_lines(&patch.stdout, remaining, deadline)
}

fn extract_added_lines(
    patch: &[u8],
    remaining: &mut usize,
    deadline: std::time::Instant,
) -> Option<Vec<u8>> {
    if patch.is_empty() || patch.contains(&0) {
        return None;
    }
    let mut added = Vec::new();
    let mut seen_diff_header = false;
    let mut old_remaining = 0usize;
    let mut new_remaining = 0usize;
    let mut rest = patch;
    while !rest.is_empty() {
        if std::time::Instant::now() >= deadline {
            return None;
        }
        let (line, next) = match rest.iter().position(|&byte| byte == b'\n') {
            Some(pos) => (&rest[..pos], &rest[pos + 1..]),
            None => (rest, &[][..]),
        };
        rest = next;

        if old_remaining > 0 || new_remaining > 0 {
            match line.first() {
                Some(&b'-') if old_remaining > 0 => {
                    old_remaining -= 1;
                }
                Some(&b'+') if new_remaining > 0 => {
                    new_remaining -= 1;
                    let content = &line[1..];
                    let extra = content.len() + usize::from(!added.is_empty());
                    *remaining = remaining.checked_sub(extra)?;
                    if !added.is_empty() {
                        added.push(b'\n');
                    }
                    added.extend_from_slice(content);
                }
                Some(&b'\\') if line.starts_with(b"\\ ") => {}
                _ => return None,
            }
            continue;
        }

        if line.starts_with(b"diff --git ") {
            seen_diff_header = true;
        } else if line.starts_with(b"Binary files ") || line == b"GIT binary patch" {
            return None;
        } else if line.starts_with(b"@@ ") {
            if !seen_diff_header {
                return None;
            }
            let (old_count, new_count) = parse_hunk_header(line)?;
            old_remaining = old_count;
            new_remaining = new_count;
        } else if is_diff_metadata_header(line) {
            // Expected unified diff header or trailing `\ No newline at end of file`.
        } else {
            return None;
        }
    }
    if !seen_diff_header
        || old_remaining != 0
        || new_remaining != 0
        || std::str::from_utf8(&added).is_err()
    {
        return None;
    }
    Some(added)
}

fn parse_hunk_header(line: &[u8]) -> Option<(usize, usize)> {
    let rest = line.strip_prefix(b"@@ ")?;
    let end = rest.windows(3).position(|window| window == b" @@")?;
    let range = std::str::from_utf8(&rest[..end]).ok()?;
    let (old_part, new_part) = range.split_once(' ')?;
    let old_count = parse_hunk_range(old_part.strip_prefix('-')?)?;
    let new_count = parse_hunk_range(new_part.strip_prefix('+')?)?;
    Some((old_count, new_count))
}

fn parse_hunk_range(spec: &str) -> Option<usize> {
    match spec.split_once(',') {
        Some((start, count)) => {
            let _ = start.parse::<usize>().ok()?;
            count.parse::<usize>().ok()
        }
        None => {
            let _ = spec.parse::<usize>().ok()?;
            Some(1)
        }
    }
}

fn is_diff_metadata_header(line: &[u8]) -> bool {
    [
        &b"index "[..],
        b"old mode ",
        b"new mode ",
        b"deleted file mode ",
        b"new file mode ",
        b"--- ",
        b"+++ ",
        b"\\ ",
    ]
    .into_iter()
    .any(|prefix| line.starts_with(prefix))
}

pub(crate) fn scan_handoff(
    home: &Path,
    handle: &WorktreeHandle,
    intent: &MergeIntent,
    identity: LifecycleIdentity<'_>,
) -> Result<(), &'static str> {
    let candidate = candidate(
        &handle.worktree_path,
        &handle.baseline_commit,
        &intent.incoming,
        GitEnvironment::default(),
    );
    let views = candidate
        .as_ref()
        .map(|blobs| blobs.iter().map(Vec::as_slice).collect::<Vec<_>>());
    RuntimeSandboxFacade::check_hook(
        home,
        identity,
        HookPhase::PreHandoff,
        digest(format!("{}:{}", intent.before, intent.incoming).as_bytes()),
        Action::Handoff {
            candidate: views
                .as_deref()
                .map_or(ScanInput::Unavailable, ScanInput::Frozen),
        },
        &CancellationToken::new(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Assemble synthetic test tokens dynamically so the test source itself never
    /// contains a literal secret pattern.
    fn synthetic_key(suffix: &str) -> String {
        format!("{}-{suffix}", "sk")
    }

    fn init_repo(dir: &Path) {
        let ok = |args: &[&str]| {
            let out = git_output(dir, args).expect("git spawn");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout)
                .unwrap()
                .trim_end_matches(['\r', '\n'])
                .to_owned()
        };
        ok(&["init", "-b", "main"]);
        ok(&["config", "user.email", "test@peer.local"]);
        ok(&["config", "user.name", "Peer Test"]);
    }

    fn commit_all(dir: &Path, message: &str) -> String {
        let out = git_output(dir, &["add", "--all"]).expect("git add");
        assert!(out.status.success());
        let out = git_output(dir, &["commit", "-m", message]).expect("git commit");
        assert!(
            out.status.success(),
            "git commit failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        run_git(dir, &["rev-parse", "HEAD"]).expect("rev-parse HEAD")
    }

    fn tree_oid(dir: &Path, commit: &str) -> String {
        run_git(dir, &["rev-parse", &format!("{commit}^{{tree}}")]).expect("rev-parse tree")
    }

    fn test_identity() -> LifecycleIdentity<'static> {
        LifecycleIdentity {
            run: "run-hook-scan",
            attempt: "attempt-1",
            lease: "lease-1",
            effect: "effect-1",
        }
    }

    fn check_precommit(
        home: &Path,
        repo: &Path,
        before: &str,
        after: &str,
        env: GitEnvironment<'_>,
    ) -> Result<(), &'static str> {
        let objects = candidate(repo, before, after, env);
        let views = objects.as_ref().map(|blobs| {
            blobs
                .iter()
                .map(Vec::as_slice)
                .chain([b"clean commit message".as_slice()])
                .collect::<Vec<_>>()
        });
        RuntimeSandboxFacade::check_hook(
            home,
            test_identity(),
            HookPhase::PreCommit,
            digest(format!("{before}:{after}").as_bytes()),
            Action::Commit {
                candidate: views
                    .as_deref()
                    .map_or(ScanInput::Unavailable, ScanInput::Frozen),
                gate_verified: true,
            },
            &CancellationToken::new(),
        )
    }

    fn check_prehandoff(
        home: &Path,
        repo: &Path,
        before: &str,
        after: &str,
    ) -> Result<(), &'static str> {
        let handle = WorktreeHandle {
            workspace_path: repo.to_path_buf(),
            worktree_path: repo.to_path_buf(),
            repository_root: repo.to_path_buf(),
            branch: "PeerAgent/task/hook-scan-test".to_owned(),
            target_branch: "main".to_owned(),
            baseline_commit: before.to_owned(),
        };
        let intent = MergeIntent {
            before: before.to_owned(),
            incoming: after.to_owned(),
        };
        scan_handoff(home, &handle, &intent, test_identity())
    }

    #[test]
    fn modified_file_with_historical_fake_secret_allows_clean_additions() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        let file = repo.path().join("src").join("config.test.mjs");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let legacy_line = format!(
            "const fakeApiKey = '{}';\n",
            synthetic_key("0123456789abcdef01")
        );
        fs::write(&file, format!("// existing header\n{legacy_line}")).unwrap();
        let base = commit_all(repo.path(), "baseline with historical test fixture");

        fs::write(
            &file,
            format!("// existing header\n{legacy_line}test('clean addition', () => true);\n"),
        )
        .unwrap();
        let head = commit_all(repo.path(), "add clean test");

        // PreHandoff (commit OID vs commit OID)
        assert_eq!(
            check_prehandoff(home.path(), repo.path(), &base, &head),
            Ok(())
        );
        // PreCommit (tree OID vs tree OID)
        let base_tree = tree_oid(repo.path(), &base);
        let head_tree = tree_oid(repo.path(), &head);
        assert_eq!(
            check_precommit(
                home.path(),
                repo.path(),
                &base_tree,
                &head_tree,
                GitEnvironment::default(),
            ),
            Ok(())
        );
    }

    #[test]
    fn modified_file_denies_added_or_spliced_or_double_plus_secret() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        let file = repo.path().join("app.txt");
        let half_prefix = format!("const token = \"{}-part01\";\n", "sk");
        fs::write(&file, format!("header\n{half_prefix}")).unwrap();
        let base = commit_all(repo.path(), "baseline");

        // 1. Add a brand new line containing a matching credential.
        fs::write(
            &file,
            format!(
                "header\n{half_prefix}const leaked = \"{}\";\n",
                synthetic_key("fedcba9876543210aa")
            ),
        )
        .unwrap();
        let added_secret = commit_all(repo.path(), "add secret line");
        assert_eq!(
            check_prehandoff(home.path(), repo.path(), &base, &added_secret),
            Err("lifecycle_hook_denied")
        );
        assert_eq!(
            check_precommit(
                home.path(),
                repo.path(),
                &tree_oid(repo.path(), &base),
                &tree_oid(repo.path(), &added_secret),
                GitEnvironment::default(),
            ),
            Err("lifecycle_hook_denied")
        );

        // 2. Splice remaining characters onto an existing partial line.
        fs::write(
            &file,
            format!(
                "header\nconst token = \"{}\";\n",
                synthetic_key("part0123456789abcdef")
            ),
        )
        .unwrap();
        let spliced = commit_all(repo.path(), "splice secret onto existing line");
        assert_eq!(
            check_prehandoff(home.path(), repo.path(), &base, &spliced),
            Err("lifecycle_hook_denied")
        );
        assert_eq!(
            check_precommit(
                home.path(),
                repo.path(),
                &tree_oid(repo.path(), &base),
                &tree_oid(repo.path(), &spliced),
                GitEnvironment::default(),
            ),
            Err("lifecycle_hook_denied")
        );

        // 3. Added line literally starting with `++ ` (renders as `+++ ` in unified diff).
        fs::write(
            &file,
            format!(
                "header\n{half_prefix}++ {}\n",
                synthetic_key("doubleplus0123456789")
            ),
        )
        .unwrap();
        let double_plus = commit_all(repo.path(), "add double-plus secret line");
        assert_eq!(
            check_prehandoff(home.path(), repo.path(), &base, &double_plus),
            Err("lifecycle_hook_denied")
        );
    }

    #[test]
    fn added_file_containing_secret_is_still_denied() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        fs::write(repo.path().join("README.md"), "clean\n").unwrap();
        let base = commit_all(repo.path(), "baseline");

        fs::write(
            repo.path().join("new-secret.txt"),
            format!("key={}\n", synthetic_key("addedfile0123456789")),
        )
        .unwrap();
        let head = commit_all(repo.path(), "add secret file");

        assert_eq!(
            check_prehandoff(home.path(), repo.path(), &base, &head),
            Err("lifecycle_hook_denied")
        );
        assert_eq!(
            check_precommit(
                home.path(),
                repo.path(),
                &tree_oid(repo.path(), &base),
                &tree_oid(repo.path(), &head),
                GitEnvironment::default(),
            ),
            Err("lifecycle_hook_denied")
        );
    }

    #[test]
    fn large_existing_file_allows_small_clean_edit_but_denies_oversized_diff() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        let large_file = repo.path().join("catalog.json");
        let mut body = String::with_capacity(MAX_BYTES + 128 * 1024);
        body.push_str(&format!(
            "{{\"legacyFixture\":\"{}\"}}\n",
            synthetic_key("legacy0123456789abcd")
        ));
        for index in 0..25_000 {
            body.push_str(&format!(
                "{{\"id\":{index},\"payload\":\"abcdefghijklmnopqrstuvwxyz0123456789\"}}\n"
            ));
        }
        assert!(body.len() > MAX_BYTES, "fixture must exceed 1 MiB");
        fs::write(&large_file, &body).unwrap();
        let base = commit_all(repo.path(), "baseline > 1 MiB file");

        // Small clean edit on > 1 MiB file passes both PreHandoff and PreCommit.
        let mut small_edit = body.clone();
        small_edit.push_str("{\"added\":\"clean\"}\n");
        fs::write(&large_file, &small_edit).unwrap();
        let small_commit = commit_all(repo.path(), "small clean edit");
        assert_eq!(
            check_prehandoff(home.path(), repo.path(), &base, &small_commit),
            Ok(())
        );
        assert_eq!(
            check_precommit(
                home.path(),
                repo.path(),
                &tree_oid(repo.path(), &base),
                &tree_oid(repo.path(), &small_commit),
                GitEnvironment::default(),
            ),
            Ok(())
        );

        // Oversized added diff (> 1 MiB added bytes) fails closed.
        let mut huge_edit = body;
        let line = "x".repeat(1024) + "\n";
        for _ in 0..1030 {
            huge_edit.push_str(&line);
        }
        fs::write(&large_file, &huge_edit).unwrap();
        let huge_commit = commit_all(repo.path(), "oversized diff");
        assert!(candidate(repo.path(), &base, &huge_commit, GitEnvironment::default()).is_none());
        assert_eq!(
            check_prehandoff(home.path(), repo.path(), &base, &huge_commit),
            Err("lifecycle_hook_denied")
        );
    }

    #[test]
    fn modified_file_turning_binary_or_symlink_fails_closed() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        let file = repo.path().join("asset.dat");
        fs::write(&file, "plain text\n").unwrap();
        let base = commit_all(repo.path(), "baseline");

        // Replace text file with binary bytes containing NUL.
        fs::write(&file, b"\x00\x01\x02binary\x00").unwrap();
        let binary_commit = commit_all(repo.path(), "turn into binary");
        assert!(
            candidate(
                repo.path(),
                &base,
                &binary_commit,
                GitEnvironment::default()
            )
            .is_none()
        );
        assert_eq!(
            check_prehandoff(home.path(), repo.path(), &base, &binary_commit),
            Err("lifecycle_hook_denied")
        );

        // Replace text file with invalid UTF-8 without NUL bytes.
        fs::write(&file, b"plain text\n\xff\xfe\n").unwrap();
        let non_utf8_commit = commit_all(repo.path(), "invalid utf8");
        assert!(
            candidate(
                repo.path(),
                &base,
                &non_utf8_commit,
                GitEnvironment::default()
            )
            .is_none()
        );
        assert_eq!(
            check_prehandoff(home.path(), repo.path(), &base, &non_utf8_commit),
            Err("lifecycle_hook_denied")
        );

        // Replace regular file with symlink (type change 100644 -> 120000).
        #[cfg(unix)]
        {
            fs::remove_file(&file).unwrap();
            std::os::unix::fs::symlink("target.txt", &file).unwrap();
            let symlink_commit = commit_all(repo.path(), "turn into symlink");
            assert!(
                candidate(
                    repo.path(),
                    &base,
                    &symlink_commit,
                    GitEnvironment::default()
                )
                .is_none()
            );
            assert_eq!(
                check_prehandoff(home.path(), repo.path(), &base, &symlink_commit),
                Err("lifecycle_hook_denied")
            );

            // Type change back from symlink (120000) to regular file (100644) containing a secret
            // must still be scanned and denied.
            fs::remove_file(&file).unwrap();
            fs::write(
                &file,
                format!("secret={}\n", synthetic_key("typechange0123456789")),
            )
            .unwrap();
            let sym_to_secret = commit_all(repo.path(), "symlink to secret regular file");
            assert_eq!(
                check_prehandoff(home.path(), repo.path(), &symlink_commit, &sym_to_secret),
                Err("lifecycle_hook_denied")
            );
        }
    }

    #[test]
    fn commit_provider_tree_overlay_path_scans_only_added_lines() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        let file = repo.path().join("nested").join("star*file.txt");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let legacy = format!("historical={}\n", synthetic_key("overlay0123456789ab"));
        fs::write(&file, &legacy).unwrap();
        let base_commit = commit_all(repo.path(), "baseline");

        // Mirror commit_provider.rs: private index + private object overlay over shared objects.
        let overlay = tempfile::tempdir().unwrap();
        let private_index = overlay.path().join("index");
        let private_objects = overlay.path().join("objects");
        fs::create_dir(&private_objects).unwrap();
        let shared_objects = repo
            .path()
            .join(".git")
            .join("objects")
            .canonicalize()
            .unwrap();
        let env = GitEnvironment {
            publish: false,
            index: Some(&private_index),
            object_overlay: Some((&private_objects, &shared_objects)),
        };
        let private_git = |args: &[&str]| {
            git_result(
                local_checkout_output_with_environment(repo.path(), args, env).expect("git spawn"),
            )
            .expect("private git")
        };

        private_git(&["read-tree", &base_commit]);
        let base_tree = private_git(&["write-tree"]);

        // Clean edit staged only in private object overlay passes PreCommit.
        fs::write(&file, format!("{legacy}clean overlay addition\n")).unwrap();
        private_git(&[
            "--literal-pathspecs",
            "add",
            "--all",
            "--",
            "nested/star*file.txt",
        ]);
        let clean_tree = private_git(&["write-tree"]);
        assert_eq!(
            check_precommit(home.path(), repo.path(), &base_tree, &clean_tree, env),
            Ok(())
        );

        // Secret edit staged only in private object overlay is denied.
        fs::write(
            &file,
            format!("{legacy}leaked={}\n", synthetic_key("overlayleak01234567")),
        )
        .unwrap();
        private_git(&[
            "--literal-pathspecs",
            "add",
            "--all",
            "--",
            "nested/star*file.txt",
        ]);
        let secret_tree = private_git(&["write-tree"]);
        assert_eq!(
            check_precommit(home.path(), repo.path(), &base_tree, &secret_tree, env),
            Err("lifecycle_hook_denied")
        );
    }

    #[test]
    fn extract_added_lines_handles_edge_cases_and_fails_closed() {
        let deadline = std::time::Instant::now() + SCAN_BUDGET;

        // Line starting with `++ ` renders as `+++ `, and `@@ ` renders as `+@@ `.
        let patch = concat!(
            "diff --git a/f.txt b/f.txt\n",
            "index 1111111..2222222 100644\n",
            "--- a/f.txt\n",
            "+++ b/f.txt\n",
            "@@ -1 +1,2 @@\n",
            "-old\n",
            "\\ No newline at end of file\n",
            "+++ literal_plus\n",
            "+@@ fake hunk @@\n",
            "\\ No newline at end of file\n",
        );
        let mut remaining = MAX_BYTES;
        let extracted = extract_added_lines(patch.as_bytes(), &mut remaining, deadline).unwrap();
        assert_eq!(
            std::str::from_utf8(&extracted).unwrap(),
            "++ literal_plus\n@@ fake hunk @@"
        );

        // Mode-only change yields empty added bytes.
        let chmod = b"diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n";
        let mut remaining = MAX_BYTES;
        assert_eq!(
            extract_added_lines(chmod, &mut remaining, deadline),
            Some(Vec::new())
        );

        // Binary diff header fails closed.
        let binary = b"diff --git a/a.bin b/a.bin\nindex 111..222\nBinary files a/a.bin and b/a.bin differ\n";
        let mut remaining = MAX_BYTES;
        assert!(extract_added_lines(binary, &mut remaining, deadline).is_none());

        // Truncated hunk count fails closed.
        let truncated = b"diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1 +1,2 @@\n-old\n+only_one\n";
        let mut remaining = MAX_BYTES;
        assert!(extract_added_lines(truncated, &mut remaining, deadline).is_none());

        // NUL byte inside patch fails closed.
        let nul_patch =
            b"diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -0,0 +1 @@\n+a\x00b\n";
        let mut remaining = MAX_BYTES;
        assert!(extract_added_lines(nul_patch, &mut remaining, deadline).is_none());
    }
}
