#![forbid(unsafe_code)]
use peer_contract::{common::BotStateSummary, responses::DesktopColumnWidths};

// Exercise the local untagged enums through their actual DTOs. An invalid
// legacy scalar must not erase the neighbouring column or unread count.
#[test]
fn legacy_width_and_attention_scalars_accept_all_json_shapes() {
    for raw in [
        "null",
        "true",
        "false",
        "-42",
        "42",
        "3.14",
        r#""abc""#,
        r#"[1,"x",null,{"k":2}]"#,
        r#"{"nested":[1,true,null]}"#,
        "18446744073709551615",
        "1e200",
    ] {
        let state: BotStateSummary =
            serde_json::from_str(&format!(r#"{{"needsYou":{raw},"unread":2}}"#)).unwrap();
        assert_eq!(state.unread, 2);
        let widths: DesktopColumnWidths = serde_json::from_str(&format!("[{raw},459.0]")).unwrap();
        assert_eq!(widths.0[1], 459);
    }
}
