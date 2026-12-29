//! Engine outputs are ordinary files for an authorized local owner. Restricted
//! callers keep the existing directory boundary. Sensitive state is denied in
//! the common path / command classifiers independently of this access tier.
use crate::{has_forbidden_dir_segment, path_parts};
use std::path::Path;

pub fn restricted_engine_path(path: &Path, full_local: bool) -> bool {
    !full_local && has_forbidden_dir_segment(path, ".gemini")
}

pub fn restricted_engine_command(command: &str, full_local: bool) -> bool {
    !full_local && command.to_ascii_lowercase().contains(".gemini")
}

fn profile_paths(parts: &[String]) -> impl Iterator<Item = &[String]> {
    parts.iter().enumerate().filter_map(|(index, part)| {
        if part != ".gemini" {
            return None;
        }
        Some(match &parts[index + 1..] {
            [cli, rest @ ..] if cli == "antigravity-cli" => rest,
            rest => rest,
        })
    })
}

pub(super) fn protected_engine_state(parts: &[String]) -> bool {
    profile_paths(parts).any(|profile| {
        // Match state at the profile root. A result called settings.json
        // further down a working directory is an ordinary file.
        profile.first().is_none_or(|name| {
            matches!(
                name.as_str(),
                "oauth_creds.json"
                    | "google_accounts.json"
                    | "settings.json"
                    | "antigravity-oauth-token"
                    | "mcp_config.json"
                    | "credentials"
                    | "accounts.json"
                    | "auth.json"
                    | "tokens.json"
                    | "mcp"
                    | "secrets"
            ) || name.starts_with("oauth_creds.")
                || name.starts_with("antigravity-oauth-token.")
        })
    })
}

pub(super) fn references_engine_state(lower: &str) -> bool {
    if !lower.contains(".gemini") {
        return false;
    }
    lower.split(crate::command_delimiter).any(|word| {
        // An escaped dot in a regex or a filename suffix is not a directory.
        if !word.contains(".gemini") || !word.trim_start_matches('\\').contains(['/', '\\']) {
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
