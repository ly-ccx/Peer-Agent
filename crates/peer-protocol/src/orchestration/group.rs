//! Additional constraints shared by managed, native and MCP group calls.
use serde_json::Value;

pub fn group_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            14 => b == b'4',
            19 => matches!(b, b'8' | b'9' | b'a' | b'b'),
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}
fn identifier(v: &Value) -> bool {
    v.as_str()
        .is_some_and(|s| !s.trim().is_empty() && s.len() <= 200 && !s.chars().any(char::is_control))
}
pub fn valid(name: &str, v: &Value) -> bool {
    let Some(fields) = v.as_object() else {
        return false;
    };
    if v.to_string().len() > super::MAX_INPUT_BYTES
        || (fields.contains_key("before_cursor") && fields.contains_key("after_seq"))
        || (fields.contains_key("reply_to_bot_id") && !fields.contains_key("text"))
    {
        return false;
    }
    fields.iter().all(|(k, x)| match k.as_str() {
        "operation_id" => x
            .as_str()
            .is_some_and(|s| super::valid_operation(s) && s.as_bytes()[0].is_ascii_alphanumeric()),
        "group_id" => x.as_str().is_some_and(group_id),
        "member_bot_ids" => x
            .as_array()
            .is_some_and(|ids| (1..=6).contains(&ids.len()) && ids.iter().all(identifier)),
        "reply_to_bot_id" => identifier(x),
        "title" => x.as_str().is_some_and(|s| {
            !s.chars().any(char::is_control) && (1..=80).contains(&s.trim().chars().count())
        }),
        "text" => x
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && s.len() <= 4096 && !s.contains('\0')),
        "before_cursor" | "cursor" => x
            .as_str()
            .is_some_and(|s| !s.contains('\0') && (1..=512).contains(&s.len())),
        "limit" => x
            .as_u64()
            .is_some_and(|n| (1..=if name == "group_list" { 20 } else { 30 }).contains(&n)),
        "expected_revision" | "after_seq" => x
            .as_u64()
            .is_some_and(|n| n <= super::MAX_SAFE && (n > 0 || k == "after_seq")),
        _ => false,
    })
}

/// Copy only public reconciliation facts, never arbitrary provider details.
pub fn copy_details(code: &str, src: &Value, dst: &mut Value) {
    if code == "RATE_LIMITED" && src["retryAfterMs"].is_u64() {
        dst["retryAfterMs"] = src["retryAfterMs"].clone()
    }
    if !src["groupChatId"].as_str().is_some_and(group_id) {
        return;
    }
    if code == "GROUP_ALREADY_EXISTS" {
        dst["groupChatId"] = src["groupChatId"].clone();
    }
    if code == "OUTCOME_UNKNOWN"
        && src["created"] == true
        && src["openingStatus"] == "pending_reconcile"
        && src["operationId"]
            .as_str()
            .is_some_and(super::valid_operation)
    {
        for key in ["operationId", "groupChatId", "created", "openingStatus"] {
            dst[key] = src[key].clone();
        }
    }
}
