use super::secrets::{CredentialKind, credential_kind};
use peer_protocol::memory::{
    MemoryKind, MemoryStatus, MemoryTrust, valid_memory_id, windows_reserved_name,
};
use serde::de::DeserializeOwned;
use std::collections::BTreeSet;
use time::{
    Date, OffsetDateTime, UtcOffset,
    format_description::well_known::{Iso8601, Rfc3339},
};
use yaml_rust2::{
    parser::{Event, Parser},
    scanner::{Marker, TScalarStyle},
};

pub(super) const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryFrontmatter {
    pub id: String,
    pub title: String,
    pub kind: MemoryKind,
    pub trust: MemoryTrust,
    pub status: MemoryStatus,
    pub pinned: bool,
    pub updated_at: String,
    pub expires_at: Option<String>,
    pub anchors: Vec<String>,
    pub details: MemoryDetails,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoryDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub importance: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applicability: Option<Applicability>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correction_count: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<QuotedSource>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Applicability {
    pub condition: Option<String>,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuotedSource {
    pub kind: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub quote: String,
}

pub(super) struct Parsed<'a> {
    pub(super) metadata: MemoryFrontmatter,
    pub(super) body: &'a str,
    pub(super) id_insert: usize,
    pub(super) line_end: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum FormatError {
    Invalid {
        line: usize,
        column: usize,
        reason: &'static str,
    },
    Secret(CredentialKind),
}

impl FormatError {
    fn yaml(marker: Marker, reason: &'static str) -> Self {
        Self::Invalid {
            line: marker.line() + 1,
            column: marker.col() + 1,
            reason,
        }
    }

    fn at_start(reason: &'static str) -> Self {
        Self::Invalid {
            line: 1,
            column: 1,
            reason,
        }
    }
}

type FormatResult<T> = Result<T, FormatError>;

pub(super) fn parse(bytes: &[u8]) -> FormatResult<Parsed<'_>> {
    // Report credentials before syntactic errors. Never expose parser diagnostics or
    // strings decoded from YAML on error.
    let input = std::str::from_utf8(bytes).map_err(|_| FormatError::at_start("invalid_utf8"))?;
    if let Some(kind) = credential_kind(input) {
        return Err(FormatError::Secret(kind));
    }
    let text = input.strip_prefix('\u{feff}').unwrap_or(input);
    let Some((opening, rest)) = text.split_once('\n') else {
        return Err(FormatError::at_start("frontmatter_delimiter"));
    };
    let line_end = if opening == "---\r" { "\r\n" } else { "\n" };
    if opening != "---" && opening != "---\r" {
        return Err(FormatError::at_start("frontmatter_delimiter"));
    }
    let id_insert = input.len() - rest.len();
    let mut header_len = 0;
    let mut end = None;
    for line in rest.split_inclusive('\n') {
        if header_len > MAX_HEADER_BYTES {
            return Err(FormatError::at_start("frontmatter_limit"));
        }
        let marker = line.trim_end_matches('\n').trim_end_matches('\r');
        if marker == "---" {
            end = Some((header_len, header_len + line.len()));
            break;
        }
        if marker == "..." || marker.starts_with("... ") || marker.starts_with("--- ") {
            return Err(FormatError::at_start("multiple_documents"));
        }
        header_len += line.len();
    }
    let (header_end, body_offset) =
        end.ok_or_else(|| FormatError::at_start("frontmatter_delimiter"))?;
    let body = &rest[body_offset..];
    if body.lines().next().is_some_and(|line| {
        line == "---" || line == "..." || line.starts_with("--- ") || line.starts_with("... ")
    }) {
        return Err(FormatError::at_start("multiple_documents"));
    }
    let metadata = parse_mapping(&rest[..header_end])?;
    Ok(Parsed {
        metadata,
        body,
        id_insert,
        line_end,
    })
}

fn parse_mapping(header: &str) -> FormatResult<MemoryFrontmatter> {
    let mut parser = Parser::new_from_str(header);
    let _ = next(&mut parser)?;
    let (event, marker) = next(&mut parser)?;
    if event != Event::DocumentStart || next(&mut parser)?.0 != Event::MappingStart(0, None) {
        return Err(FormatError::yaml(marker, "expected_mapping"));
    }
    let mut metadata = MemoryFrontmatter {
        id: String::new(),
        title: String::new(),
        kind: MemoryKind::Fact,
        trust: MemoryTrust::Stated,
        status: MemoryStatus::Active,
        pinned: false,
        updated_at: String::new(),
        expires_at: None,
        anchors: Vec::new(),
        details: MemoryDetails::default(),
    };
    let mut details = serde_json::Map::new();
    let mut seen = BTreeSet::new();
    loop {
        let (key, marker) = next(&mut parser)?;
        if key == Event::MappingEnd {
            break;
        }
        let key = scalar(key, marker)?.0;
        if !matches!(
            key.as_str(),
            "id" | "title"
                | "kind"
                | "trust"
                | "status"
                | "pinned"
                | "updated_at"
                | "expires_at"
                | "anchors"
                | "scope"
                | "importance"
                | "topic_key"
                | "topic_value"
                | "applicability"
                | "created_at"
                | "last_used_at"
                | "use_count"
                | "correction_count"
                | "tags"
                | "supersedes"
                | "sources"
        ) {
            return Err(FormatError::yaml(marker, "unknown_key"));
        }
        if !seen.insert(key.clone()) {
            return Err(FormatError::yaml(marker, "duplicate_key"));
        }
        let (value, marker) = next(&mut parser)?;
        if matches!(
            key.as_str(),
            "scope"
                | "importance"
                | "topic_key"
                | "topic_value"
                | "applicability"
                | "created_at"
                | "last_used_at"
                | "use_count"
                | "correction_count"
                | "tags"
                | "supersedes"
                | "sources"
        ) {
            details.insert(key, detail_value(&mut parser, value, marker, 0)?);
            continue;
        }
        if key == "anchors" {
            if value != Event::SequenceStart(0, None) {
                return Err(FormatError::yaml(marker, "expected_anchor_sequence"));
            }
            loop {
                let (value, marker) = next(&mut parser)?;
                if value == Event::SequenceEnd {
                    break;
                }
                let (path, style) = scalar(value, marker)?;
                check_string_style(&path, style, marker)?;
                if !valid_anchor(&path) {
                    return Err(FormatError::yaml(marker, "invalid_anchor"));
                }
                metadata.anchors.push(path);
            }
            continue;
        }

        let (value, style) = scalar(value, marker)?;
        if key != "pinned" {
            check_string_style(&value, style, marker)?;
        }
        match key.as_str() {
            "id" if valid_memory_id(&value) => metadata.id = value,
            "title" if !value.trim().is_empty() => metadata.title = value,
            "kind" => metadata.kind = enum_value(value, marker)?,
            "trust" => metadata.trust = enum_value(value, marker)?,
            "status" => metadata.status = enum_value(value, marker)?,
            "pinned"
                if style == TScalarStyle::Plain && matches!(value.as_str(), "true" | "false") =>
            {
                metadata.pinned = value == "true"
            }
            "updated_at" if valid_utc(&value) => metadata.updated_at = value,
            "expires_at" if valid_expiration(&value) => metadata.expires_at = Some(value),
            _ => return Err(FormatError::yaml(marker, "invalid_value")),
        }
    }
    for key in ["title", "kind", "trust", "status", "pinned", "updated_at"] {
        if !seen.contains(key) {
            return Err(FormatError::yaml(marker, "missing_required_key"));
        }
    }
    if next(&mut parser)?.0 != Event::DocumentEnd || next(&mut parser)?.0 != Event::StreamEnd {
        return Err(FormatError::yaml(marker, "multiple_documents"));
    }
    metadata.details = serde_json::from_value(details.into())
        .map_err(|_| FormatError::at_start("invalid_details"))?;
    let details = &metadata.details;
    if details.topic_key.is_some() != details.topic_value.is_some()
        || details.topic_key.as_ref().is_some_and(|v| {
            v.is_empty()
                || v.len() > 120
                || !v
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
        })
        || details
            .topic_value
            .as_ref()
            .is_some_and(|v| v.trim().is_empty() || v.chars().count() > 200)
        || details.importance.is_some_and(|v| !(1..=5).contains(&v))
        || details
            .created_at
            .iter()
            .chain(&details.last_used_at)
            .any(|v| OffsetDateTime::parse(v, &Rfc3339).is_err())
        || details.tags.len() > 16
        || details
            .tags
            .iter()
            .any(|t| t.is_empty() || t.chars().count() > 64 || t.chars().any(char::is_whitespace))
        || details.supersedes.iter().any(|id| !valid_memory_id(id))
        || details.sources.iter().any(|s| {
            s.quote.trim().is_empty() || s.reference.trim().is_empty() || s.kind.trim().is_empty()
        })
        || details
            .applicability
            .iter()
            .flat_map(|a| &a.paths)
            .any(|p| {
                p.starts_with('/')
                    || p.contains(['\\', ':'])
                    || p.split('/').any(|s| matches!(s, "" | "." | ".."))
            })
    {
        return Err(FormatError::at_start("invalid_details"));
    }
    Ok(metadata)
}

fn detail_value<I: Iterator<Item = char>>(
    parser: &mut Parser<I>,
    event: Event,
    marker: Marker,
    depth: usize,
) -> FormatResult<serde_json::Value> {
    use serde_json::Value;
    if depth > 4 {
        return Err(FormatError::yaml(marker, "invalid_details"));
    }
    match event {
        Event::SequenceStart(0, None) => {
            let mut values = Vec::new();
            loop {
                let (event, at) = next(parser)?;
                if event == Event::SequenceEnd {
                    break;
                }
                values.push(detail_value(parser, event, at, depth + 1)?);
            }
            Ok(Value::Array(values))
        }
        Event::MappingStart(0, None) => {
            let mut values = serde_json::Map::new();
            loop {
                let (event, at) = next(parser)?;
                if event == Event::MappingEnd {
                    break;
                }
                let key = scalar(event, at)?.0;
                let (value, at) = next(parser)?;
                if values
                    .insert(key, detail_value(parser, value, at, depth + 1)?)
                    .is_some()
                {
                    return Err(FormatError::yaml(at, "duplicate_key"));
                }
            }
            Ok(Value::Object(values))
        }
        other => {
            let (s, style) = scalar(other, marker)?;
            if style == TScalarStyle::Plain {
                if s == "null" {
                    return Ok(Value::Null);
                }
                if let Ok(n) = s.parse::<u64>() {
                    return Ok(n.into());
                }
            }
            check_string_style(&s, style, marker)?;
            Ok(Value::String(s))
        }
    }
}

fn next<I: Iterator<Item = char>>(parser: &mut Parser<I>) -> FormatResult<(Event, Marker)> {
    parser
        .next_token()
        .map_err(|error| FormatError::yaml(*error.marker(), "invalid_yaml"))
}

fn scalar(event: Event, marker: Marker) -> FormatResult<(String, TScalarStyle)> {
    let Event::Scalar(value, style, 0, None) = event else {
        return Err(FormatError::yaml(marker, "expected_untagged_scalar"));
    };
    if let Some(kind) = credential_kind(&value) {
        return Err(FormatError::Secret(kind));
    }
    Ok((value, style))
}

fn check_string_style(value: &str, style: TScalarStyle, marker: Marker) -> FormatResult<()> {
    // YAML's core schema resolves plain numbers, booleans and null. The timestamps
    // intentionally use YAML 1.2 string semantics and are validated separately.
    if style == TScalarStyle::Plain
        && !matches!(
            yaml_rust2::Yaml::from_str(value),
            yaml_rust2::Yaml::String(_)
        )
    {
        return Err(FormatError::yaml(marker, "expected_string"));
    }
    Ok(())
}

fn enum_value<T: DeserializeOwned>(value: String, marker: Marker) -> FormatResult<T> {
    serde_json::from_value(serde_json::Value::String(value))
        .map_err(|_| FormatError::yaml(marker, "invalid_enum"))
}

fn valid_utc(value: &str) -> bool {
    !value.ends_with("-00:00")
        && OffsetDateTime::parse(value, &Rfc3339)
            .is_ok_and(|timestamp| timestamp.offset() == UtcOffset::UTC)
}

fn valid_expiration(value: &str) -> bool {
    OffsetDateTime::parse(value, &Rfc3339).is_ok()
        || (value.len() == 10 && Date::parse(value, &Iso8601::DATE).is_ok())
}

pub(super) fn valid_anchor(path: &str) -> bool {
    !path.is_empty() && path.split('/').all(portable_component)
}

pub(super) fn portable_component(component: &str) -> bool {
    !component.is_empty()
        && !matches!(component, "." | "..")
        && !component.ends_with(['.', ' '])
        && !component.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !component.chars().any(char::is_control)
        && !windows_reserved_name(component)
}

/// Comparisons are byte-for-byte except for CRLF as a representation of LF.
pub fn equivalent_markdown_body(before: &str, after: &str) -> bool {
    before
        .bytes()
        .enumerate()
        .filter_map(|(i, byte)| {
            (byte != b'\r' || before.as_bytes().get(i + 1) != Some(&b'\n')).then_some(byte)
        })
        .eq(after.bytes().enumerate().filter_map(|(i, byte)| {
            (byte != b'\r' || after.as_bytes().get(i + 1) != Some(&b'\n')).then_some(byte)
        }))
}

pub(super) fn render(metadata: &MemoryFrontmatter, body: &str) -> Vec<u8> {
    // JSON double-quoted strings are valid YAML 1.2 scalars.
    let quoted = |value: &str| serde_json::to_string(value).expect("string is serializable");
    let mut result = format!(
        "---\nid: {}\ntitle: {}\nkind: {}\ntrust: {}\nstatus: {}\npinned: {}\nupdated_at: {}\n",
        quoted(&metadata.id),
        quoted(&metadata.title),
        metadata.kind.as_str(),
        metadata.trust.as_str(),
        metadata.status.as_str(),
        metadata.pinned,
        quoted(&metadata.updated_at),
    );
    if let Some(expiration) = &metadata.expires_at {
        result.push_str(&format!("expires_at: {}\n", quoted(expiration)));
    }
    if !metadata.anchors.is_empty() {
        result.push_str("anchors:\n");
        for anchor in &metadata.anchors {
            result.push_str(&format!("  - {}\n", quoted(anchor)));
        }
    }
    if let Some(details) = serde_json::to_value(&metadata.details)
        .expect("serializable metadata")
        .as_object()
    {
        for (key, value) in details {
            result.push_str(&format!("{key}: {value}\n"));
        }
    }
    result.push_str("---\n");
    result.push_str(body);
    result.into_bytes()
}
