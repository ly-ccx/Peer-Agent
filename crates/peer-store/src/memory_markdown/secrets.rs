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

const OPENAI_KEY: &str = r"(?-u:\b)sk-[A-Za-z0-9_-]{8,}";
const AWS_KEY: &str = r"(?:AKIA|ASIA)[0-9A-Z]{16}";
const BEARER: &str = r"(?i)(?-u:\b)Bearer\s+[A-Za-z0-9._~+/=-]+";

pub fn credential_kind(text: &str) -> Option<CredentialKind> {
    use CredentialKind::*;
    static PATTERNS: LazyLock<Vec<(CredentialKind, Regex)>> = LazyLock::new(|| {
        [
            (ApiKey, OPENAI_KEY),
            (ApiKey, r"(?-u:\b)(?:sk-ant-[A-Za-z0-9_-]{16,}|AIza[A-Za-z0-9_-]{35})\b"),
            (Token, AWS_KEY),
            (Token, r"(?-u:\b)(?:gh[porsu]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{22,}|glpat-[A-Za-z0-9_-]{20,}|xox[baprs]-[A-Za-z0-9-]{12,})\b"),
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
            r"(?i)(?-u:\b)(?:sk-[A-Za-z0-9]{8,}|api[_-]?key\s*[:=])",
            AWS_KEY,
            OPENAI_KEY,
            BEARER,
            r"(?i)[A-Za-z_][A-Za-z0-9_]*(?:TOKEN|SECRET|PASSWORD|KEY)=[^\s]+",
        ])
        .expect("legacy credential formats")
    });
    (LEGACY.is_match(text) || credential_kind(text).is_some()).then_some("sensitive")
}

/// Redacts shared shell and Git output credentials before callers clip their previews.
pub fn redact_credential_text(raw: &str) -> String {
    const WS: &str = r"\t\n\v\f\r \u{00a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";
    static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
        [
            (AWS_KEY.to_owned(), "[REDACTED_AWS_KEY]"),
            (format!("(?i){OPENAI_KEY}"), "[REDACTED_API_KEY]"),
            (r"(?-u:\b)(?:gh[porsu]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{22,}|glpat-[A-Za-z0-9_-]{20,}|xox[baprs]-[A-Za-z0-9-]{12,}|AIza[A-Za-z0-9_-]{35})".to_owned(), "[REDACTED]"),
            (format!(r"((?i-u:Bearer)[{WS}]+)[A-Za-z0-9._~+/=-]+"), "${1}[REDACTED_TOKEN]"),
            (format!(
                r"((?-u:\b)(?i-u:[A-Za-z0-9_]*(?:TOKEN|SECRET|PASSWORD|KEY))=)[^{WS}]+"
            ), "${1}[REDACTED]"),
            (r"(?s)-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----(?:.*?-----END (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----|.*\z)".to_owned(), "[REDACTED]"),
        ]
        .into_iter()
        .map(|(expression, replacement)| {
            (Regex::new(&expression).expect("credential redaction pattern"), replacement)
        })
        .collect()
    });
    let mut text = std::borrow::Cow::Borrowed(raw);
    for (expression, replacement) in RULES.iter() {
        if let std::borrow::Cow::Owned(redacted) = expression.replace_all(&text, *replacement) {
            text = std::borrow::Cow::Owned(redacted);
        }
    }
    // Shell chunks can join a key to a word. Only spare descriptive, lowercase
    // path segments here. Standalone keys were already removed above.
    static JOINED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(?-u:\B)sk-([a-z0-9_-]{20,})").unwrap());
    static SLUG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:[0-9]+-)?[a-z]{1,16}(?:-[a-z]{1,16})+$").unwrap());
    let joined = JOINED.replace_all(&text, |caps: &regex::Captures<'_>| {
        let suffix = &caps[1];
        if SLUG.is_match(suffix)
            && !["proj-", "ant-", "live-", "test-"]
                .iter()
                .any(|prefix| suffix.starts_with(prefix))
        {
            caps[0].to_owned()
        } else {
            "[REDACTED_API_KEY]".to_owned()
        }
    });
    match joined {
        std::borrow::Cow::Owned(redacted) => redacted,
        std::borrow::Cow::Borrowed(_) => text.into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_paths_without_disclosing_joined_shell_keys() {
        for path in [
            "apps/desktop/renderer/src/project-agent/task-workspace-panel-view.tsx",
            "PeerAgent/task-440-handoff-card-upgrade",
            "disk-cache-reconciliation-store.rs",
            "mask-preview-controller-view.ts",
            "ask-gate-decision-panel.tsx",
            "desk-layout-configuration.json",
            "flask-session-middleware-auth.py",
        ] {
            assert_eq!(credential_kind(path), None);
            assert_eq!(redact_credential_text(path), path);
        }
        for key in [
            "sk-abcdefghijklmnopqrst",
            "sk-proj-a1b2c3d4e5f6g7h8",
            "sk-test-long-synthetic-value",
        ] {
            assert_eq!(
                redact_credential_text(&format!("a{key}")),
                "a[REDACTED_API_KEY]"
            );
        }
        assert_eq!(
            redact_credential_text("sk-workspace-panel-view"),
            "[REDACTED_API_KEY]"
        );
    }
}
