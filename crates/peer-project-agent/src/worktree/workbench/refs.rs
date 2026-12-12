use crate::ProjectError;
use sha2::{Digest, Sha256};
use url::Url;

pub(super) struct Reference {
    pub kind: &'static str,
    pub key: String,
    pub url: String,
}
fn sensitive(key: &str) -> bool {
    let key = key
        .to_ascii_lowercase()
        .replace(['-', '_', '.', '[', ']'], "");
    matches!(
        key.as_str(),
        "key" | "auth" | "code" | "sig" | "jwt" | "pwd" | "pass" | "session" | "sid" | "state"
    ) || [
        "token",
        "signature",
        "apikey",
        "accesskey",
        "privatekey",
        "password",
        "secret",
        "credential",
        "authorization",
        "cookie",
        "sessionid",
        "bearer",
        "oauth",
    ]
    .iter()
    .any(|s| key.contains(s))
        || key.contains('%')
}
pub(super) fn normalize(requested: &str, input: &str) -> Result<Reference, ProjectError> {
    let bad = || ProjectError::code("INVALID_INPUT");
    if input.len() > 4096
        || input
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        || !input
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        || input[8..]
            .split(['/', '?', '#'])
            .next()
            .is_none_or(|s| s.is_empty() || s.contains('@'))
    {
        return Err(bad());
    }
    let mut url = Url::parse(input).map_err(|_| bad())?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none()
        || url.query_pairs().any(|(k, v)| {
            sensitive(&k)
                || crate::memory_secret_reason(&v).is_some()
                || v.contains("://") && v.contains('@')
        })
    {
        return Err(bad());
    }
    url.set_fragment(None);
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    if url.query() == Some("") {
        url.set_query(None)
    }
    let mut kind = "url";
    let mut key = format!("url:{:x}", Sha256::digest(url.as_str()));
    if url.host_str() == Some("github.com")
        && url.port().is_none()
        && let [org, repo, ty, n, ..] = path
            .trim_start_matches('/')
            .split('/')
            .collect::<Vec<_>>()
            .as_slice()
        && matches!(*ty, "pull" | "issues")
    {
        if ![org, repo].iter().all(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        }) {
            return Err(bad());
        }
        let n = n
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0 && *n <= peer_protocol::orchestration::MAX_SAFE)
            .ok_or_else(bad)?;
        kind = if *ty == "pull" { "pr" } else { "issue" };
        key = format!(
            "github:{}/{repo}:{kind}:{n}",
            org.to_ascii_lowercase(),
            repo = repo.to_ascii_lowercase()
        );
    }
    if requested != "url" && requested != kind {
        return Err(bad());
    }
    Ok(Reference {
        kind,
        key,
        url: url.into(),
    })
}
#[test]
fn adr160_ref_identity_and_secrets() {
    let norm = |s| normalize("url", s).unwrap();
    let a = norm("https://GITHUB.COM:443/a/../Acme/Tool/pull/42/#files");
    assert_eq!(a.kind, "pr");
    assert_eq!(
        a.key,
        normalize("pr", "https://github.com/acme/tool/pull/42/files")
            .unwrap()
            .key
    );
    assert_ne!(a.key, norm("https://github.com/acme/tool/issues/42").key);
    assert_eq!(
        norm("https://example.com:443/old/../foo/?q=git#part").url,
        "https://example.com/foo?q=git"
    );
    for bad in [
        "http://example.org",
        "https://u@host",
        "https://@host",
        "https://u:p@host",
        "https://host/?x-amz-signature=abc",
        "https://example.org?%74oken=a",
        "https://example.org?auth_code=x&api_key=x",
    ] {
        assert!(normalize("url", bad).is_err(), "{bad}");
    }
}
