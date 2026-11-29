use regex::{Regex, RegexSet};
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialKind {
    ApiKey,
    Token,
    PrivateKey,
    ConnectionString,
}

impl CredentialKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::ApiKey => "api_key",
            Self::Token => "token",
            Self::PrivateKey => "private_key",
            Self::ConnectionString => "connection_string",
        }
    }
}

const OPENAI_KEY: &str = r"sk-[A-Za-z0-9]{8,}|sk-[A-Za-z0-9_-]{20,}";
const AWS_KEY: &str = r"AKIA[0-9A-Z]{16}";
const BEARER: &str = r"(?i)Bearer\s+[A-Za-z0-9._-]+";

pub fn credential_kind(text: &str) -> Option<CredentialKind> {
    use CredentialKind::*;
    static PATTERNS: LazyLock<Vec<(CredentialKind, Regex)>> = LazyLock::new(|| {
        [
            (ApiKey, OPENAI_KEY),
            (ApiKey, r"\b(?:sk-ant-[A-Za-z0-9_-]{16,}|AIza[A-Za-z0-9_-]{35})\b"),
            (Token, AWS_KEY),
            (Token, r"\b(?:gh[porsu]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{22,}|glpat-[A-Za-z0-9_-]{20,}|xox[baprs]-[A-Za-z0-9-]{12,})\b"),
            (PrivateKey, r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----"),
            (ConnectionString, r"(?i)\b(?:postgres(?:ql)?|mongodb(?:\+srv)?|mysql|redis(?:s)?)://[^\s:/@]+:[^\s/@]+@"),
        ]
        .into_iter()
        .map(|(kind, expression)| (kind, Regex::new(expression).expect("credential format")))
        .collect()
    });
    PATTERNS
        .iter()
        .find_map(|(kind, regex)| regex.is_match(text).then_some(*kind))
}

/// RC.46 preserves its original admission rules while sharing the overlapping formats.
pub fn legacy_memory_secret_reason(text: &str) -> Option<&'static str> {
    static LEGACY: LazyLock<RegexSet> = LazyLock::new(|| {
        RegexSet::new([
            r"(?i)sk-[A-Za-z0-9]{8,}|api[_-]?key\s*[:=]|bearer\s+[A-Za-z0-9._-]{8,}",
            AWS_KEY,
            OPENAI_KEY,
            BEARER,
            r"(?i)[A-Za-z_][A-Za-z0-9_]*(?:TOKEN|SECRET|PASSWORD|KEY)=[^\s]+",
        ])
        .expect("legacy credential formats")
    });
    LEGACY.is_match(text).then_some("sensitive")
}
