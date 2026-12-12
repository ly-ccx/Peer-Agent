pub(super) fn fields(method: &str) -> Option<(&'static [&'static str], bool)> {
    Some(match method {
        "project.worktree.list" | "project.worktree.ps" => (&["limit", "cursor"], false),
        "project.worktree.get" | "project.worktree.ports" => (&["worktreeId"], false),
        "project.worktree.ref_add" => (
            &[
                "worktreeId",
                "kind",
                "url",
                "expectedVersion",
                "operationId",
            ],
            true,
        ),
        "project.worktree.ref_rm" => (
            &[
                "worktreeId",
                "normalizedKey",
                "expectedVersion",
                "operationId",
            ],
            true,
        ),
        "project.worktree.cleanup_preview" => (&["worktreeId", "policy"], false),
        "project.worktree.cleanup_run" => (
            &[
                "worktreeId",
                "policy",
                "previewId",
                "force",
                "expectedVersion",
                "operationId",
            ],
            true,
        ),
        _ => return None,
    })
}
