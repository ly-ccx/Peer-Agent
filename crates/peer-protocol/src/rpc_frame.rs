//! Shared duplicate-free JSON-RPC envelope for strict local methods.
use peer_contract::delivery_receipt::{CONTINUE_MATTER_WORKER, MAX_DELIVERY_BODY_BYTES};

pub(crate) fn valid(bytes: &[u8], reply: bool, expected_method: Option<&str>) -> bool {
    const METADATA: usize = 16 * 1024;
    let cap = match (reply, expected_method) {
        (true, _) => 4 * 1024 * 1024,
        // One byte of a valid continuation body may take six bytes as a JSON escape.
        // The typed request still bounds the decoded body and verifies its digest.
        (false, Some(CONTINUE_MATTER_WORKER)) => METADATA + 6 * MAX_DELIVERY_BODY_BYTES,
        _ => METADATA,
    };
    let Ok(decoded) = crate::decode_unique_json(
        bytes,
        crate::JsonLimits {
            bytes: cap,
            nodes: if reply { 65536 } else { 64 },
            depth: 16,
            string_bytes: cap,
        },
    ) else {
        return false;
    };
    let Some(obj) = decoded.value.as_object() else {
        return false;
    };
    decoded.value["jsonrpc"] == "2.0"
        && (decoded.value["id"].is_u64() || decoded.value["id"].as_str().is_some_and(token))
        && if reply {
            obj.len() == 3 && (obj.contains_key("result") != obj.contains_key("error"))
        } else {
            obj.len() == 4
                && obj.contains_key("params")
                && obj.contains_key("method")
                && expected_method.is_none_or(|m| decoded.value["method"] == m)
        }
}

pub(crate) fn token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && !s.chars().any(|c| c.is_control() || c.is_whitespace())
}
