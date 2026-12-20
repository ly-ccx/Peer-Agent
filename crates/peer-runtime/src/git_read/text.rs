use regex::Regex;
use std::{io::Write, sync::OnceLock};
const WS: &str =
    r"\t\n\v\f\r \u{00a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";
fn regex(s: &str) -> Regex {
    regex::RegexBuilder::new(s)
        .size_limit(128 * 1024)
        .dfa_size_limit(256 * 1024)
        .build()
        .expect("fixed redaction pattern")
}
pub(super) fn redact(raw: &str) -> String {
    let mut text = peer_store::memory_markdown::redact_credential_text(raw);
    let mut units = 0;
    let end = text.char_indices().find_map(|(index, ch)| {
        units += ch.len_utf16();
        (units > super::limits().preview_units).then_some(index)
    });
    if let Some(end) = end {
        text.truncate(end);
        text.push_str(
            "
...[preview truncated]",
        );
    }
    text
}
pub(super) fn origin(raw: &str) -> String {
    redact_origin(redact(raw))
}

fn redact_origin(text: String) -> String {
    static URL: OnceLock<Regex> = OnceLock::new();
    static QUERY: OnceLock<Regex> = OnceLock::new();
    let text = URL
        .get_or_init(|| regex(&format!(r"((?i-u:[a-z][a-z0-9+.-]*)://)[^/{WS}]*@")))
        .replace_all(&text, "${1}[redacted]@");
    QUERY
        .get_or_init(|| {
            regex(&format!(
                r"([?&](?i-u:token|key|password|secret|access_token)=)[^&{WS}]*"
            ))
        })
        .replace_all(&text, "${1}[redacted]")
        .into_owned()
}
// Review receives bounded input. Remove sensitive values before serializing it.
pub(crate) fn redact_approval(raw: &str) -> String {
    static CREDENTIAL: OnceLock<Regex> = OnceLock::new();
    let protected = CREDENTIAL
        .get_or_init(|| regex(
            r#"(?i:((?:\b(?:[a-z0-9_-]*[_-])?(?:api[_-]?key|token|secret|password)\s*[=:]\s*|--(?:[a-z0-9_-]*-)?(?:api[_-]?key|token|secret|password)\s+))(?:'[^']*'|"[^"]*"|[^\s,;]+))"#,
        ))
        .replace_all(raw, "${1}[REDACTED]");
    redact_origin(peer_store::memory_markdown::redact_credential_text(
        &protected,
    ))
}

pub(super) struct JsonLimit(pub usize);
impl Write for JsonLimit {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        if self.0 > super::limits().observation_json_bytes {
            return Err(std::io::Error::other("git_query_output_limit"));
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
