//! Use the same private-state boundary for structured targets and shell
//! operands. A profile name in source text is not a file operation.
use crate::path_parts;
use std::path::Path;

const PROFILE_DIRS: &[&str] = &[".claude", ".gemini"];

pub(super) fn profile_reference(text: &str) -> bool {
    PROFILE_DIRS.iter().any(|profile| text.contains(profile))
}

pub(super) fn has_profile(path: &Path) -> bool {
    path.components().any(|part| {
        PROFILE_DIRS.iter().any(|name| {
            part.as_os_str()
                .eq_ignore_ascii_case(std::ffi::OsStr::new(name))
        })
    })
}

pub fn restricted_engine_path(path: &Path, full_local: bool) -> bool {
    !full_local && has_profile(path)
}

pub fn restricted_engine_command(command: &str, full_local: bool) -> bool {
    !full_local
        && profile_reference(&command.to_ascii_lowercase())
        && !crate::command_resources::profile_observation(command)
}

fn profile_paths(parts: &[String]) -> impl Iterator<Item = &[String]> {
    parts.iter().enumerate().filter_map(|(index, part)| {
        if !PROFILE_DIRS.contains(&part.as_str()) {
            return None;
        }
        Some(match &parts[index + 1..] {
            [cli, rest @ ..] if cli == "antigravity-cli" => rest,
            rest => rest,
        })
    })
}

pub(super) fn protected_engine_state(parts: &[String]) -> bool {
    protected_for_action(parts, false)
}

pub(super) fn protected_for_action(parts: &[String], metadata: bool) -> bool {
    profile_paths(parts).any(|profile| {
        // Describing the directory cannot open any child. Neither a bulk
        // operation on the root nor access to private state is a description.
        let Some(name) = profile.first() else {
            return !metadata;
        };
        let stem = name.trim_start_matches('.').split('.').next().unwrap_or("");
        matches!(
            stem,
            "oauth_creds"
                | "google_accounts"
                | "settings"
                | "antigravity-oauth-token"
                | "mcp_config"
                | "credentials"
                | "accounts"
                | "auth"
                | "tokens"
                | "mcp"
                | "secrets"
                | "config"
                | "history"
                | "session"
                | "sessions"
                | "projects"
                | "debug"
                | "shell-snapshots"
                | "file-history"
        ) || name.contains(['*', '?', '[', '{', '$'])
    })
}

pub(super) fn references_engine_state(lower: &str) -> bool {
    if !profile_reference(lower) {
        return false;
    }
    lower.split(crate::command_delimiter).any(|word| {
        // An escaped dot in a regex or a filename suffix is not a directory.
        if !profile_reference(word) || !word.trim_start_matches('\\').contains(['/', '\\']) {
            return false;
        }
        let word = word.replace('\\', "/");
        let parts = path_parts(Path::new(&word));
        protected_engine_state(&parts)
            || profile_paths(&parts).any(|profile| {
                profile
                    .first()
                    .is_some_and(|name| name.contains(['*', '?', '[', '{', '$']))
                    || word.split('/').any(|part| part == "..")
            })
    })
}
