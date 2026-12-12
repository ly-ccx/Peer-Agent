use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const MAX_INPUT_BYTES: usize = 65536;
pub const MAX_SAFE: u64 = 9_007_199_254_740_991;
pub fn valid_operation(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}
pub fn selector<'a>(kind: &str, raw: &'a str) -> Option<&'a str> {
    if kind == "matter"
        && let Some(n) = raw.strip_prefix('#')
    {
        return (n.bytes().all(|c| c.is_ascii_digit())
            && n.parse::<u64>().is_ok_and(|n| (1..=MAX_SAFE).contains(&n)))
        .then_some(raw);
    }
    let id = raw
        .strip_prefix(kind)
        .and_then(|s| s.strip_prefix(':'))
        .unwrap_or(raw);
    (!id.is_empty()
        && id.len() <= 200
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        && !(kind == "matter" && id.bytes().all(|c| c.is_ascii_digit())))
    .then_some(id)
}
pub fn safe_body(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.iter().all(safe_body),
        Value::Object(obj) => obj.iter().all(|(k, v)| {
            let key = k.to_ascii_lowercase().replace(['-', '_'], "");
            !matches!(
                key.as_str(),
                "token"
                    | "authtoken"
                    | "accesstoken"
                    | "refreshtoken"
                    | "bearertoken"
                    | "apitoken"
                    | "sessiontoken"
                    | "idtoken"
                    | "oauthtoken"
                    | "csrftoken"
                    | "webhooktoken"
                    | "clienttoken"
            ) && ![
                "credential",
                "secret",
                "password",
                "authorization",
                "apikey",
                "privatekey",
                "cookie",
            ]
            .iter()
            .any(|x| key.contains(x))
                && safe_body(v)
        }),
        _ => true,
    }
}
pub fn page_cursor(binding: &Value, offset: u64) -> String {
    let input = json!([binding, offset]).to_string();
    format!("{offset:x}.{:x}", Sha256::digest(input))
}
pub fn page_offset(binding: &Value, cursor: Option<&str>) -> Option<u64> {
    let Some(c) = cursor else { return Some(0) };
    let offset = u64::from_str_radix(c.split_once('.')?.0, 16).ok()?;
    (page_cursor(binding, offset) == c).then_some(offset)
}

#[test]
fn safe_body_distinguishes_credentials_from_control_tokens() {
    for key in [
        "token",
        "authToken",
        "access_token",
        "bearer_token",
        "apiKey",
        "refresh-token",
        "clientSecret",
        "sessionCookie",
    ] {
        assert!(!safe_body(&json!({"nested":[{(key):"value"}]})), "{key}");
    }
    for key in [
        "previewToken",
        "fencingToken",
        "maxTokens",
        "tokenBudget",
        "pageToken",
    ] {
        assert!(safe_body(&json!({"nested":[{(key):"value"}]})), "{key}");
    }
}
