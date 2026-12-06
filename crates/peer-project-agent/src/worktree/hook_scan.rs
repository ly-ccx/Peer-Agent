//! The hooks scan bytes from the exact Git objects a transaction will use.
use super::*;
use peer_runtime::{
    CancellationToken,
    sandbox_runtime::{
        Action, HookPhase, LifecycleIdentity, RuntimeSandboxFacade, ScanInput, digest,
    },
};

const MAX_OBJECTS: usize = 256;
const MAX_BYTES: usize = 1024 * 1024;
const SCAN_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);

pub(super) fn candidate(
    repo: &Path,
    before: &str,
    after: &str,
    environment: GitEnvironment<'_>,
) -> Option<Vec<Vec<u8>>> {
    let deadline = std::time::Instant::now() + SCAN_BUDGET;
    let git = |args: &[&str]| local_checkout_output_with_environment(repo, args, environment);
    let output = git(&[
        "diff-tree",
        "-r",
        "--no-commit-id",
        "--name-only",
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
    let paths = std::str::from_utf8(&output.stdout).ok()?;
    let mut remaining = MAX_BYTES;
    paths
        .split_terminator('\0')
        .enumerate()
        .map(|(index, path)| {
            if index >= MAX_OBJECTS || path.is_empty() || std::time::Instant::now() >= deadline {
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
            let size = git_result(git(&["cat-file", "-s", oid]).ok()?)
                .ok()?
                .parse::<usize>()
                .ok()?;
            remaining = remaining.checked_sub(size)?;
            let blob = git(&["cat-file", "blob", oid]).ok()?;
            (blob.status.success()
                && blob.stdout.len() == size
                && std::time::Instant::now() < deadline)
                .then_some(blob.stdout)
        })
        .collect()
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
