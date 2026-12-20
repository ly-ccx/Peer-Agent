//! Strict whitelist parser & router for `peer://` deep links and single-instance
//! secondary-launch argument forwarding (ADR 166 §4.1 #1).
//!
//! Supported routes:
//! - `peer://bot/<workspaceId>`
//! - `peer://group/<groupId>`
//! - `peer://matter/<matterId>` (optional `?workspace=<workspaceId>`)
//! - `peer://settings/<section>` (all 11 official sections + Wave 4's 3 aliases `git`/`model`/`models`)
//! - `peer://oauth/callback?code=...&state=...` (fed directly into Wave 4 `OAuthSessionState`)
//!
//! All unknown schemes, unknown hosts, path traversals (`..`, `%2e%2e`, `%2f`, `%5c`),
//! control characters, oversized URLs, and invalid identifiers are rejected fail-closed.

#![forbid(unsafe_code)]

use crate::rpc::{SettingsSection, resolve_settings_section};

/// Hard upper bound for any incoming `peer://` deep link URI.
pub const MAX_DEEP_LINK_LEN: usize = 2048;

/// Hard upper bound for any entity ID segment (`workspaceId`, `groupId`, `matterId`).
pub const MAX_ENTITY_ID_LEN: usize = 128;

/// Hard upper bound for an OAuth callback authorization code or state token.
pub const MAX_OAUTH_PARAM_LEN: usize = 1024;

/// Whitelisted route decoded from a validated `peer://` URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeepLinkRoute {
    Bot {
        workspace_id: String,
    },
    Group {
        group_id: String,
    },
    Matter {
        matter_id: String,
        workspace_id: Option<String>,
    },
    Settings {
        section: SettingsSection,
        locate_git: bool,
    },
    OAuthCallback {
        code: String,
        state: Option<String>,
        session_id: Option<String>,
    },
}

/// Fail-closed validation errors for untrusted deep links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeepLinkError {
    Empty,
    TooLong,
    InvalidScheme,
    ForbiddenCharacters,
    PathTraversal,
    UnknownRoute(String),
    InvalidIdentifier(String),
    UnknownSettingsSection(String),
    MissingOAuthCode,
}

impl std::fmt::Display for DeepLinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("empty deep link"),
            Self::TooLong => f.write_str("deep link exceeds maximum length"),
            Self::InvalidScheme => f.write_str("unsupported URL scheme (expected peer://)"),
            Self::ForbiddenCharacters => f.write_str("deep link contains forbidden characters"),
            Self::PathTraversal => f.write_str("path traversal sequence rejected"),
            Self::UnknownRoute(host) => write!(f, "unknown peer:// route: {host}"),
            Self::InvalidIdentifier(id) => write!(f, "invalid entity identifier: {id}"),
            Self::UnknownSettingsSection(sec) => write!(f, "unknown settings section: {sec}"),
            Self::MissingOAuthCode => f.write_str("oauth callback missing code parameter"),
        }
    }
}

impl std::error::Error for DeepLinkError {}

fn has_traversal_or_forbidden_raw(raw: &str) -> bool {
    if raw.bytes().any(|b| b < 0x20 || b == 0x7F || b == b'\\') {
        return true;
    }
    if raw.chars().any(char::is_whitespace) {
        return true;
    }
    let lower = raw.to_ascii_lowercase();
    lower.contains("..")
        || lower.contains("%2e%2e")
        || lower.contains("%2e.")
        || lower.contains(".%2e")
        || lower.contains("%2f")
        || lower.contains("%5c")
        || lower.contains("%00")
}

fn validate_entity_id(segment: &str) -> Result<String, DeepLinkError> {
    if segment.is_empty() || segment.len() > MAX_ENTITY_ID_LEN {
        return Err(DeepLinkError::InvalidIdentifier(segment.to_owned()));
    }
    if segment == "." || segment == ".." || segment.contains("..") {
        return Err(DeepLinkError::PathTraversal);
    }
    let valid = segment
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'));
    if !valid {
        return Err(DeepLinkError::InvalidIdentifier(segment.to_owned()));
    }
    Ok(segment.to_owned())
}

fn percent_decode_strict(raw: &str) -> Result<String, DeepLinkError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(DeepLinkError::ForbiddenCharacters);
                }
                let hi = (bytes[i + 1] as char)
                    .to_digit(16)
                    .ok_or(DeepLinkError::ForbiddenCharacters)?;
                let lo = (bytes[i + 2] as char)
                    .to_digit(16)
                    .ok_or(DeepLinkError::ForbiddenCharacters)?;
                let decoded = ((hi << 4) | lo) as u8;
                if decoded < 0x20 || decoded == 0x7F {
                    return Err(DeepLinkError::ForbiddenCharacters);
                }
                out.push(decoded);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| DeepLinkError::ForbiddenCharacters)
}

fn parse_query_pairs(query: &str) -> Result<Vec<(String, String)>, DeepLinkError> {
    let mut pairs = Vec::new();
    if query.is_empty() {
        return Ok(pairs);
    }
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        let dk = percent_decode_strict(k)?;
        let dv = percent_decode_strict(v)?;
        if dk.len() > MAX_OAUTH_PARAM_LEN || dv.len() > MAX_OAUTH_PARAM_LEN {
            return Err(DeepLinkError::TooLong);
        }
        pairs.push((dk, dv));
    }
    Ok(pairs)
}

fn is_whitelisted_settings_section(raw: &str) -> bool {
    matches!(
        raw.to_ascii_lowercase().as_str(),
        "general"
            | "appearance"
            | "instructions"
            | "personalization"
            | "memory"
            | "shortcuts"
            | "runtimes"
            | "engines"
            | "providers"
            | "routing"
            | "usage"
            | "rules"
            | "security"
            | "permissions"
            | "remote"
            | "updates"
            | "about"
            | "git"
            | "model"
            | "models"
    )
}

/// Parses and validates a `peer://` deep link URI strictly against the route whitelist.
pub fn parse_peer_deep_link(raw: &str) -> Result<DeepLinkRoute, DeepLinkError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DeepLinkError::Empty);
    }
    if trimmed.len() > MAX_DEEP_LINK_LEN {
        return Err(DeepLinkError::TooLong);
    }
    if has_traversal_or_forbidden_raw(trimmed) {
        if trimmed.contains("..") || trimmed.to_ascii_lowercase().contains("%2e") {
            return Err(DeepLinkError::PathTraversal);
        }
        return Err(DeepLinkError::ForbiddenCharacters);
    }

    // Scheme check (`peer://`, case-insensitive)
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(DeepLinkError::InvalidScheme);
    };
    if !scheme.eq_ignore_ascii_case("peer") {
        return Err(DeepLinkError::InvalidScheme);
    }

    // Strip optional `#fragment` and split `?query`
    let before_frag = rest.split('#').next().unwrap_or(rest);
    let (authority_and_path, query) = before_frag
        .split_once('?')
        .map_or((before_frag, ""), |(p, q)| (p, q));

    // Disallow userinfo `@` or port `:` in deep link route authority
    let (host, path_tail) = authority_and_path
        .split_once('/')
        .map_or((authority_and_path, ""), |(h, t)| (h, t));
    if host.is_empty() || host.contains('@') || host.contains(':') {
        return Err(DeepLinkError::UnknownRoute(host.to_owned()));
    }

    let route_kind = host.to_ascii_lowercase();
    let segments: Vec<&str> = path_tail
        .trim_end_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();

    match route_kind.as_str() {
        "bot" => {
            if segments.len() != 1 {
                return Err(DeepLinkError::InvalidIdentifier(path_tail.to_owned()));
            }
            let workspace_id = validate_entity_id(segments[0])?;
            Ok(DeepLinkRoute::Bot { workspace_id })
        }
        "group" => {
            if segments.len() != 1 {
                return Err(DeepLinkError::InvalidIdentifier(path_tail.to_owned()));
            }
            let group_id = validate_entity_id(segments[0])?;
            Ok(DeepLinkRoute::Group { group_id })
        }
        "matter" => {
            if segments.len() != 1 {
                return Err(DeepLinkError::InvalidIdentifier(path_tail.to_owned()));
            }
            let matter_id = validate_entity_id(segments[0])?;
            let query_pairs = parse_query_pairs(query)?;
            let workspace_id = query_pairs
                .into_iter()
                .find(|(k, _)| k == "workspace" || k == "workspaceId")
                .map(|(_, v)| validate_entity_id(&v))
                .transpose()?;
            Ok(DeepLinkRoute::Matter {
                matter_id,
                workspace_id,
            })
        }
        "settings" => {
            if segments.len() != 1 {
                return Err(DeepLinkError::UnknownSettingsSection(path_tail.to_owned()));
            }
            let raw_sec = segments[0];
            if !is_whitelisted_settings_section(raw_sec) {
                return Err(DeepLinkError::UnknownSettingsSection(raw_sec.to_owned()));
            }
            let (section, locate_git) = resolve_settings_section(raw_sec);
            Ok(DeepLinkRoute::Settings {
                section,
                locate_git,
            })
        }
        "oauth" => {
            if segments.len() != 1 || !segments[0].eq_ignore_ascii_case("callback") {
                return Err(DeepLinkError::UnknownRoute(format!("oauth/{path_tail}")));
            }
            let pairs = parse_query_pairs(query)?;
            let mut code: Option<String> = None;
            let mut state: Option<String> = None;
            let mut session_id: Option<String> = None;
            for (k, v) in pairs {
                match k.as_str() {
                    "code" if !v.trim().is_empty() => code = Some(v),
                    "state" if !v.trim().is_empty() => state = Some(v),
                    "session_id" | "sessionId" if !v.trim().is_empty() => {
                        session_id = Some(validate_entity_id(&v)?);
                    }
                    _ => {}
                }
            }
            let code = code.ok_or(DeepLinkError::MissingOAuthCode)?;
            if code.len() > MAX_OAUTH_PARAM_LEN {
                return Err(DeepLinkError::TooLong);
            }
            Ok(DeepLinkRoute::OAuthCallback {
                code,
                state,
                session_id,
            })
        }
        _ => Err(DeepLinkError::UnknownRoute(host.to_owned())),
    }
}

/// Extracts and validates the first `peer://` deep link passed in CLI/single-instance launch args.
pub fn extract_deep_link_from_args(
    args: &[String],
) -> Option<Result<DeepLinkRoute, DeepLinkError>> {
    for arg in args {
        let trimmed = arg.trim();
        if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("peer://") {
            return Some(parse_peer_deep_link(trimmed));
        }
    }
    None
}
