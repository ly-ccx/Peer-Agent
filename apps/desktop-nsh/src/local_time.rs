use chrono::{DateTime, Local, Utc};
pub(crate) fn instant(raw: &str) -> Option<DateTime<Utc>> {
    let raw = raw.trim();
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.to_utc())
        .or_else(|| DateTime::from_timestamp_millis(raw.parse().ok()?))
}
pub fn value(raw: &serde_json::Value) -> String {
    raw.as_str()
        .map(display)
        .or_else(|| raw.as_i64().map(|n| display(&n.to_string())))
        .unwrap_or_default()
}
pub fn display(raw: &str) -> String {
    instant(raw)
        .map(|dt| dt.with_timezone(&Local).format("%H:%M").to_string())
        .unwrap_or_else(|| raw.to_owned())
}
pub fn date_time(raw: &str) -> String {
    instant(raw)
        .map(|dt| dt.with_timezone(&Local).format("%-m/%-d %H:%M").to_string())
        .unwrap_or_else(|| raw.to_owned())
}
#[test]
fn utc_and_millis_have_the_same_local_time() {
    let dt = instant("2026-12-21T02:21:00Z").unwrap();
    assert_eq!(instant(&dt.timestamp_millis().to_string()), Some(dt));
    assert_eq!(
        dt.with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
            .format("%H:%M")
            .to_string(),
        "10:21"
    );
}
