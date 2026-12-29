//! Interactive subscription support follows the compiled provider registry.
//! An external target is only valid for a matching prompt, never a general link.
use super::{Url, provider};

pub fn flow(method: &str) -> Option<&'static str> {
    let login = &provider(method)?["login"];
    match method {
        "oauth_chatgpt" if login["authorizationUrl"].is_string() => Some("pkce"),
        "oauth_grok" if login["kind"] == "device" => Some("device"),
        _ => None,
    }
}

pub fn accepts_prompt(method: &str, kind: &str, target: &str) -> bool {
    let Some(descriptor) = provider(method) else {
        return false;
    };
    if flow(method) != Some(kind)
        || target.len() > 4096
        || target
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return false;
    }
    let Ok(url) = Url::parse(target) else {
        return false;
    };
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
        || url.as_str() != target
    {
        return false;
    }
    let login = &descriptor["login"];
    if kind == "device" {
        let origin = url.origin().ascii_serialization();
        return login["verificationOrigins"]
            .as_array()
            .is_some_and(|list| list.iter().any(|v| v == &origin))
            && !url
                .query_pairs()
                .any(|(k, _)| matches!(&*k, "device_code" | "access_token" | "refresh_token"));
    }
    // Same endpoint, client, loopback callback and PKCE shape as acquire_token.
    let mut endpoint = url.clone();
    endpoint.set_query(None);
    let once = |key: &str| {
        let mut values = url.query_pairs().filter(|(k, _)| k == key);
        let (_, value) = values.next()?;
        (!value.is_empty() && values.next().is_none()).then_some(value)
    };
    login["authorizationUrl"] == endpoint.as_str()
        && once("client_id").as_deref() == descriptor["clientId"].as_str()
        && once("redirect_uri").as_deref() == login["redirectUri"].as_str()
        && once("response_type").as_deref() == Some("code")
        && once("code_challenge_method").as_deref() == Some("S256")
        && once("code_challenge").is_some()
        && once("state").is_some()
}
