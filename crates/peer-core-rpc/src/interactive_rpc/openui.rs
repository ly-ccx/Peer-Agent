//! Pure Rust OpenUI DSL Parser, ADR 118 Policy Validator, Bounded Pure Evaluator,
//! State Admission Filter, and `NativeInteractiveContentBridge`.
//!
//! Replaces the retired Electron interactive validation worker callback completely.

use peer_project_agent::interactive_results::{
    InteractiveContentBridge, InteractiveValidationError,
};
use peer_protocol::interactive_result::{interactive_canonical_json, interactive_json_digest};
use peer_runtime::CancellationToken;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    pin::Pin,
    sync::LazyLock,
};

pub(crate) const CONTENT_SCHEMA_VERSION: u64 = 1;
pub(crate) const LIBRARY_VERSION: &str = "peer-basic-1";
pub(crate) const ENGINE_VERSION: &str = "openui-lang-core-1.0.0";
pub(crate) const SPEC_HASH: &str =
    "sha256:37505cc28779ca4e18facf09edb86db7a01a64d58b0acc22841b168707dc3d24";
const NUMBER_POLICY: &str = "IEEE754; Decimal uses fixed 0-6 places; units are explicit";

pub(crate) const PROGRAM_BYTES_LIMIT: usize = 64 * 1024;
pub(crate) const FALLBACK_BYTES_LIMIT: usize = 32 * 1024;
pub(crate) const INPUT_BYTES_LIMIT: usize = 512 * 1024;
pub(crate) const BINDINGS_LIMIT: usize = 16;
pub(crate) const AST_NODES_LIMIT: usize = 1000;
pub(crate) const AST_DEPTH_LIMIT: usize = 24;
pub(crate) const EXPANDED_NODES_LIMIT: usize = 300;
pub(crate) const EXPANDED_DEPTH_LIMIT: usize = 12;
pub(crate) const STATE_FIELDS_LIMIT: usize = 64;
pub(crate) const STATE_BYTES_LIMIT: usize = 64 * 1024;
pub(crate) const COLLECTION_ITEMS_LIMIT: usize = 500;
pub(crate) const TEXT_CHARS_LIMIT: usize = 8192;
pub(crate) const CHART_SERIES_LIMIT: usize = 6;
pub(crate) const CHART_POINTS_LIMIT: usize = 500;
pub(crate) const EVALUATION_STEPS_LIMIT: usize = 40_000;
pub(crate) const LOCAL_ACTION_STEPS_LIMIT: usize = 16;

pub(crate) const CATALOG_PROMPT: &str = "Peer interactive result language (trusted catalog rules; not runtime authority).\n\
Library peer-basic-1; specHash sha256:37505cc28779ca4e18facf09edb86db7a01a64d58b0acc22841b168707dc3d24.\n\
Publish only if publish_interactive_result is projected for this turn. Inspectors never gain publish rights. The result uses a fixed snapshot.\n\
Default to plain Markdown for status reports, Git branch or commit checks, code-change summaries, static lists, and plain-text Worker reports. Never publish a card that wraps or repeats prose already in the reply. Publish when the user or delegated task explicitly requests an interactive view, dashboard, calculator, filter, chart, or visual comparison, or when genuine controls or a structured visual comparison add value Markdown cannot express clearly.\n\
DSL: one name=expression per line; root=component is required. Component arguments are positional in the order below; optional trailing arguments may be omitted. Arrays use [], objects use {key:value}. Use references by name. State defaults are $name=finiteNumber|string|boolean literals; use $name directly in each input value position. Never quote a state binding.\n\
Functions use @Name(args). Operators: + - * / % == != > < >= <= && || ! and ternary ?:; numeric operands must be numbers, never divide/modulo by zero. No loops, recursion, dynamic functions, JavaScript, HTML, CSS, URLs, imports, Query, Mutation, MCP, network, Now or Random. Only the names below exist.\n\
key means /^[a-zA-Z][a-zA-Z0-9_-]{0,63}$/. All numbers are finite IEEE754; specify units. Decimal uses 0..6 decimal places. Layout children contain only registered elements. IDs and table row keys must be stable and unique. Chart xKey values are unique; series values are numeric.\n\
Components:\n\
Col(children:JSON[0..300]) — Vertical layout.\n\
Row(children:JSON[0..300]) — Responsive horizontal layout.\n\
Card(title:string[1..160],children:JSON[0..300]) — Titled group.\n\
Title(text:string[0..8192]) — Result heading.\n\
Text(text:string[0..8192]) — Plain factual or explanatory text.\n\
Caption(text:string[0..8192]) — Supporting plain text.\n\
Divider() — Section separator.\n\
Metric(label:string[1..160],value:string[0..8192]|number,unit?:string[0..32]) — Labeled number or text, with explicit unit.\n\
Table(label:string[1..160],columns:{key:key,label:string[1..160]}[1..20],rows:JSON[0..500],rowKey:key) — Bounded table with local pagination.\n\
Chart(label:string[1..160],kind:\"bar\"|\"line\",xKey:key,series:{key:key,label:string[1..160]}[1..6],rows:JSON[0..500]) — Bounded bar or line chart with equivalent data table.\n\
Input(id:key,label:string[1..160],value:string[0..8192]) — Labeled text state binding.\n\
NumberInput(id:key,label:string[1..160],value:number,min:number,max:number,step:number>0) — Labeled finite numeric state binding; min/max/positive step.\n\
Select(id:key,label:string[1..160],value:string[0..8192],options:{value:string[0..8192],label:string[1..160]}[1..100]) — Labeled local selection from declared options.\n\
Checkbox(id:key,label:string[1..160],value:boolean) — Labeled boolean state binding.\n\
Slider(id:key,label:string[1..160],value:number,min:number,max:number,step:number>0) — Labeled bounded numeric state binding.\n\
Button(label:string[1..160],action:LocalAction) — Local @Set or @Reset action only.\n\
SourceReference(bindingId:key,label:string[1..160]) — Source for an admitted literal bindingId; never a URL or path.\n\
Pure functions (bounded rows, own fields only):\n\
@Data(bindingId:key) -> JSON — Read an admitted immutable data binding by literal bindingId.\n\
@RowsWhere(rows:JSON[0..500],field:key,comparison:\"eq\"|\"ne\"|\"gt\"|\"gte\"|\"lt\"|\"lte\"|\"contains\",value:string[0..8192]|number|boolean|null) -> JSON[0..500] — Filter finite rows by own field, comparison eq/ne/gt/gte/lt/lte/contains and scalar value.\n\
@Total(rows:JSON[0..500],field:key) -> number — Sum finite numeric own-field values. Missing/non-numeric values are errors.\n\
@RowCount(rows:JSON[0..500]) -> number — Count the bounded rows actually provided.\n\
@GroupTotals(rows:JSON[0..500],groupField:key,valueField:key) -> JSON[0..500] — Group bounded rows by a scalar own field and sum a numeric field. Returns group and total rows.\n\
@Decimal(value:number,places:integer[0..6]) -> string[0..8192] — Format a finite value with 0-6 decimal places; no implicit currency or locale.\n\
LocalAction: @Set($declaredState,expression), @Reset($declaredState,...), or @Action([these actions]). Set/Reset cannot call tools, send messages, write project files or modify data bindings. Do not use permission/grant/evidence/taskstatus/executionstatus/accepted/approval as state names.\n\
Limits: program 64KiB; fallback 32KiB; input snapshots total 512KiB, <=16 bindings; AST <=1000 nodes/depth24; expanded elements <=300/depth12; state <=64 fields/64KiB; strings <=8192 chars; collections <=500; table <=20 columns, local pages <=100 rows/1000 cells; chart <=6 series/500 total points. Pure evaluation has a shared 40000-step budget; do not multiply expensive nested computations.\n\
Materials: copy host interactiveMaterial.source from actual Tool Results (payload/json), or an admitted fixed user-material reference from L7 context (text/json); choose bounded fields/rows. @Data requires an existing literal bindingId. Keep exact source version/classification/redaction/truncation; no file reread, preview padding or fabricated Evidence. model-data is always an assumption/example. Missing canonical data requires an ordinary governed read or honest text fallback.\n\
Publication: explicit create, or revise with an admitted owner/resultId/contentVersion base. Same call ID always has identical parameters; use a new ID only for a known noncommitted corrected candidate. At most two content repairs after the initial validation failure, within the original work budget. Pending/unknown means inspect the original publication target, never replay with another ID. Version conflict never auto-rebases or creates a substitute result.\n\
inspect_interactive_result: main Bot metadata/text only; worker/Verifier may read fixed program, selected bindings and bounded evaluation. Evaluation uses validated initial values, or an explicitly admitted frozen user followup; never latest UI state. Publish/read/compute Evidence proves those operations, not source business truth, verification or acceptance.\n\
Example (model assumption; inputs=[]):\n\
$budget=100\n\
root=Col([Title(\"Estimate\"),NumberInput(\"budget\",\"Budget\",$budget,0,10000,1),Metric(\"Double\",$budget*2,\"USD\"),Button(\"Reset\",@Reset($budget))])";

const COMPONENTS: &[&str] = &[
    "Col",
    "Row",
    "Card",
    "Title",
    "Text",
    "Caption",
    "Divider",
    "Metric",
    "Table",
    "Chart",
    "Input",
    "NumberInput",
    "Select",
    "Checkbox",
    "Slider",
    "Button",
    "SourceReference",
];

const FUNCTIONS: &[&str] = &[
    "Data",
    "RowsWhere",
    "Total",
    "RowCount",
    "GroupTotals",
    "Decimal",
];

const ACTIONS: &[&str] = &["Set", "Reset", "Action"];

const GOVERNANCE_STATE: &[&str] = &[
    "permission",
    "grant",
    "evidence",
    "taskstatus",
    "executionstatus",
    "accepted",
    "approval",
];

const AST_KINDS: &[&str] = &[
    "Comp",
    "Str",
    "Num",
    "Bool",
    "Null",
    "Arr",
    "Obj",
    "Ref",
    "Ph",
    "StateRef",
    "RuntimeRef",
    "BinOp",
    "UnaryOp",
    "Ternary",
    "Member",
    "Index",
    "Assign",
];

fn err(code: &str, path: &str, details: &str) -> InteractiveValidationError {
    InteractiveValidationError::new(
        code,
        path.chars().take(240).collect::<String>(),
        details.chars().take(240).collect::<String>(),
    )
}

fn is_forbidden_key(k: &str) -> bool {
    matches!(k, "__proto__" | "prototype" | "constructor")
}

fn is_component(name: &str) -> bool {
    COMPONENTS.contains(&name)
}

fn is_function(name: &str) -> bool {
    FUNCTIONS.contains(&name)
}

fn is_action(name: &str) -> bool {
    ACTIONS.contains(&name)
}

fn is_reserved_name(name: &str) -> bool {
    is_component(name) || is_function(name) || is_action(name)
}

fn is_safe_key(v: &str) -> bool {
    if v.is_empty() || v.len() > 64 || is_forbidden_key(v) {
        return false;
    }
    let bytes = v.as_bytes();
    bytes[0].is_ascii_alphabetic()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

fn is_state_key(v: &str) -> bool {
    let Some(rest) = v.strip_prefix('$') else {
        return false;
    };
    if rest.is_empty() || rest.len() > 64 || is_forbidden_key(rest) {
        return false;
    }
    let bytes = rest.as_bytes();
    bytes[0].is_ascii_alphabetic()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn is_valid_label(v: &str) -> bool {
    let len = v.chars().count();
    (1..=160).contains(&len)
}

fn is_valid_text(v: &str) -> bool {
    v.chars().count() <= TEXT_CHARS_LIMIT
}

fn json_number_f64(v: &Value) -> Result<f64, InteractiveValidationError> {
    let n = v
        .as_f64()
        .ok_or_else(|| err("non_finite_value", "", "expected finite number"))?;
    if !n.is_finite() {
        return Err(err("non_finite_value", "", "non-finite number"));
    }
    Ok(if n == 0.0 { 0.0 } else { n })
}

fn f64_to_json(n: f64) -> Result<Value, InteractiveValidationError> {
    if !n.is_finite() {
        return Err(err("non_finite_value", "", "non-finite number"));
    }
    let clean = if n == 0.0 { 0.0 } else { n };
    if clean.fract() == 0.0 && clean >= -(1i64 << 53) as f64 && clean <= (1i64 << 53) as f64 {
        return Ok(json!(clean as i64));
    }
    serde_json::Number::from_f64(clean)
        .map(Value::Number)
        .ok_or_else(|| err("non_finite_value", "", "non-finite number"))
}

// ---------------------------------------------------------------------------
// State Admission (credential / secret / native grant payload filter)
// ---------------------------------------------------------------------------

static CREDENTIAL_FIELD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|private[_-]?key|password|secret[_-]?access[_-]?key)$",
    )
    .expect("valid regex")
});

static CREDENTIAL_TEXT_RES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"AKIA[0-9A-Z]{16}",
        r"(?i)\bsk-[A-Za-z0-9_-]{8,}",
        r"(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{20,}|xox[baprs]-[A-Za-z0-9-]{20,}|AIza[A-Za-z0-9_-]{30,})",
        r"(?i)\bBearer\s+[A-Za-z0-9._~+/-]+=*",
        r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}",
        r"-----BEGIN (?:[A-Z0-9]+ )?PRIVATE KEY-----",
        r"(?i)\b(?:api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|password|aws_secret_access_key|[A-Z][A-Z0-9_]*_(?:TOKEN|SECRET|PASSWORD))\s*=\s*[^\s]+",
        r#"(?i)(?:^|[{,\s])["']?(?:api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|password)["']?\s*:\s*["']?[^"'\s,}]+"#,
        r"(?i)[a-z][a-z0-9+.-]*://[^\s/@]+@",
        r"(?i)[?&](?:api[_-]?key|access[_-]?token|token|password|secret)=[^&#\s]+",
    ]
    .into_iter()
    .map(|pat| Regex::new(pat).expect("valid regex"))
    .collect()
});

fn is_native_payload(obj: &Map<String, Value>) -> bool {
    if obj.get("grantId").and_then(Value::as_str).is_some()
        && ((obj.get("granted").and_then(Value::as_bool).is_some()
            && obj.get("toolCallId").and_then(Value::as_str).is_some())
            || (obj.get("capabilityId").and_then(Value::as_str).is_some()
                && obj.get("decision").and_then(Value::as_str).is_some()))
    {
        return true;
    }
    if obj.get("granted").and_then(Value::as_bool).is_some()
        && obj.get("scope").is_some_and(Value::is_object)
    {
        return true;
    }
    if obj.get("approvalId").and_then(Value::as_str).is_some()
        && obj.get("capabilityId").and_then(Value::as_str).is_some()
        && obj.get("argsDigest").and_then(Value::as_str).is_some()
    {
        return true;
    }
    if obj.get("kind").and_then(Value::as_str) == Some("capability-approval")
        && obj.get("approvalKind").and_then(Value::as_str).is_some()
    {
        return true;
    }
    if obj.get("viewId").and_then(Value::as_str).is_some()
        && obj.get("generation").and_then(Value::as_str).is_some()
        && obj.get("token").and_then(Value::as_str).is_some()
    {
        return true;
    }
    false
}

pub(crate) fn assert_state_material(value: &Value) -> Result<(), InteractiveValidationError> {
    let mut remaining = EVALUATION_STEPS_LIMIT as isize;
    fn visit(
        current: &Value,
        depth: usize,
        remaining: &mut isize,
    ) -> Result<(), InteractiveValidationError> {
        *remaining -= 1;
        if *remaining < 0 || depth > 16 {
            return Err(err("resource_limit", "", "state_admission"));
        }
        match current {
            Value::String(s) => {
                if CREDENTIAL_TEXT_RES.iter().any(|re| re.is_match(s)) {
                    return Err(err("interactive_state_protected", "", ""));
                }
                let trimmed = s.trim();
                let inner = if trimmed.starts_with("```") && trimmed.ends_with("```") {
                    trimmed
                        .trim_start_matches("```json")
                        .trim_start_matches("```JSON")
                        .trim_start_matches("```")
                        .trim_end_matches("```")
                        .trim()
                } else {
                    trimmed
                };
                if (inner.starts_with('{') || inner.starts_with('[') || inner.starts_with('"'))
                    && let Ok(parsed) = serde_json::from_str::<Value>(inner)
                {
                    check_bounded_json(
                        &parsed,
                        STATE_BYTES_LIMIT,
                        COLLECTION_ITEMS_LIMIT,
                        16,
                        TEXT_CHARS_LIMIT,
                        None,
                    )?;
                    visit(&parsed, depth + 1, remaining)?;
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    visit(item, depth + 1, remaining)?;
                }
            }
            Value::Object(map) => {
                if is_native_payload(map) {
                    return Err(err("interactive_state_protected", "", ""));
                }
                for (k, v) in map {
                    if CREDENTIAL_FIELD_RE.is_match(k)
                        && v.as_str().is_some_and(|s| !s.trim().is_empty())
                    {
                        return Err(err("interactive_state_protected", "", ""));
                    }
                    visit(v, depth + 1, remaining)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    visit(value, 0, &mut remaining)
}

pub(crate) fn reject_engine_data(value: &Value) -> Result<(), InteractiveValidationError> {
    match value {
        Value::Object(map) => {
            if map
                .get("k")
                .and_then(Value::as_str)
                .is_some_and(|k| AST_KINDS.contains(&k))
                || map.get("type").and_then(Value::as_str) == Some("element")
                || map.contains_key("__reactive")
            {
                return Err(err("invalid_data_marker", "", ""));
            }
            for v in map.values() {
                reject_engine_data(v)?;
            }
        }
        Value::Array(arr) => {
            for item in arr {
                reject_engine_data(item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn check_bounded_json(
    value: &Value,
    max_bytes: usize,
    max_items: usize,
    max_depth: usize,
    max_string_chars: usize,
    mut budget: Option<&mut isize>,
) -> Result<(), InteractiveValidationError> {
    let mut visited = 0usize;
    fn visit(
        current: &Value,
        depth: usize,
        max_items: usize,
        max_depth: usize,
        max_string_chars: usize,
        visited: &mut usize,
        budget: &mut Option<&mut isize>,
    ) -> Result<(), InteractiveValidationError> {
        *visited += 1;
        if *visited > EVALUATION_STEPS_LIMIT || depth > max_depth {
            return Err(err("resource_limit", "", "depth_or_steps"));
        }
        if let Some(b) = budget.as_deref_mut() {
            let cost = 1 + match current {
                Value::String(s) => s.len().div_ceil(64) as isize,
                _ => 0,
            };
            *b -= cost;
            if *b < 0 {
                return Err(err("resource_limit", "", "evaluation_steps"));
            }
        }
        match current {
            Value::Null | Value::Bool(_) => {}
            Value::Number(n) => {
                if !n.as_f64().is_some_and(f64::is_finite) {
                    return Err(err("non_finite_value", "", ""));
                }
            }
            Value::String(s) => {
                if s.chars().count() > max_string_chars {
                    return Err(err("resource_limit", "", "string_too_long"));
                }
            }
            Value::Array(arr) => {
                if arr.len() > max_items {
                    return Err(err("resource_limit", "", "collection_limit"));
                }
                for item in arr {
                    visit(
                        item,
                        depth + 1,
                        max_items,
                        max_depth,
                        max_string_chars,
                        visited,
                        budget,
                    )?;
                }
            }
            Value::Object(map) => {
                if map.len() > max_items {
                    return Err(err("resource_limit", "", "collection_limit"));
                }
                for (k, v) in map {
                    if is_forbidden_key(k) || k.len() > 128 {
                        return Err(err("reserved_key", k, ""));
                    }
                    visit(
                        v,
                        depth + 1,
                        max_items,
                        max_depth,
                        max_string_chars,
                        visited,
                        budget,
                    )?;
                }
            }
        }
        Ok(())
    }
    visit(
        value,
        0,
        max_items,
        max_depth,
        max_string_chars,
        &mut visited,
        &mut budget,
    )?;
    let canon = interactive_canonical_json(value).map_err(|_| err("invalid_json", "", ""))?;
    if canon.len() > max_bytes {
        return Err(err("resource_limit", "", "max_bytes"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// State Validation & Projection
// ---------------------------------------------------------------------------

pub(crate) fn validate_values(
    values: &Value,
    schema: &Value,
) -> Result<Map<String, Value>, InteractiveValidationError> {
    check_bounded_json(
        values,
        STATE_BYTES_LIMIT,
        STATE_FIELDS_LIMIT,
        16,
        TEXT_CHARS_LIMIT,
        None,
    )?;
    let Some(val_map) = values.as_object() else {
        return Err(err("invalid_state", "", ""));
    };
    let Some(schema_map) = schema.as_object() else {
        return Err(err("invalid_state", "", ""));
    };
    if val_map.len() != schema_map.len()
        || val_map.keys().any(|k| !schema_map.contains_key(k))
        || schema_map.keys().any(|k| !val_map.contains_key(k))
    {
        return Err(err("invalid_state", "", ""));
    }
    let mut normalized = Map::new();
    for (k, rule) in schema_map {
        let val = &val_map[k];
        let ty = rule.get("type").and_then(Value::as_str).unwrap_or("");
        match ty {
            "string" => {
                let Some(s) = val.as_str() else {
                    return Err(err("invalid_state", k, ""));
                };
                if let Some(opts) = rule.get("options").and_then(Value::as_array)
                    && !opts.iter().any(|o| o.as_str() == Some(s))
                {
                    return Err(err("invalid_state", k, ""));
                }
                normalized.insert(k.clone(), Value::String(s.to_owned()));
            }
            "boolean" => {
                let Some(b) = val.as_bool() else {
                    return Err(err("invalid_state", k, ""));
                };
                normalized.insert(k.clone(), Value::Bool(b));
            }
            "number" => {
                let n = json_number_f64(val).map_err(|_| err("invalid_state", k, ""))?;
                if let Some(min) = rule.get("min").and_then(Value::as_f64)
                    && n < min
                {
                    return Err(err("invalid_state", k, ""));
                }
                if let Some(max) = rule.get("max").and_then(Value::as_f64)
                    && n > max
                {
                    return Err(err("invalid_state", k, ""));
                }
                normalized.insert(k.clone(), f64_to_json(n)?);
            }
            _ => return Err(err("invalid_state", k, "")),
        }
    }
    let out_val = Value::Object(normalized.clone());
    assert_state_material(&out_val)?;
    Ok(normalized)
}

pub(crate) fn validate_state(
    values: &Value,
    schema: &Value,
    drafts: &Value,
) -> Result<(Value, Value), InteractiveValidationError> {
    let norm_values = validate_values(values, schema)?;
    let Some(schema_map) = schema.as_object() else {
        return Err(err("invalid_state", "", ""));
    };
    let drafts_obj = if drafts.is_null() {
        json!({})
    } else {
        drafts.clone()
    };
    check_bounded_json(
        &drafts_obj,
        STATE_BYTES_LIMIT,
        STATE_FIELDS_LIMIT,
        16,
        TEXT_CHARS_LIMIT,
        None,
    )?;
    let Some(drafts_map) = drafts_obj.as_object() else {
        return Err(err("invalid_input_draft", "", ""));
    };
    for (k, v) in drafts_map {
        let Some(rule) = schema_map.get(k) else {
            return Err(err("invalid_input_draft", k, ""));
        };
        let ty = rule.get("type").and_then(Value::as_str).unwrap_or("");
        if !matches!(ty, "string" | "number") {
            return Err(err("invalid_input_draft", k, ""));
        }
        let Some(s) = v.as_str() else {
            return Err(err("invalid_input_draft", k, ""));
        };
        if s.chars().count() > TEXT_CHARS_LIMIT {
            return Err(err("invalid_input_draft", k, ""));
        }
    }
    let combined = json!({ "values": norm_values, "inputDrafts": drafts_map });
    let combined_bytes = interactive_canonical_json(&combined)
        .map_err(|_| err("invalid_json", "", ""))?
        .len();
    if combined_bytes > STATE_BYTES_LIMIT {
        return Err(err("resource_limit", "", "state_bytes"));
    }
    assert_state_material(&Value::Object(drafts_map.clone()))?;
    Ok((
        Value::Object(norm_values),
        Value::Object(drafts_map.clone()),
    ))
}

pub(crate) fn project_state_text(
    content: &Value,
    values: &Map<String, Value>,
    input_drafts: Option<&Map<String, Value>>,
    fields: &[String],
    is_zh: bool,
) -> Result<String, InteractiveValidationError> {
    let Some(schema_map) = content.get("stateSchema").and_then(Value::as_object) else {
        return Err(err("invalid_state", "", ""));
    };
    if fields.len() > STATE_FIELDS_LIMIT {
        return Err(err("invalid_state", "", ""));
    }
    let mut seen = HashSet::new();
    for f in fields {
        if !seen.insert(f) || !schema_map.contains_key(f) {
            return Err(err("invalid_state", f, ""));
        }
    }

    let mut labels: HashMap<String, String> = HashMap::new();
    let mut nodes = 0usize;
    fn collect_labels(
        node: &Value,
        depth: usize,
        nodes: &mut usize,
        labels: &mut HashMap<String, String>,
    ) {
        *nodes += 1;
        if *nodes > EXPANDED_NODES_LIMIT || depth > EXPANDED_DEPTH_LIMIT {
            return;
        }
        let Some(obj) = node.as_object() else { return };
        if obj.get("type").and_then(Value::as_str) != Some("element") {
            return;
        }
        let Some(props) = obj.get("props").and_then(Value::as_object) else {
            return;
        };
        if let Some(target) = obj.get("stateTarget").and_then(Value::as_str)
            && let Some(label) = props.get("label").and_then(Value::as_str)
            && label.chars().count() <= 160
        {
            labels
                .entry(target.to_owned())
                .or_insert_with(|| label.to_owned());
        }
        if let Some(tn) = obj.get("typeName").and_then(Value::as_str)
            && matches!(tn, "Col" | "Row" | "Card")
            && let Some(children) = props.get("children").and_then(Value::as_array)
        {
            for child in children.iter().take(EXPANDED_NODES_LIMIT) {
                collect_labels(child, depth + 1, nodes, labels);
            }
        }
    }
    if let Some(tree) = content.get("tree") {
        collect_labels(tree, 0, &mut nodes, &mut labels);
    }

    let schema_keys: Vec<&String> = schema_map.keys().collect();
    let mut lines = Vec::with_capacity(fields.len());
    for key in fields {
        let label = labels.get(key).cloned().unwrap_or_else(|| {
            let idx = schema_keys
                .iter()
                .position(|k| *k == key)
                .map(|i| i + 1)
                .unwrap_or(1);
            if is_zh {
                format!("条件 {idx}")
            } else {
                format!("Condition {idx}")
            }
        });
        let raw = input_drafts
            .and_then(|d| d.get(key))
            .or_else(|| values.get(key))
            .ok_or_else(|| err("invalid_state", key, ""))?;
        let rendered = match raw {
            Value::Bool(b) => {
                if is_zh {
                    if *b { "是" } else { "否" }.to_owned()
                } else {
                    if *b { "Yes" } else { "No" }.to_owned()
                }
            }
            Value::Number(n) => {
                let f = n.as_f64().ok_or_else(|| err("invalid_state", key, ""))?;
                if !f.is_finite() {
                    return Err(err("invalid_state", key, ""));
                }
                if f == 0.0 {
                    "0".into()
                } else if f.fract() == 0.0 && f.abs() < 1e15 {
                    format!("{}", f as i64)
                } else {
                    n.to_string()
                }
            }
            Value::String(s) => {
                if s.chars().count() > TEXT_CHARS_LIMIT {
                    return Err(err("invalid_state", key, ""));
                }
                s.clone()
            }
            _ => return Err(err("invalid_state", key, "")),
        };
        lines.push(format!("{label}: {rendered}"));
    }
    Ok(lines.join("\n"))
}

// ---------------------------------------------------------------------------
// OpenUI DSL Lexer & Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Token {
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Colon,
    Dot,
    Question,
    Eq,
    EqEq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    AndAnd,
    OrOr,
    Bang,
    Newline,
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    StateRef(String),
    AtIdent(String),
    Ident(String),
}

fn tokenize_program(src: &str) -> Result<Vec<Token>, InteractiveValidationError> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut tokens = Vec::new();
    let mut nesting = 0usize;

    let push = |tokens: &mut Vec<Token>, tok: Token| -> Result<(), InteractiveValidationError> {
        if tokens.len() >= AST_NODES_LIMIT * 8 {
            return Err(err("resource_limit", "", "token_limit"));
        }
        tokens.push(tok);
        Ok(())
    };

    while i < len {
        let b = bytes[i];
        match b {
            b' ' | b'\t' | b'\r' => {
                i += 1;
            }
            b'\n' => {
                if nesting == 0 {
                    push(&mut tokens, Token::Newline)?;
                }
                i += 1;
            }
            b'/' if i + 1 < len && bytes[i + 1] == b'/' => {
                i += 2;
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'(' => {
                nesting += 1;
                if nesting > AST_DEPTH_LIMIT {
                    return Err(err("resource_limit", "", "ast_depth"));
                }
                push(&mut tokens, Token::LParen)?;
                i += 1;
            }
            b')' => {
                if nesting == 0 {
                    return Err(err("invalid_program", "", "unmatched_rparen"));
                }
                nesting -= 1;
                push(&mut tokens, Token::RParen)?;
                i += 1;
            }
            b'[' => {
                nesting += 1;
                if nesting > AST_DEPTH_LIMIT {
                    return Err(err("resource_limit", "", "ast_depth"));
                }
                push(&mut tokens, Token::LBracket)?;
                i += 1;
            }
            b']' => {
                if nesting == 0 {
                    return Err(err("invalid_program", "", "unmatched_rbracket"));
                }
                nesting -= 1;
                push(&mut tokens, Token::RBracket)?;
                i += 1;
            }
            b'{' => {
                nesting += 1;
                if nesting > AST_DEPTH_LIMIT {
                    return Err(err("resource_limit", "", "ast_depth"));
                }
                push(&mut tokens, Token::LBrace)?;
                i += 1;
            }
            b'}' => {
                if nesting == 0 {
                    return Err(err("invalid_program", "", "unmatched_rbrace"));
                }
                nesting -= 1;
                push(&mut tokens, Token::RBrace)?;
                i += 1;
            }
            b',' => {
                push(&mut tokens, Token::Comma)?;
                i += 1;
            }
            b':' => {
                push(&mut tokens, Token::Colon)?;
                i += 1;
            }
            b'.' => {
                push(&mut tokens, Token::Dot)?;
                i += 1;
            }
            b'?' => {
                push(&mut tokens, Token::Question)?;
                i += 1;
            }
            b'+' => {
                push(&mut tokens, Token::Plus)?;
                i += 1;
            }
            b'-' => {
                push(&mut tokens, Token::Minus)?;
                i += 1;
            }
            b'*' => {
                push(&mut tokens, Token::Star)?;
                i += 1;
            }
            b'/' => {
                push(&mut tokens, Token::Slash)?;
                i += 1;
            }
            b'%' => {
                push(&mut tokens, Token::Percent)?;
                i += 1;
            }
            b'=' => {
                if i + 1 < len && bytes[i + 1] == b'=' {
                    push(&mut tokens, Token::EqEq)?;
                    i += 2;
                } else {
                    push(&mut tokens, Token::Eq)?;
                    i += 1;
                }
            }
            b'!' => {
                if i + 1 < len && bytes[i + 1] == b'=' {
                    push(&mut tokens, Token::NotEq)?;
                    i += 2;
                } else {
                    push(&mut tokens, Token::Bang)?;
                    i += 1;
                }
            }
            b'<' => {
                if i + 1 < len && bytes[i + 1] == b'=' {
                    push(&mut tokens, Token::LtEq)?;
                    i += 2;
                } else {
                    push(&mut tokens, Token::Lt)?;
                    i += 1;
                }
            }
            b'>' => {
                if i + 1 < len && bytes[i + 1] == b'=' {
                    push(&mut tokens, Token::GtEq)?;
                    i += 2;
                } else {
                    push(&mut tokens, Token::Gt)?;
                    i += 1;
                }
            }
            b'&' if i + 1 < len && bytes[i + 1] == b'&' => {
                push(&mut tokens, Token::AndAnd)?;
                i += 2;
            }
            b'|' if i + 1 < len && bytes[i + 1] == b'|' => {
                push(&mut tokens, Token::OrOr)?;
                i += 2;
            }
            b'"' | b'\'' => {
                let quote = b;
                i += 1;
                let mut out = String::new();
                let mut closed = false;
                while i < len {
                    let ch_byte = bytes[i];
                    if ch_byte == quote {
                        i += 1;
                        closed = true;
                        break;
                    }
                    if ch_byte == b'\\' {
                        i += 1;
                        if i >= len {
                            return Err(err("incomplete_program", "", "unterminated_escape"));
                        }
                        match bytes[i] {
                            b'"' => {
                                out.push('"');
                                i += 1;
                            }
                            b'\'' => {
                                out.push('\'');
                                i += 1;
                            }
                            b'\\' => {
                                out.push('\\');
                                i += 1;
                            }
                            b'/' => {
                                out.push('/');
                                i += 1;
                            }
                            b'n' => {
                                out.push('\n');
                                i += 1;
                            }
                            b'r' => {
                                out.push('\r');
                                i += 1;
                            }
                            b't' => {
                                out.push('\t');
                                i += 1;
                            }
                            b'b' => {
                                out.push('\u{0008}');
                                i += 1;
                            }
                            b'f' => {
                                out.push('\u{000c}');
                                i += 1;
                            }
                            b'u' => {
                                if i + 5 > len {
                                    return Err(err("invalid_program", "", "bad_unicode_escape"));
                                }
                                let hex = &src[i + 1..i + 5];
                                let code = u16::from_str_radix(hex, 16).map_err(|_| {
                                    err("invalid_program", "", "bad_unicode_escape")
                                })?;
                                let ch = char::from_u32(u32::from(code)).ok_or_else(|| {
                                    err("invalid_program", "", "bad_unicode_escape")
                                })?;
                                out.push(ch);
                                i += 5;
                            }
                            _ => return Err(err("invalid_program", "", "invalid_escape")),
                        }
                    } else {
                        let ch = src[i..].chars().next().unwrap();
                        out.push(ch);
                        i += ch.len_utf8();
                    }
                    if out.chars().count() > TEXT_CHARS_LIMIT {
                        return Err(err("resource_limit", "", "string_too_long"));
                    }
                }
                if !closed {
                    return Err(err("incomplete_program", "", "unterminated_string"));
                }
                push(&mut tokens, Token::Str(out))?;
            }
            b'0'..=b'9' => {
                let start = i;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i < len && bytes[i] == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit() {
                    i += 1;
                    while i < len && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if i < len && matches!(bytes[i], b'e' | b'E') {
                    i += 1;
                    if i < len && matches!(bytes[i], b'+' | b'-') {
                        i += 1;
                    }
                    let exp_start = i;
                    while i < len && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == exp_start {
                        return Err(err("invalid_program", "", "invalid_number"));
                    }
                }
                let raw = &src[start..i];
                let num: f64 = raw
                    .parse()
                    .map_err(|_| err("invalid_program", "", "invalid_number"))?;
                if !num.is_finite() {
                    return Err(err("non_finite_value", "", raw));
                }
                push(&mut tokens, Token::Num(num))?;
            }
            b'$' => {
                let start = i;
                i += 1;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let name = &src[start..i];
                if name.len() < 2 {
                    return Err(err("invalid_program", "", "invalid_state_ref"));
                }
                if is_forbidden_key(&name[1..]) {
                    return Err(err("reserved_key", name, ""));
                }
                push(&mut tokens, Token::StateRef(name.to_owned()))?;
            }
            b'@' => {
                i += 1;
                let start = i;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let name = &src[start..i];
                if name.is_empty() {
                    return Err(err("invalid_program", "", "empty_function_name"));
                }
                if !is_function(name) && !is_action(name) {
                    return Err(err("unsupported_node", "", name));
                }
                push(&mut tokens, Token::AtIdent(name.to_owned()))?;
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let start = i;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let ident = &src[start..i];
                if is_forbidden_key(ident) {
                    return Err(err("reserved_key", ident, ""));
                }
                match ident {
                    "true" => push(&mut tokens, Token::Bool(true))?,
                    "false" => push(&mut tokens, Token::Bool(false))?,
                    "null" => push(&mut tokens, Token::Null)?,
                    _ => push(&mut tokens, Token::Ident(ident.to_owned()))?,
                }
            }
            _ => return Err(err("invalid_program", "", "unexpected_character")),
        }
    }

    if nesting != 0 {
        return Err(err("incomplete_program", "", "unclosed_delimiter"));
    }
    Ok(tokens)
}

#[derive(Debug, Clone)]
enum Expr {
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    Arr(Vec<Expr>),
    Obj(Vec<(String, Expr)>),
    Ref(String),
    StateRef(String),
    Comp {
        name: String,
        args: Vec<Expr>,
    },
    FnCall {
        name: String,
        args: Vec<Expr>,
    },
    BinOp {
        op: &'static str,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    UnaryOp {
        op: &'static str,
        operand: Box<Expr>,
    },
    Ternary {
        cond: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Box<Expr>,
    },
    Member {
        obj: Box<Expr>,
        field: String,
    },
    Index {
        obj: Box<Expr>,
        index: Box<Expr>,
    },
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Self {
            tokens,
            pos: 0,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let t = self.tokens.get(self.pos);
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn enter(&mut self) -> Result<(), InteractiveValidationError> {
        self.depth += 1;
        if self.depth > AST_DEPTH_LIMIT {
            return Err(err("resource_limit", "", "ast_depth"));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_expr(&mut self) -> Result<Expr, InteractiveValidationError> {
        self.enter()?;
        let res = self.parse_ternary();
        self.leave();
        res
    }

    fn parse_ternary(&mut self) -> Result<Expr, InteractiveValidationError> {
        let cond = self.parse_or()?;
        if matches!(self.peek(), Some(Token::Question)) {
            self.next();
            let then_branch = self.parse_expr()?;
            if !matches!(self.next(), Some(Token::Colon)) {
                return Err(err("invalid_program", "", "expected_colon_in_ternary"));
            }
            let else_branch = self.parse_expr()?;
            return Ok(Expr::Ternary {
                cond: Box::new(cond),
                then_branch: Box::new(then_branch),
                else_branch: Box::new(else_branch),
            });
        }
        Ok(cond)
    }

    fn parse_or(&mut self) -> Result<Expr, InteractiveValidationError> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(Token::OrOr)) {
            self.next();
            let right = self.parse_and()?;
            left = Expr::BinOp {
                op: "||",
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, InteractiveValidationError> {
        let mut left = self.parse_equality()?;
        while matches!(self.peek(), Some(Token::AndAnd)) {
            self.next();
            let right = self.parse_equality()?;
            left = Expr::BinOp {
                op: "&&",
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<Expr, InteractiveValidationError> {
        let mut left = self.parse_relational()?;
        loop {
            let op = match self.peek() {
                Some(Token::EqEq) => "==",
                Some(Token::NotEq) => "!=",
                _ => break,
            };
            self.next();
            let right = self.parse_relational()?;
            left = Expr::BinOp {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_relational(&mut self) -> Result<Expr, InteractiveValidationError> {
        let mut left = self.parse_additive()?;
        loop {
            let op = match self.peek() {
                Some(Token::Lt) => "<",
                Some(Token::LtEq) => "<=",
                Some(Token::Gt) => ">",
                Some(Token::GtEq) => ">=",
                _ => break,
            };
            self.next();
            let right = self.parse_additive()?;
            left = Expr::BinOp {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<Expr, InteractiveValidationError> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = match self.peek() {
                Some(Token::Plus) => "+",
                Some(Token::Minus) => "-",
                _ => break,
            };
            self.next();
            let right = self.parse_multiplicative()?;
            left = Expr::BinOp {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr, InteractiveValidationError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Some(Token::Star) => "*",
                Some(Token::Slash) => "/",
                Some(Token::Percent) => "%",
                _ => break,
            };
            self.next();
            let right = self.parse_unary()?;
            left = Expr::BinOp {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, InteractiveValidationError> {
        match self.peek() {
            Some(Token::Bang) => {
                self.next();
                let operand = self.parse_unary()?;
                Ok(Expr::UnaryOp {
                    op: "!",
                    operand: Box::new(operand),
                })
            }
            Some(Token::Minus) => {
                self.next();
                let operand = self.parse_unary()?;
                if let Expr::Num(n) = operand {
                    return Ok(Expr::Num(-n));
                }
                Ok(Expr::UnaryOp {
                    op: "-",
                    operand: Box::new(operand),
                })
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, InteractiveValidationError> {
        let mut expr = self.parse_primary()?;
        loop {
            match self.peek() {
                Some(Token::Dot) => {
                    self.next();
                    let field = match self.next() {
                        Some(Token::Ident(s)) => s.clone(),
                        _ => return Err(err("invalid_program", "", "expected_member_name")),
                    };
                    if is_forbidden_key(&field) {
                        return Err(err("reserved_key", &field, ""));
                    }
                    expr = Expr::Member {
                        obj: Box::new(expr),
                        field,
                    };
                }
                Some(Token::LBracket) => {
                    self.next();
                    let index = self.parse_expr()?;
                    if !matches!(self.next(), Some(Token::RBracket)) {
                        return Err(err("invalid_program", "", "expected_rbracket"));
                    }
                    expr = Expr::Index {
                        obj: Box::new(expr),
                        index: Box::new(index),
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_arg_list(&mut self) -> Result<Vec<Expr>, InteractiveValidationError> {
        if !matches!(self.next(), Some(Token::LParen)) {
            return Err(err("invalid_program", "", "expected_lparen"));
        }
        let mut args = Vec::new();
        if matches!(self.peek(), Some(Token::RParen)) {
            self.next();
            return Ok(args);
        }
        loop {
            args.push(self.parse_expr()?);
            if args.len() > COLLECTION_ITEMS_LIMIT {
                return Err(err("resource_limit", "", "too_many_args"));
            }
            match self.peek() {
                Some(Token::Comma) => {
                    self.next();
                    if matches!(self.peek(), Some(Token::RParen)) {
                        self.next();
                        break;
                    }
                }
                Some(Token::RParen) => {
                    self.next();
                    break;
                }
                _ => return Err(err("invalid_program", "", "expected_comma_or_rparen")),
            }
        }
        Ok(args)
    }

    fn parse_primary(&mut self) -> Result<Expr, InteractiveValidationError> {
        match self.next().cloned() {
            Some(Token::Str(s)) => Ok(Expr::Str(s)),
            Some(Token::Num(n)) => Ok(Expr::Num(n)),
            Some(Token::Bool(b)) => Ok(Expr::Bool(b)),
            Some(Token::Null) => Ok(Expr::Null),
            Some(Token::StateRef(s)) => Ok(Expr::StateRef(s)),
            Some(Token::AtIdent(name)) => {
                let args = self.parse_arg_list()?;
                Ok(Expr::FnCall { name, args })
            }
            Some(Token::Ident(name)) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    if !is_component(&name) {
                        return Err(err("unsupported_node", "", &name));
                    }
                    let args = self.parse_arg_list()?;
                    Ok(Expr::Comp { name, args })
                } else {
                    if is_reserved_name(&name) {
                        return Err(err("unsupported_node", "", &name));
                    }
                    Ok(Expr::Ref(name))
                }
            }
            Some(Token::LParen) => {
                let inner = self.parse_expr()?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err(err("invalid_program", "", "expected_rparen"));
                }
                Ok(inner)
            }
            Some(Token::LBracket) => {
                let mut els = Vec::new();
                if matches!(self.peek(), Some(Token::RBracket)) {
                    self.next();
                    return Ok(Expr::Arr(els));
                }
                loop {
                    els.push(self.parse_expr()?);
                    if els.len() > COLLECTION_ITEMS_LIMIT {
                        return Err(err("resource_limit", "", "array_limit"));
                    }
                    match self.peek() {
                        Some(Token::Comma) => {
                            self.next();
                            if matches!(self.peek(), Some(Token::RBracket)) {
                                self.next();
                                break;
                            }
                        }
                        Some(Token::RBracket) => {
                            self.next();
                            break;
                        }
                        _ => return Err(err("invalid_program", "", "expected_comma_or_rbracket")),
                    }
                }
                Ok(Expr::Arr(els))
            }
            Some(Token::LBrace) => {
                let mut entries = Vec::new();
                if matches!(self.peek(), Some(Token::RBrace)) {
                    self.next();
                    return Ok(Expr::Obj(entries));
                }
                loop {
                    let key = match self.next().cloned() {
                        Some(Token::Ident(k)) | Some(Token::Str(k)) => k,
                        _ => return Err(err("invalid_program", "", "expected_object_key")),
                    };
                    if !matches!(self.next(), Some(Token::Colon)) {
                        return Err(err("invalid_program", "", "expected_colon_in_object"));
                    }
                    let val = self.parse_expr()?;
                    entries.push((key, val));
                    if entries.len() > COLLECTION_ITEMS_LIMIT {
                        return Err(err("resource_limit", "", "object_limit"));
                    }
                    match self.peek() {
                        Some(Token::Comma) => {
                            self.next();
                            if matches!(self.peek(), Some(Token::RBrace)) {
                                self.next();
                                break;
                            }
                        }
                        Some(Token::RBrace) => {
                            self.next();
                            break;
                        }
                        _ => return Err(err("invalid_program", "", "expected_comma_or_rbrace")),
                    }
                }
                Ok(Expr::Obj(entries))
            }
            _ => Err(err("invalid_program", "", "unexpected_token")),
        }
    }
}

// ---------------------------------------------------------------------------
// Compilation & Policy Inspection
// ---------------------------------------------------------------------------

struct CompiledProgram {
    declarations: HashMap<String, Expr>,
    declaration_order: Vec<String>,
    defaults: Map<String, Value>,
    bindings: Map<String, Value>,
}

fn compile_program(
    program: &str,
    bindings: &Map<String, Value>,
) -> Result<CompiledProgram, InteractiveValidationError> {
    if program.trim().is_empty() || program.len() > PROGRAM_BYTES_LIMIT {
        return Err(err("resource_limit", "program", ""));
    }
    let tokens = tokenize_program(program)?;

    // Split top-level statements by Token::Newline.
    let mut raw_stmts: Vec<&[Token]> = Vec::new();
    let mut start = 0usize;
    for (idx, tok) in tokens.iter().enumerate() {
        if matches!(tok, Token::Newline) {
            if idx > start {
                raw_stmts.push(&tokens[start..idx]);
            }
            start = idx + 1;
        }
    }
    if start < tokens.len() {
        raw_stmts.push(&tokens[start..]);
    }
    if raw_stmts.is_empty() || raw_stmts.len() > AST_NODES_LIMIT {
        return Err(err("invalid_program", "", "statement_count"));
    }

    let mut declarations: HashMap<String, Expr> = HashMap::new();
    let mut declaration_order: Vec<String> = Vec::new();
    let mut defaults: Map<String, Value> = Map::new();

    for stmt in raw_stmts {
        if stmt.len() < 3 || !matches!(stmt[1], Token::Eq) {
            return Err(err("invalid_program", "", "expected_assignment"));
        }
        let id = match &stmt[0] {
            Token::Ident(s) => s.clone(),
            Token::StateRef(s) => s.clone(),
            _ => return Err(err("invalid_program", "", "invalid_statement_lhs")),
        };
        if declarations.contains_key(&id) || is_reserved_name(&id) || is_forbidden_key(&id) {
            return Err(err("reserved_declaration", &id, ""));
        }
        let mut parser = Parser::new(&stmt[2..]);
        let ast = parser.parse_expr()?;
        if parser.pos != stmt[2..].len() {
            return Err(err("invalid_program", &id, "trailing_tokens"));
        }
        if let Some(stripped) = id.strip_prefix('$') {
            if !is_state_key(&id)
                || GOVERNANCE_STATE.contains(&stripped.to_ascii_lowercase().as_str())
            {
                return Err(err("invalid_state_declaration", &id, ""));
            }
            let default_val = match &ast {
                Expr::Str(s) => Value::String(s.clone()),
                Expr::Num(n) => f64_to_json(*n)?,
                Expr::Bool(b) => Value::Bool(*b),
                _ => return Err(err("invalid_state_declaration", &id, "")),
            };
            defaults.insert(id.clone(), default_val);
        }
        declarations.insert(id.clone(), ast);
        declaration_order.push(id);
    }

    if !declarations.contains_key("root") || defaults.len() > STATE_FIELDS_LIMIT {
        return Err(err("invalid_program", "", "missing_root_or_state_limit"));
    }

    // Policy AST walk.
    let mut nodes = 0usize;
    let mut refs: HashMap<String, Vec<String>> = HashMap::new();

    #[allow(clippy::too_many_arguments)]
    fn visit_policy(
        node: &Expr,
        depth: usize,
        stmt_id: &str,
        in_action: bool,
        declarations: &HashMap<String, Expr>,
        defaults: &Map<String, Value>,
        bindings: &Map<String, Value>,
        nodes: &mut usize,
        refs: &mut HashMap<String, Vec<String>>,
    ) -> Result<(), InteractiveValidationError> {
        *nodes += 1;
        if *nodes > AST_NODES_LIMIT || depth > AST_DEPTH_LIMIT {
            return Err(err("resource_limit", stmt_id, "ast_limit"));
        }
        if in_action {
            let Expr::FnCall { name, args } = node else {
                return Err(err("unsupported_action", stmt_id, ""));
            };
            if !is_action(name) {
                return Err(err("unsupported_action", stmt_id, name));
            }
            match name.as_str() {
                "Action" => {
                    if args.len() != 1 {
                        return Err(err("unsupported_action", stmt_id, "Action"));
                    }
                    let Expr::Arr(els) = &args[0] else {
                        return Err(err("unsupported_action", stmt_id, "Action"));
                    };
                    if els.len() > LOCAL_ACTION_STEPS_LIMIT {
                        return Err(err("unsupported_action", stmt_id, "Action"));
                    }
                    for step in els {
                        visit_policy(
                            step,
                            depth + 1,
                            stmt_id,
                            true,
                            declarations,
                            defaults,
                            bindings,
                            nodes,
                            refs,
                        )?;
                    }
                }
                "Set" => {
                    if args.len() != 2 {
                        return Err(err("unsupported_action", stmt_id, "Set"));
                    }
                    let Expr::StateRef(target) = &args[0] else {
                        return Err(err("invalid_state", stmt_id, ""));
                    };
                    if !defaults.contains_key(target) {
                        return Err(err("invalid_state", target, ""));
                    }
                    visit_policy(
                        &args[1],
                        depth + 1,
                        stmt_id,
                        false,
                        declarations,
                        defaults,
                        bindings,
                        nodes,
                        refs,
                    )?;
                }
                "Reset" => {
                    if args.is_empty() {
                        return Err(err("unsupported_action", stmt_id, "Reset"));
                    }
                    for arg in args {
                        let Expr::StateRef(target) = arg else {
                            return Err(err("invalid_state", stmt_id, ""));
                        };
                        if !defaults.contains_key(target) {
                            return Err(err("invalid_state", target, ""));
                        }
                    }
                }
                _ => return Err(err("unsupported_action", stmt_id, name)),
            }
            return Ok(());
        }

        match node {
            Expr::Str(s) => {
                if s.chars().count() > TEXT_CHARS_LIMIT {
                    return Err(err("resource_limit", stmt_id, "string_limit"));
                }
            }
            Expr::Num(n) => {
                if !n.is_finite() {
                    return Err(err("non_finite_value", stmt_id, ""));
                }
            }
            Expr::Bool(_) | Expr::Null => {}
            Expr::Arr(els) => {
                if els.len() > COLLECTION_ITEMS_LIMIT {
                    return Err(err("resource_limit", stmt_id, "array_limit"));
                }
                for el in els {
                    visit_policy(
                        el,
                        depth + 1,
                        stmt_id,
                        false,
                        declarations,
                        defaults,
                        bindings,
                        nodes,
                        refs,
                    )?;
                }
            }
            Expr::Obj(entries) => {
                if entries.len() > COLLECTION_ITEMS_LIMIT {
                    return Err(err("invalid_json", stmt_id, ""));
                }
                let mut seen = HashSet::new();
                for (k, v) in entries {
                    if !seen.insert(k) {
                        return Err(err("invalid_json", stmt_id, k));
                    }
                    if is_forbidden_key(k) || k == "__reactive" {
                        return Err(err("reserved_key", k, ""));
                    }
                    if k == "k" {
                        match v {
                            Expr::Str(s) if !AST_KINDS.contains(&s.as_str()) => {}
                            _ => return Err(err("reserved_key", k, "")),
                        }
                    }
                    if k == "type" {
                        match v {
                            Expr::Str(s) if s != "element" => {}
                            _ => return Err(err("reserved_key", k, "")),
                        }
                    }
                    visit_policy(
                        v,
                        depth + 1,
                        stmt_id,
                        false,
                        declarations,
                        defaults,
                        bindings,
                        nodes,
                        refs,
                    )?;
                }
            }
            Expr::Ref(n) => {
                if !declarations.contains_key(n) || n.starts_with('$') {
                    return Err(err("invalid_reference", n, ""));
                }
                refs.entry(stmt_id.to_owned()).or_default().push(n.clone());
            }
            Expr::StateRef(n) => {
                if !defaults.contains_key(n) {
                    return Err(err("invalid_state", n, ""));
                }
            }
            Expr::BinOp { left, right, .. } => {
                visit_policy(
                    left,
                    depth + 1,
                    stmt_id,
                    false,
                    declarations,
                    defaults,
                    bindings,
                    nodes,
                    refs,
                )?;
                visit_policy(
                    right,
                    depth + 1,
                    stmt_id,
                    false,
                    declarations,
                    defaults,
                    bindings,
                    nodes,
                    refs,
                )?;
            }
            Expr::UnaryOp { operand, .. } => {
                visit_policy(
                    operand,
                    depth + 1,
                    stmt_id,
                    false,
                    declarations,
                    defaults,
                    bindings,
                    nodes,
                    refs,
                )?;
            }
            Expr::Ternary {
                cond,
                then_branch,
                else_branch,
            } => {
                for child in [cond, then_branch, else_branch] {
                    visit_policy(
                        child,
                        depth + 1,
                        stmt_id,
                        false,
                        declarations,
                        defaults,
                        bindings,
                        nodes,
                        refs,
                    )?;
                }
            }
            Expr::Member { obj, field } => {
                if is_forbidden_key(field) {
                    return Err(err("reserved_key", field, ""));
                }
                visit_policy(
                    obj,
                    depth + 1,
                    stmt_id,
                    false,
                    declarations,
                    defaults,
                    bindings,
                    nodes,
                    refs,
                )?;
            }
            Expr::Index { obj, index } => {
                match index.as_ref() {
                    Expr::Str(s) if !is_forbidden_key(s) => {}
                    Expr::Num(n)
                        if n.is_finite()
                            && n.fract() == 0.0
                            && *n >= 0.0
                            && (*n as usize) < COLLECTION_ITEMS_LIMIT => {}
                    _ => return Err(err("unsupported_index", stmt_id, "")),
                }
                visit_policy(
                    obj,
                    depth + 1,
                    stmt_id,
                    false,
                    declarations,
                    defaults,
                    bindings,
                    nodes,
                    refs,
                )?;
                visit_policy(
                    index,
                    depth + 1,
                    stmt_id,
                    false,
                    declarations,
                    defaults,
                    bindings,
                    nodes,
                    refs,
                )?;
            }
            Expr::FnCall { name, args } => {
                if !is_function(name) {
                    return Err(err("unsupported_node", stmt_id, name));
                }
                if name == "Data" {
                    if args.len() != 1 {
                        return Err(err("invalid_binding", stmt_id, "Data"));
                    }
                    let Expr::Str(bid) = &args[0] else {
                        return Err(err("invalid_binding", stmt_id, "Data"));
                    };
                    if !bindings.contains_key(bid) {
                        return Err(err("invalid_binding", bid, ""));
                    }
                }
                for arg in args {
                    visit_policy(
                        arg,
                        depth + 1,
                        stmt_id,
                        false,
                        declarations,
                        defaults,
                        bindings,
                        nodes,
                        refs,
                    )?;
                }
            }
            Expr::Comp { name, args } => {
                if !is_component(name) {
                    return Err(err("unsupported_node", stmt_id, name));
                }
                if name == "SourceReference" {
                    match args.first() {
                        Some(Expr::Str(bid)) if bindings.contains_key(bid) => {}
                        _ => return Err(err("invalid_binding", stmt_id, "SourceReference")),
                    }
                }
                if matches!(
                    name.as_str(),
                    "Input" | "NumberInput" | "Select" | "Checkbox" | "Slider"
                ) && !matches!(args.get(2), Some(Expr::StateRef(_)))
                {
                    return Err(err("invalid_state_binding", stmt_id, name));
                }
                for (idx, arg) in args.iter().enumerate() {
                    let is_btn_action = name == "Button" && idx == 1;
                    visit_policy(
                        arg,
                        depth + 1,
                        stmt_id,
                        is_btn_action,
                        declarations,
                        defaults,
                        bindings,
                        nodes,
                        refs,
                    )?;
                }
            }
        }
        Ok(())
    }

    for id in &declaration_order {
        let ast = &declarations[id];
        visit_policy(
            ast,
            0,
            id,
            false,
            &declarations,
            &defaults,
            bindings,
            &mut nodes,
            &mut refs,
        )?;
    }

    // Cycle check and reference weight check.
    let mut weights: HashMap<String, usize> = HashMap::new();
    let mut active: HashSet<String> = HashSet::new();
    fn check_weight(
        id: &str,
        refs: &HashMap<String, Vec<String>>,
        weights: &mut HashMap<String, usize>,
        active: &mut HashSet<String>,
    ) -> Result<usize, InteractiveValidationError> {
        if active.contains(id) {
            return Err(err("cyclic_reference", id, ""));
        }
        if let Some(&w) = weights.get(id) {
            return Ok(w);
        }
        active.insert(id.to_owned());
        let mut total = 1usize;
        if let Some(children) = refs.get(id) {
            for r in children {
                total += check_weight(r, refs, weights, active)?;
                if total > AST_NODES_LIMIT * 4 {
                    return Err(err("resource_limit", id, "weight"));
                }
            }
        }
        active.remove(id);
        weights.insert(id.to_owned(), total);
        Ok(total)
    }
    for id in &declaration_order {
        check_weight(id, &refs, &mut weights, &mut active)?;
    }

    // Expanded AST node & evaluation cost bound.
    let mut expanded = 0usize;
    let mut comp_count = 0usize;
    let mut eval_cost = 0usize;
    fn expand_check(
        node: &Expr,
        depth: usize,
        declarations: &HashMap<String, Expr>,
        expanded: &mut usize,
        comp_count: &mut usize,
        eval_cost: &mut usize,
    ) -> Result<(), InteractiveValidationError> {
        *expanded += 1;
        if *expanded > AST_NODES_LIMIT * 4 || depth > AST_DEPTH_LIMIT {
            return Err(err("resource_limit", "", "expanded_ast"));
        }
        if let Expr::Ref(name) = node {
            return expand_check(
                &declarations[name],
                depth + 1,
                declarations,
                expanded,
                comp_count,
                eval_cost,
            );
        }
        if let Expr::Comp { .. } = node {
            *comp_count += 1;
            if *comp_count > EXPANDED_NODES_LIMIT {
                return Err(err("resource_limit", "", "expanded_nodes"));
            }
        }
        if let Expr::FnCall { name, .. } = node
            && is_function(name)
        {
            *eval_cost += COLLECTION_ITEMS_LIMIT;
        }
        *eval_cost += 1;
        if *eval_cost > EVALUATION_STEPS_LIMIT {
            return Err(err("resource_limit", "", "evaluation_steps"));
        }
        match node {
            Expr::Comp { args, .. } | Expr::FnCall { args, .. } | Expr::Arr(args) => {
                for a in args {
                    expand_check(a, depth + 1, declarations, expanded, comp_count, eval_cost)?;
                }
            }
            Expr::Obj(entries) => {
                for (_, v) in entries {
                    expand_check(v, depth + 1, declarations, expanded, comp_count, eval_cost)?;
                }
            }
            Expr::BinOp { left, right, .. } => {
                expand_check(
                    left,
                    depth + 1,
                    declarations,
                    expanded,
                    comp_count,
                    eval_cost,
                )?;
                expand_check(
                    right,
                    depth + 1,
                    declarations,
                    expanded,
                    comp_count,
                    eval_cost,
                )?;
            }
            Expr::UnaryOp { operand, .. } => {
                expand_check(
                    operand,
                    depth + 1,
                    declarations,
                    expanded,
                    comp_count,
                    eval_cost,
                )?;
            }
            Expr::Ternary {
                cond,
                then_branch,
                else_branch,
            } => {
                for c in [cond, then_branch, else_branch] {
                    expand_check(c, depth + 1, declarations, expanded, comp_count, eval_cost)?;
                }
            }
            Expr::Member { obj, .. } => {
                expand_check(
                    obj,
                    depth + 1,
                    declarations,
                    expanded,
                    comp_count,
                    eval_cost,
                )?;
            }
            Expr::Index { obj, index } => {
                expand_check(
                    obj,
                    depth + 1,
                    declarations,
                    expanded,
                    comp_count,
                    eval_cost,
                )?;
                expand_check(
                    index,
                    depth + 1,
                    declarations,
                    expanded,
                    comp_count,
                    eval_cost,
                )?;
            }
            _ => {}
        }
        Ok(())
    }
    for id in &declaration_order {
        expand_check(
            &declarations[id],
            0,
            &declarations,
            &mut expanded,
            &mut comp_count,
            &mut eval_cost,
        )?;
    }

    Ok(CompiledProgram {
        declarations,
        declaration_order,
        defaults,
        bindings: bindings.clone(),
    })
}

// ---------------------------------------------------------------------------
// Bounded Pure Evaluator & Component Validator
// ---------------------------------------------------------------------------

struct Evaluator<'a> {
    compiled: &'a CompiledProgram,
    values: &'a Map<String, Value>,
    budget: isize,
    schema: Map<String, Value>,
    component_count: usize,
    seen_ids: HashSet<String>,
}

impl<'a> Evaluator<'a> {
    fn new(compiled: &'a CompiledProgram, values: &'a Map<String, Value>) -> Self {
        let mut schema = Map::new();
        for (k, v) in &compiled.defaults {
            let ty = match v {
                Value::String(_) => "string",
                Value::Number(_) => "number",
                Value::Bool(_) => "boolean",
                _ => "unknown",
            };
            schema.insert(k.clone(), json!({ "type": ty }));
        }
        Self {
            compiled,
            values,
            budget: EVALUATION_STEPS_LIMIT as isize,
            schema,
            component_count: 0,
            seen_ids: HashSet::new(),
        }
    }

    fn consume_step(&mut self, cost: isize) -> Result<(), InteractiveValidationError> {
        self.budget -= cost;
        if self.budget < 0 {
            return Err(err("resource_limit", "", "evaluation_steps"));
        }
        Ok(())
    }

    fn eval_expr(
        &mut self,
        expr: &Expr,
        depth: usize,
    ) -> Result<Value, InteractiveValidationError> {
        self.consume_step(1)?;
        if depth > AST_DEPTH_LIMIT {
            return Err(err("resource_limit", "", "eval_depth"));
        }
        match expr {
            Expr::Str(s) => Ok(Value::String(s.clone())),
            Expr::Num(n) => f64_to_json(*n),
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Null => Ok(Value::Null),
            Expr::StateRef(k) => self
                .values
                .get(k)
                .cloned()
                .ok_or_else(|| err("invalid_state", k, "")),
            Expr::Ref(name) => {
                let target = self
                    .compiled
                    .declarations
                    .get(name)
                    .ok_or_else(|| err("invalid_reference", name, ""))?;
                self.eval_expr(target, depth + 1)
            }
            Expr::Arr(els) => {
                let mut out = Vec::with_capacity(els.len());
                for el in els {
                    out.push(self.eval_expr(el, depth + 1)?);
                }
                Ok(Value::Array(out))
            }
            Expr::Obj(entries) => {
                let mut map = Map::new();
                for (k, v) in entries {
                    map.insert(k.clone(), self.eval_expr(v, depth + 1)?);
                }
                Ok(Value::Object(map))
            }
            Expr::UnaryOp { op, operand } => {
                let val = self.eval_expr(operand, depth + 1)?;
                match *op {
                    "!" => {
                        let b = val
                            .as_bool()
                            .ok_or_else(|| err("invalid_condition", "", "!"))?;
                        Ok(Value::Bool(!b))
                    }
                    "-" => {
                        let n = json_number_f64(&val)?;
                        f64_to_json(-n)
                    }
                    _ => Err(err("unsupported_node", "", op)),
                }
            }
            Expr::BinOp { op, left, right } => {
                let lv = self.eval_expr(left, depth + 1)?;
                if *op == "&&" || *op == "||" {
                    let lb = lv
                        .as_bool()
                        .ok_or_else(|| err("invalid_condition", "", op))?;
                    if (*op == "&&" && !lb) || (*op == "||" && lb) {
                        return Ok(Value::Bool(lb));
                    }
                    let rv = self.eval_expr(right, depth + 1)?;
                    let rb = rv
                        .as_bool()
                        .ok_or_else(|| err("invalid_condition", "", op))?;
                    return Ok(Value::Bool(rb));
                }
                let rv = self.eval_expr(right, depth + 1)?;
                match *op {
                    "==" | "!=" => {
                        let same_ty = matches!(
                            (&lv, &rv),
                            (Value::Null, Value::Null)
                                | (Value::Bool(_), Value::Bool(_))
                                | (Value::Number(_), Value::Number(_))
                                | (Value::String(_), Value::String(_))
                        );
                        if !same_ty {
                            return Err(err("invalid_comparison", "", op));
                        }
                        let eq = match (&lv, &rv) {
                            (Value::Number(_), Value::Number(_)) => {
                                json_number_f64(&lv)? == json_number_f64(&rv)?
                            }
                            _ => lv == rv,
                        };
                        Ok(Value::Bool(if *op == "==" { eq } else { !eq }))
                    }
                    "+" => {
                        if let (Some(ls), Some(rs)) = (lv.as_str(), rv.as_str()) {
                            let combined = format!("{ls}{rs}");
                            if combined.chars().count() > TEXT_CHARS_LIMIT {
                                return Err(err("resource_limit", "", "string_concat"));
                            }
                            return Ok(Value::String(combined));
                        }
                        let ln = json_number_f64(&lv)?;
                        let rn = json_number_f64(&rv)?;
                        f64_to_json(ln + rn)
                    }
                    "-" | "*" | "/" | "%" | "<" | "<=" | ">" | ">=" => {
                        let ln = json_number_f64(&lv)?;
                        let rn = json_number_f64(&rv)?;
                        match *op {
                            "-" => f64_to_json(ln - rn),
                            "*" => f64_to_json(ln * rn),
                            "/" => {
                                if rn == 0.0 {
                                    return Err(err("division_by_zero", "", "/"));
                                }
                                f64_to_json(ln / rn)
                            }
                            "%" => {
                                if rn == 0.0 {
                                    return Err(err("division_by_zero", "", "%"));
                                }
                                f64_to_json(ln % rn)
                            }
                            "<" => Ok(Value::Bool(ln < rn)),
                            "<=" => Ok(Value::Bool(ln <= rn)),
                            ">" => Ok(Value::Bool(ln > rn)),
                            ">=" => Ok(Value::Bool(ln >= rn)),
                            _ => unreachable!(),
                        }
                    }
                    _ => Err(err("unsupported_node", "", op)),
                }
            }
            Expr::Ternary {
                cond,
                then_branch,
                else_branch,
            } => {
                let cv = self.eval_expr(cond, depth + 1)?;
                let cb = cv
                    .as_bool()
                    .ok_or_else(|| err("invalid_condition", "", "ternary"))?;
                if cb {
                    self.eval_expr(then_branch, depth + 1)
                } else {
                    self.eval_expr(else_branch, depth + 1)
                }
            }
            Expr::Member { obj, field } => {
                let base = self.eval_expr(obj, depth + 1)?;
                Ok(base
                    .as_object()
                    .and_then(|m| m.get(field))
                    .cloned()
                    .unwrap_or(Value::Null))
            }
            Expr::Index { obj, index } => {
                let base = self.eval_expr(obj, depth + 1)?;
                let idx_val = self.eval_expr(index, depth + 1)?;
                match (&base, &idx_val) {
                    (Value::Array(arr), Value::Number(_)) => {
                        let n = json_number_f64(&idx_val)?;
                        let i = n as usize;
                        Ok(arr.get(i).cloned().unwrap_or(Value::Null))
                    }
                    (Value::Object(map), Value::String(k)) => {
                        Ok(map.get(k).cloned().unwrap_or(Value::Null))
                    }
                    _ => Ok(Value::Null),
                }
            }
            Expr::FnCall { name, args } => self.eval_fn(name, args, depth + 1),
            Expr::Comp { name, args } => self.eval_component(name, args, depth, 0, None),
        }
    }

    fn eval_fn(
        &mut self,
        name: &str,
        args: &[Expr],
        depth: usize,
    ) -> Result<Value, InteractiveValidationError> {
        let mut eval_args = Vec::with_capacity(args.len());
        for a in args {
            eval_args.push(self.eval_expr(a, depth + 1)?);
        }
        let result = match name {
            "Data" => {
                if eval_args.len() != 1 {
                    return Err(err("invalid_binding", "Data", ""));
                }
                let bid = eval_args[0]
                    .as_str()
                    .filter(|s| is_safe_key(s))
                    .ok_or_else(|| err("invalid_binding", "Data", ""))?;
                self.compiled
                    .bindings
                    .get(bid)
                    .cloned()
                    .ok_or_else(|| err("invalid_binding", bid, ""))?
            }
            "RowsWhere" => {
                if eval_args.len() != 4 {
                    return Err(err("evaluation_failed", "RowsWhere", "arity"));
                }
                let rows = eval_args[0]
                    .as_array()
                    .filter(|a| a.len() <= COLLECTION_ITEMS_LIMIT)
                    .ok_or_else(|| err("resource_limit", "RowsWhere", ""))?;
                let field = eval_args[1]
                    .as_str()
                    .filter(|s| is_safe_key(s))
                    .ok_or_else(|| err("evaluation_failed", "RowsWhere", "field"))?;
                let cmp = eval_args[2]
                    .as_str()
                    .ok_or_else(|| err("evaluation_failed", "RowsWhere", "comparison"))?;
                let target = &eval_args[3];
                if !matches!(
                    target,
                    Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null
                ) {
                    return Err(err("evaluation_failed", "RowsWhere", "value"));
                }
                let mut out = Vec::new();
                for row in rows {
                    self.consume_step(1)?;
                    let actual = row
                        .as_object()
                        .and_then(|m| m.get(field))
                        .unwrap_or(&Value::Null);
                    let keep = match cmp {
                        "eq" => actual == target,
                        "ne" => actual != target,
                        "contains" => match (actual.as_str(), target.as_str()) {
                            (Some(a), Some(t)) => a.contains(t),
                            _ => false,
                        },
                        "gt" | "gte" | "lt" | "lte" => match (actual.as_f64(), target.as_f64()) {
                            (Some(a), Some(t)) if a.is_finite() && t.is_finite() => match cmp {
                                "gt" => a > t,
                                "gte" => a >= t,
                                "lt" => a < t,
                                "lte" => a <= t,
                                _ => false,
                            },
                            _ => false,
                        },
                        _ => return Err(err("evaluation_failed", "RowsWhere", cmp)),
                    };
                    if keep {
                        out.push(row.clone());
                    }
                }
                Value::Array(out)
            }
            "Total" => {
                if eval_args.len() != 2 {
                    return Err(err("evaluation_failed", "Total", "arity"));
                }
                let rows = eval_args[0]
                    .as_array()
                    .filter(|a| a.len() <= COLLECTION_ITEMS_LIMIT)
                    .ok_or_else(|| err("resource_limit", "Total", ""))?;
                let field = eval_args[1]
                    .as_str()
                    .filter(|s| is_safe_key(s))
                    .ok_or_else(|| err("evaluation_failed", "Total", "field"))?;
                let mut sum = 0.0f64;
                for row in rows {
                    self.consume_step(1)?;
                    let v = row
                        .as_object()
                        .and_then(|m| m.get(field))
                        .ok_or_else(|| err("non_finite_value", "Total", field))?;
                    let n = json_number_f64(v)?;
                    sum += n;
                    if !sum.is_finite() {
                        return Err(err("non_finite_value", "Total", ""));
                    }
                }
                f64_to_json(sum)?
            }
            "RowCount" => {
                if eval_args.len() != 1 {
                    return Err(err("evaluation_failed", "RowCount", "arity"));
                }
                let rows = eval_args[0]
                    .as_array()
                    .filter(|a| a.len() <= COLLECTION_ITEMS_LIMIT)
                    .ok_or_else(|| err("resource_limit", "RowCount", ""))?;
                json!(rows.len() as u64)
            }
            "GroupTotals" => {
                if eval_args.len() != 3 {
                    return Err(err("evaluation_failed", "GroupTotals", "arity"));
                }
                let rows = eval_args[0]
                    .as_array()
                    .filter(|a| a.len() <= COLLECTION_ITEMS_LIMIT)
                    .ok_or_else(|| err("resource_limit", "GroupTotals", ""))?;
                let group_field = eval_args[1]
                    .as_str()
                    .filter(|s| is_safe_key(s))
                    .ok_or_else(|| err("evaluation_failed", "GroupTotals", "groupField"))?;
                let value_field = eval_args[2]
                    .as_str()
                    .filter(|s| is_safe_key(s))
                    .ok_or_else(|| err("evaluation_failed", "GroupTotals", "valueField"))?;
                let mut order: Vec<String> = Vec::new();
                let mut groups: HashMap<String, (Value, f64)> = HashMap::new();
                for row in rows {
                    self.consume_step(1)?;
                    let g = row
                        .as_object()
                        .and_then(|m| m.get(group_field))
                        .ok_or_else(|| err("invalid_binding", "GroupTotals", group_field))?;
                    if !matches!(g, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
                        return Err(err("invalid_binding", "GroupTotals", group_field));
                    }
                    let v = row
                        .as_object()
                        .and_then(|m| m.get(value_field))
                        .ok_or_else(|| err("non_finite_value", "GroupTotals", value_field))?;
                    let n = json_number_f64(v)?;
                    let id = interactive_canonical_json(g)
                        .map_err(|_| err("invalid_binding", "GroupTotals", ""))?;
                    if let Some((_, sum)) = groups.get_mut(&id) {
                        *sum += n;
                        if !sum.is_finite() {
                            return Err(err("non_finite_value", "GroupTotals", ""));
                        }
                    } else {
                        order.push(id.clone());
                        groups.insert(id, (g.clone(), n));
                    }
                }
                let mut out = Vec::with_capacity(order.len());
                for id in order {
                    let (g, total) = &groups[&id];
                    out.push(json!({ "group": g, "total": f64_to_json(*total)? }));
                }
                Value::Array(out)
            }
            "Decimal" => {
                if eval_args.len() != 2 {
                    return Err(err("evaluation_failed", "Decimal", "arity"));
                }
                let n = json_number_f64(&eval_args[0])?;
                let places_f = json_number_f64(&eval_args[1])?;
                if places_f.fract() != 0.0 || !(0.0..=6.0).contains(&places_f) {
                    return Err(err("evaluation_failed", "Decimal", "places"));
                }
                let places = places_f as usize;
                Value::String(format!("{n:.places$}"))
            }
            _ => return Err(err("unsupported_node", "", name)),
        };
        check_bounded_json(
            &result,
            INPUT_BYTES_LIMIT,
            COLLECTION_ITEMS_LIMIT,
            16,
            TEXT_CHARS_LIMIT,
            Some(&mut self.budget),
        )?;
        Ok(result)
    }

    fn build_action_plan(&self, expr: &Expr) -> Result<Value, InteractiveValidationError> {
        let mut steps = Vec::new();
        fn collect(expr: &Expr, steps: &mut Vec<Value>) -> Result<(), InteractiveValidationError> {
            let Expr::FnCall { name, args } = expr else {
                return Err(err("unsupported_action", "", ""));
            };
            match name.as_str() {
                "Action" => {
                    let [Expr::Arr(els)] = args.as_slice() else {
                        return Err(err("unsupported_action", "", "Action"));
                    };
                    for step in els {
                        collect(step, steps)?;
                    }
                }
                "Set" => {
                    let [Expr::StateRef(target), value_expr] = args.as_slice() else {
                        return Err(err("unsupported_action", "", "Set"));
                    };
                    steps.push(json!({
                        "type": "set",
                        "target": target,
                        "valueAST": expr_to_ast_json(value_expr),
                    }));
                }
                "Reset" => {
                    let mut targets = Vec::new();
                    for a in args {
                        let Expr::StateRef(t) = a else {
                            return Err(err("unsupported_action", "", "Reset"));
                        };
                        targets.push(t.clone());
                    }
                    steps.push(json!({
                        "type": "reset",
                        "targets": targets,
                    }));
                }
                _ => return Err(err("unsupported_action", "", name)),
            }
            if steps.len() > LOCAL_ACTION_STEPS_LIMIT {
                return Err(err("unsupported_action", "", "steps_limit"));
            }
            Ok(())
        }
        collect(expr, &mut steps)?;
        Ok(json!({ "type": "local", "steps": steps }))
    }

    fn eval_child_element(
        &mut self,
        expr: &Expr,
        ast_depth: usize,
        ui_depth: usize,
    ) -> Result<Value, InteractiveValidationError> {
        match expr {
            Expr::Ref(name) => {
                let target = self
                    .compiled
                    .declarations
                    .get(name)
                    .ok_or_else(|| err("invalid_reference", name, ""))?;
                match target {
                    Expr::Comp { name: cname, args } => {
                        self.eval_component(cname, args, ast_depth + 1, ui_depth, Some(name))
                    }
                    _ => self.eval_child_element(target, ast_depth + 1, ui_depth),
                }
            }
            Expr::Comp { name, args } => {
                self.eval_component(name, args, ast_depth + 1, ui_depth, None)
            }
            Expr::Ternary {
                cond,
                then_branch,
                else_branch,
            } => {
                let cv = self.eval_expr(cond, ast_depth + 1)?;
                let cb = cv
                    .as_bool()
                    .ok_or_else(|| err("invalid_condition", "", "ternary"))?;
                if cb {
                    self.eval_child_element(then_branch, ast_depth + 1, ui_depth)
                } else {
                    self.eval_child_element(else_branch, ast_depth + 1, ui_depth)
                }
            }
            _ => Err(err("invalid_component", "", "child_not_element")),
        }
    }

    fn eval_children_array(
        &mut self,
        expr: &Expr,
        ast_depth: usize,
        ui_depth: usize,
    ) -> Result<Vec<Value>, InteractiveValidationError> {
        match expr {
            Expr::Ref(name) => {
                let target = self
                    .compiled
                    .declarations
                    .get(name)
                    .ok_or_else(|| err("invalid_reference", name, ""))?;
                self.eval_children_array(target, ast_depth + 1, ui_depth)
            }
            Expr::Arr(els) => {
                if els.len() > EXPANDED_NODES_LIMIT {
                    return Err(err("resource_limit", "", "children_limit"));
                }
                let mut out = Vec::with_capacity(els.len());
                for el in els {
                    out.push(self.eval_child_element(el, ast_depth + 1, ui_depth)?);
                }
                Ok(out)
            }
            Expr::Ternary {
                cond,
                then_branch,
                else_branch,
            } => {
                let cv = self.eval_expr(cond, ast_depth + 1)?;
                let cb = cv
                    .as_bool()
                    .ok_or_else(|| err("invalid_condition", "", "ternary"))?;
                if cb {
                    self.eval_children_array(then_branch, ast_depth + 1, ui_depth)
                } else {
                    self.eval_children_array(else_branch, ast_depth + 1, ui_depth)
                }
            }
            _ => Err(err("invalid_component_props", "", "children")),
        }
    }

    fn eval_component(
        &mut self,
        name: &str,
        args: &[Expr],
        ast_depth: usize,
        ui_depth: usize,
        stmt_id: Option<&str>,
    ) -> Result<Value, InteractiveValidationError> {
        self.component_count += 1;
        if self.component_count > EXPANDED_NODES_LIMIT || ui_depth > EXPANDED_DEPTH_LIMIT {
            return Err(err("resource_limit", name, "expanded_limit"));
        }
        self.consume_step(1)?;

        let mut props = Map::new();
        let mut state_target: Option<String> = None;

        match name {
            "Col" | "Row" => {
                if args.len() != 1 {
                    return Err(err("invalid_component_props", name, "children"));
                }
                let children = self.eval_children_array(&args[0], ast_depth + 1, ui_depth + 1)?;
                props.insert("children".into(), Value::Array(children));
            }
            "Card" => {
                if args.len() != 2 {
                    return Err(err("invalid_component_props", name, "arity"));
                }
                let title_v = self.eval_expr(&args[0], ast_depth + 1)?;
                let title = title_v
                    .as_str()
                    .filter(|s| is_valid_label(s))
                    .ok_or_else(|| err("invalid_component_props", name, "title"))?;
                let children = self.eval_children_array(&args[1], ast_depth + 1, ui_depth + 1)?;
                props.insert("title".into(), Value::String(title.to_owned()));
                props.insert("children".into(), Value::Array(children));
            }
            "Title" | "Text" | "Caption" => {
                if args.len() != 1 {
                    return Err(err("invalid_component_props", name, "text"));
                }
                let tv = self.eval_expr(&args[0], ast_depth + 1)?;
                let text = tv
                    .as_str()
                    .filter(|s| is_valid_text(s))
                    .ok_or_else(|| err("invalid_component_props", name, "text"))?;
                props.insert("text".into(), Value::String(text.to_owned()));
            }
            "Divider" => {
                if !args.is_empty() {
                    return Err(err("invalid_component_props", name, "arity"));
                }
            }
            "Metric" => {
                if !(2..=3).contains(&args.len()) {
                    return Err(err("invalid_component_props", name, "arity"));
                }
                let lv = self.eval_expr(&args[0], ast_depth + 1)?;
                let label = lv
                    .as_str()
                    .filter(|s| is_valid_label(s))
                    .ok_or_else(|| err("invalid_component_props", name, "label"))?;
                let vv = self.eval_expr(&args[1], ast_depth + 1)?;
                let value = match &vv {
                    Value::String(s) if is_valid_text(s) => Value::String(s.clone()),
                    Value::Number(_) => f64_to_json(json_number_f64(&vv)?)?,
                    _ => return Err(err("invalid_component_props", name, "value")),
                };
                props.insert("label".into(), Value::String(label.to_owned()));
                props.insert("value".into(), value);
                if let Some(unit_expr) = args.get(2) {
                    let uv = self.eval_expr(unit_expr, ast_depth + 1)?;
                    if !uv.is_null() {
                        let unit = uv
                            .as_str()
                            .filter(|s| s.chars().count() <= 32)
                            .ok_or_else(|| err("invalid_component_props", name, "unit"))?;
                        props.insert("unit".into(), Value::String(unit.to_owned()));
                    }
                }
            }
            "Table" => {
                if args.len() != 4 {
                    return Err(err("invalid_component_props", name, "arity"));
                }
                let lv = self.eval_expr(&args[0], ast_depth + 1)?;
                let label = lv
                    .as_str()
                    .filter(|s| is_valid_label(s))
                    .ok_or_else(|| err("invalid_component_props", name, "label"))?;
                let cols_v = self.eval_expr(&args[1], ast_depth + 1)?;
                let cols = cols_v
                    .as_array()
                    .filter(|c| !c.is_empty() && c.len() <= 20)
                    .ok_or_else(|| err("invalid_component_props", name, "columns"))?;
                let mut col_keys = HashSet::new();
                for col in cols {
                    let obj = col
                        .as_object()
                        .filter(|o| o.len() == 2)
                        .ok_or_else(|| err("invalid_component_props", name, "columns"))?;
                    let ck = obj
                        .get("key")
                        .and_then(Value::as_str)
                        .filter(|s| is_safe_key(s))
                        .ok_or_else(|| err("invalid_component_props", name, "columns.key"))?;
                    let _cl = obj
                        .get("label")
                        .and_then(Value::as_str)
                        .filter(|s| is_valid_label(s))
                        .ok_or_else(|| err("invalid_component_props", name, "columns.label"))?;
                    if !col_keys.insert(ck.to_owned()) {
                        return Err(err("invalid_component_props", name, "duplicate_column"));
                    }
                }
                let rows_v = self.eval_expr(&args[2], ast_depth + 1)?;
                check_bounded_json(
                    &rows_v,
                    INPUT_BYTES_LIMIT,
                    COLLECTION_ITEMS_LIMIT,
                    16,
                    TEXT_CHARS_LIMIT,
                    Some(&mut self.budget),
                )?;
                let rows = rows_v
                    .as_array()
                    .filter(|r| r.len() <= COLLECTION_ITEMS_LIMIT)
                    .ok_or_else(|| err("invalid_component_props", name, "rows"))?;
                let rk_v = self.eval_expr(&args[3], ast_depth + 1)?;
                let row_key = rk_v
                    .as_str()
                    .filter(|s| is_safe_key(s))
                    .ok_or_else(|| err("invalid_component_props", name, "rowKey"))?;
                let mut seen_rk = HashSet::new();
                for row in rows {
                    let obj = row
                        .as_object()
                        .ok_or_else(|| err("invalid_component_props", name, "rows"))?;
                    let k_val = obj
                        .get(row_key)
                        .ok_or_else(|| err("invalid_row_key", name, row_key))?;
                    if !matches!(k_val, Value::String(_) | Value::Number(_)) {
                        return Err(err("invalid_row_key", name, row_key));
                    }
                    let canon = interactive_canonical_json(k_val)
                        .map_err(|_| err("invalid_row_key", name, row_key))?;
                    if !seen_rk.insert(canon) {
                        return Err(err("duplicate_row_key", name, row_key));
                    }
                }
                props.insert("label".into(), Value::String(label.to_owned()));
                props.insert("columns".into(), cols_v);
                props.insert("rows".into(), rows_v);
                props.insert("rowKey".into(), Value::String(row_key.to_owned()));
            }
            "Chart" => {
                if args.len() != 5 {
                    return Err(err("invalid_component_props", name, "arity"));
                }
                let lv = self.eval_expr(&args[0], ast_depth + 1)?;
                let label = lv
                    .as_str()
                    .filter(|s| is_valid_label(s))
                    .ok_or_else(|| err("invalid_component_props", name, "label"))?;
                let kv = self.eval_expr(&args[1], ast_depth + 1)?;
                let kind = kv
                    .as_str()
                    .filter(|s| matches!(*s, "bar" | "line"))
                    .ok_or_else(|| err("invalid_component_props", name, "kind"))?;
                let xk_v = self.eval_expr(&args[2], ast_depth + 1)?;
                let x_key = xk_v
                    .as_str()
                    .filter(|s| is_safe_key(s))
                    .ok_or_else(|| err("invalid_component_props", name, "xKey"))?;
                let series_v = self.eval_expr(&args[3], ast_depth + 1)?;
                let series = series_v
                    .as_array()
                    .filter(|s| !s.is_empty() && s.len() <= CHART_SERIES_LIMIT)
                    .ok_or_else(|| err("invalid_component_props", name, "series"))?;
                let mut series_keys = Vec::with_capacity(series.len());
                let mut seen_sk = HashSet::new();
                for s in series {
                    let obj = s
                        .as_object()
                        .filter(|o| o.len() == 2)
                        .ok_or_else(|| err("invalid_component_props", name, "series"))?;
                    let sk = obj
                        .get("key")
                        .and_then(Value::as_str)
                        .filter(|k| is_safe_key(k))
                        .ok_or_else(|| err("invalid_component_props", name, "series.key"))?;
                    let _sl = obj
                        .get("label")
                        .and_then(Value::as_str)
                        .filter(|l| is_valid_label(l))
                        .ok_or_else(|| err("invalid_component_props", name, "series.label"))?;
                    if !seen_sk.insert(sk.to_owned()) {
                        return Err(err("resource_limit", name, "duplicate_series"));
                    }
                    series_keys.push(sk.to_owned());
                }
                let rows_v = self.eval_expr(&args[4], ast_depth + 1)?;
                check_bounded_json(
                    &rows_v,
                    INPUT_BYTES_LIMIT,
                    COLLECTION_ITEMS_LIMIT,
                    16,
                    TEXT_CHARS_LIMIT,
                    Some(&mut self.budget),
                )?;
                let rows = rows_v
                    .as_array()
                    .filter(|r| r.len() <= CHART_POINTS_LIMIT)
                    .ok_or_else(|| err("invalid_component_props", name, "rows"))?;
                if rows.len() * series.len() > CHART_POINTS_LIMIT {
                    return Err(err("resource_limit", name, "chart_points"));
                }
                let mut seen_x = HashSet::new();
                for row in rows {
                    let obj = row
                        .as_object()
                        .ok_or_else(|| err("invalid_component_props", name, "rows"))?;
                    let xv = obj
                        .get(x_key)
                        .ok_or_else(|| err("invalid_component_props", name, "xKey"))?;
                    if !matches!(xv, Value::String(_) | Value::Number(_)) {
                        return Err(err("invalid_component_props", name, "xKey"));
                    }
                    let canon = interactive_canonical_json(xv)
                        .map_err(|_| err("invalid_component_props", name, "xKey"))?;
                    if !seen_x.insert(canon) {
                        return Err(err("duplicate_row_key", name, x_key));
                    }
                    for sk in &series_keys {
                        let sv = obj
                            .get(sk)
                            .ok_or_else(|| err("non_finite_value", name, sk))?;
                        let _ = json_number_f64(sv)?;
                    }
                }
                props.insert("label".into(), Value::String(label.to_owned()));
                props.insert("kind".into(), Value::String(kind.to_owned()));
                props.insert("xKey".into(), Value::String(x_key.to_owned()));
                props.insert("series".into(), series_v);
                props.insert("rows".into(), rows_v);
            }
            "Input" | "Checkbox" => {
                if args.len() != 3 {
                    return Err(err("invalid_component_props", name, "arity"));
                }
                let id_v = self.eval_expr(&args[0], ast_depth + 1)?;
                let id = id_v
                    .as_str()
                    .filter(|s| is_safe_key(s))
                    .ok_or_else(|| err("invalid_component_props", name, "id"))?;
                if !self.seen_ids.insert(id.to_owned()) {
                    return Err(err("duplicate_component_id", name, id));
                }
                let lv = self.eval_expr(&args[1], ast_depth + 1)?;
                let label = lv
                    .as_str()
                    .filter(|s| is_valid_label(s))
                    .ok_or_else(|| err("invalid_component_props", name, "label"))?;
                let Expr::StateRef(target) = &args[2] else {
                    return Err(err("invalid_state_binding", name, "value"));
                };
                let val = self
                    .values
                    .get(target)
                    .cloned()
                    .ok_or_else(|| err("invalid_state_binding", target, ""))?;
                if name == "Input" {
                    if !val.as_str().is_some_and(is_valid_text) {
                        return Err(err("invalid_state", target, ""));
                    }
                } else if !val.is_boolean() {
                    return Err(err("invalid_state", target, ""));
                }
                state_target = Some(target.clone());
                props.insert("id".into(), Value::String(id.to_owned()));
                props.insert("label".into(), Value::String(label.to_owned()));
                props.insert("value".into(), val);
            }
            "NumberInput" | "Slider" => {
                if args.len() != 6 {
                    return Err(err("invalid_component_props", name, "arity"));
                }
                let id_v = self.eval_expr(&args[0], ast_depth + 1)?;
                let id = id_v
                    .as_str()
                    .filter(|s| is_safe_key(s))
                    .ok_or_else(|| err("invalid_component_props", name, "id"))?;
                if !self.seen_ids.insert(id.to_owned()) {
                    return Err(err("duplicate_component_id", name, id));
                }
                let lv = self.eval_expr(&args[1], ast_depth + 1)?;
                let label = lv
                    .as_str()
                    .filter(|s| is_valid_label(s))
                    .ok_or_else(|| err("invalid_component_props", name, "label"))?;
                let Expr::StateRef(target) = &args[2] else {
                    return Err(err("invalid_state_binding", name, "value"));
                };
                let val = self
                    .values
                    .get(target)
                    .cloned()
                    .ok_or_else(|| err("invalid_state_binding", target, ""))?;
                let _num_val =
                    json_number_f64(&val).map_err(|_| err("invalid_state", target, ""))?;
                let min_n = json_number_f64(&self.eval_expr(&args[3], ast_depth + 1)?)
                    .map_err(|_| err("invalid_component_props", name, "min"))?;
                let max_n = json_number_f64(&self.eval_expr(&args[4], ast_depth + 1)?)
                    .map_err(|_| err("invalid_component_props", name, "max"))?;
                let step_n = json_number_f64(&self.eval_expr(&args[5], ast_depth + 1)?)
                    .map_err(|_| err("invalid_component_props", name, "step"))?;
                if min_n > max_n || step_n <= 0.0 {
                    return Err(err("invalid_component_props", name, "range"));
                }
                if let Some(rule) = self.schema.get_mut(target).and_then(Value::as_object_mut) {
                    let prev_min = rule
                        .get("min")
                        .and_then(Value::as_f64)
                        .unwrap_or(f64::NEG_INFINITY);
                    let prev_max = rule
                        .get("max")
                        .and_then(Value::as_f64)
                        .unwrap_or(f64::INFINITY);
                    rule.insert("min".into(), f64_to_json(prev_min.max(min_n))?);
                    rule.insert("max".into(), f64_to_json(prev_max.min(max_n))?);
                }
                state_target = Some(target.clone());
                props.insert("id".into(), Value::String(id.to_owned()));
                props.insert("label".into(), Value::String(label.to_owned()));
                props.insert("value".into(), val);
                props.insert("min".into(), f64_to_json(min_n)?);
                props.insert("max".into(), f64_to_json(max_n)?);
                props.insert("step".into(), f64_to_json(step_n)?);
            }
            "Select" => {
                if args.len() != 4 {
                    return Err(err("invalid_component_props", name, "arity"));
                }
                let id_v = self.eval_expr(&args[0], ast_depth + 1)?;
                let id = id_v
                    .as_str()
                    .filter(|s| is_safe_key(s))
                    .ok_or_else(|| err("invalid_component_props", name, "id"))?;
                if !self.seen_ids.insert(id.to_owned()) {
                    return Err(err("duplicate_component_id", name, id));
                }
                let lv = self.eval_expr(&args[1], ast_depth + 1)?;
                let label = lv
                    .as_str()
                    .filter(|s| is_valid_label(s))
                    .ok_or_else(|| err("invalid_component_props", name, "label"))?;
                let Expr::StateRef(target) = &args[2] else {
                    return Err(err("invalid_state_binding", name, "value"));
                };
                let val = self
                    .values
                    .get(target)
                    .cloned()
                    .ok_or_else(|| err("invalid_state_binding", target, ""))?;
                if !val.as_str().is_some_and(is_valid_text) {
                    return Err(err("invalid_state", target, ""));
                }
                let opts_v = self.eval_expr(&args[3], ast_depth + 1)?;
                let opts = opts_v
                    .as_array()
                    .filter(|o| !o.is_empty() && o.len() <= 100)
                    .ok_or_else(|| err("invalid_component_props", name, "options"))?;
                let mut seen_vals = HashSet::new();
                let mut opt_values = Vec::with_capacity(opts.len());
                for opt in opts {
                    let obj = opt
                        .as_object()
                        .filter(|o| o.len() == 2)
                        .ok_or_else(|| err("invalid_component_props", name, "options"))?;
                    let ov = obj
                        .get("value")
                        .and_then(Value::as_str)
                        .filter(|s| is_valid_text(s))
                        .ok_or_else(|| err("invalid_component_props", name, "options.value"))?;
                    let _ol = obj
                        .get("label")
                        .and_then(Value::as_str)
                        .filter(|s| is_valid_label(s))
                        .ok_or_else(|| err("invalid_component_props", name, "options.label"))?;
                    if !seen_vals.insert(ov.to_owned()) {
                        return Err(err("invalid_component_props", name, "duplicate_option"));
                    }
                    opt_values.push(Value::String(ov.to_owned()));
                }
                if let Some(rule) = self.schema.get_mut(target).and_then(Value::as_object_mut) {
                    let filtered = match rule.get("options").and_then(Value::as_array) {
                        Some(prev) => prev
                            .iter()
                            .filter(|v| opt_values.contains(v))
                            .cloned()
                            .collect(),
                        None => opt_values,
                    };
                    rule.insert("options".into(), Value::Array(filtered));
                }
                state_target = Some(target.clone());
                props.insert("id".into(), Value::String(id.to_owned()));
                props.insert("label".into(), Value::String(label.to_owned()));
                props.insert("value".into(), val);
                props.insert("options".into(), opts_v);
            }
            "Button" => {
                if args.len() != 2 {
                    return Err(err("invalid_component_props", name, "arity"));
                }
                let lv = self.eval_expr(&args[0], ast_depth + 1)?;
                let label = lv
                    .as_str()
                    .filter(|s| is_valid_label(s))
                    .ok_or_else(|| err("invalid_component_props", name, "label"))?;
                let action_plan = self.build_action_plan(&args[1])?;
                props.insert("label".into(), Value::String(label.to_owned()));
                props.insert("action".into(), action_plan);
            }
            "SourceReference" => {
                if args.len() != 2 {
                    return Err(err("invalid_component_props", name, "arity"));
                }
                let bv = self.eval_expr(&args[0], ast_depth + 1)?;
                let bid = bv
                    .as_str()
                    .filter(|s| is_safe_key(s) && self.compiled.bindings.contains_key(*s))
                    .ok_or_else(|| err("invalid_binding", name, "bindingId"))?;
                let lv = self.eval_expr(&args[1], ast_depth + 1)?;
                let label = lv
                    .as_str()
                    .filter(|s| is_valid_label(s))
                    .ok_or_else(|| err("invalid_component_props", name, "label"))?;
                props.insert("bindingId".into(), Value::String(bid.to_owned()));
                props.insert("label".into(), Value::String(label.to_owned()));
            }
            _ => return Err(err("invalid_component", name, "")),
        }

        let mut element = json!({
            "type": "element",
            "typeName": name,
            "props": Value::Object(props),
        });
        if let Some(sid) = stmt_id {
            element["statementId"] = json!(sid);
        }
        if let Some(st) = state_target {
            element["stateTarget"] = json!(st);
        }
        Ok(element)
    }

    fn render_root(&mut self) -> Result<Value, InteractiveValidationError> {
        // Also evaluate every non-root non-component declaration to verify numeric safety
        // (matching `checkNumericExpressions` in numeric-policy.mjs).
        for id in &self.compiled.declaration_order {
            if id == "root" || id.starts_with('$') {
                continue;
            }
            let ast = &self.compiled.declarations[id];
            if !matches!(ast, Expr::Comp { .. }) {
                // Only check pure data/scalar expressions eagerly; component trees are checked via root.
                if !contains_component(ast) {
                    let _ = self.eval_expr(ast, 0)?;
                }
            }
        }
        let root_ast = self
            .compiled
            .declarations
            .get("root")
            .ok_or_else(|| err("invalid_program", "root", ""))?;
        let tree = match root_ast {
            Expr::Comp { name, args } => self.eval_component(name, args, 0, 0, Some("root"))?,
            _ => self.eval_child_element(root_ast, 0, 0)?,
        };
        let tree_bytes = interactive_canonical_json(&tree)
            .map_err(|_| err("invalid_json", "", ""))?
            .len();
        if tree_bytes > INPUT_BYTES_LIMIT * 2 {
            return Err(err("resource_limit", "", "tree_bytes"));
        }
        let schema_val = Value::Object(self.schema.clone());
        let values_val = Value::Object(self.values.clone());
        let _ = validate_values(&values_val, &schema_val)?;
        Ok(tree)
    }
}

fn contains_component(expr: &Expr) -> bool {
    match expr {
        Expr::Comp { .. } => true,
        Expr::Arr(els) => els.iter().any(contains_component),
        Expr::Obj(entries) => entries.iter().any(|(_, v)| contains_component(v)),
        Expr::Ternary {
            cond,
            then_branch,
            else_branch,
        } => {
            contains_component(cond)
                || contains_component(then_branch)
                || contains_component(else_branch)
        }
        Expr::FnCall { args, .. } => args.iter().any(contains_component),
        _ => false,
    }
}

fn expr_to_ast_json(expr: &Expr) -> Value {
    match expr {
        Expr::Str(s) => json!({ "k": "Str", "v": s }),
        Expr::Num(n) => json!({ "k": "Num", "v": n }),
        Expr::Bool(b) => json!({ "k": "Bool", "v": b }),
        Expr::Null => json!({ "k": "Null" }),
        Expr::StateRef(n) => json!({ "k": "StateRef", "n": n }),
        Expr::Ref(n) => json!({ "k": "Ref", "n": n }),
        Expr::Arr(els) => {
            json!({ "k": "Arr", "els": els.iter().map(expr_to_ast_json).collect::<Vec<_>>() })
        }
        Expr::Obj(entries) => json!({
            "k": "Obj",
            "entries": entries.iter().map(|(k, v)| json!([k, expr_to_ast_json(v)])).collect::<Vec<_>>(),
        }),
        Expr::BinOp { op, left, right } => json!({
            "k": "BinOp",
            "op": op,
            "left": expr_to_ast_json(left),
            "right": expr_to_ast_json(right),
        }),
        Expr::UnaryOp { op, operand } => json!({
            "k": "UnaryOp",
            "op": op,
            "operand": expr_to_ast_json(operand),
        }),
        Expr::Ternary {
            cond,
            then_branch,
            else_branch,
        } => json!({
            "k": "Ternary",
            "cond": expr_to_ast_json(cond),
            "then": expr_to_ast_json(then_branch),
            "else": expr_to_ast_json(else_branch),
        }),
        Expr::Member { obj, field } => json!({
            "k": "Member",
            "obj": expr_to_ast_json(obj),
            "field": field,
        }),
        Expr::Index { obj, index } => json!({
            "k": "Index",
            "obj": expr_to_ast_json(obj),
            "index": expr_to_ast_json(index),
        }),
        Expr::FnCall { name, args } => json!({
            "k": "Comp",
            "name": name,
            "fn": true,
            "args": args.iter().map(expr_to_ast_json).collect::<Vec<_>>(),
        }),
        Expr::Comp { name, args } => json!({
            "k": "Comp",
            "name": name,
            "args": args.iter().map(expr_to_ast_json).collect::<Vec<_>>(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Top-Level Public OpenUI Operations
// ---------------------------------------------------------------------------

fn normalize_bindings(raw: &Value) -> Result<Map<String, Value>, InteractiveValidationError> {
    let val = if raw.is_null() {
        json!({})
    } else {
        raw.clone()
    };
    check_bounded_json(
        &val,
        INPUT_BYTES_LIMIT,
        COLLECTION_ITEMS_LIMIT,
        16,
        TEXT_CHARS_LIMIT,
        None,
    )?;
    let Some(map) = val.as_object() else {
        return Err(err("invalid_binding", "", ""));
    };
    if map.len() > BINDINGS_LIMIT {
        return Err(err("invalid_binding", "", "too_many_bindings"));
    }
    reject_engine_data(&val)?;
    Ok(map.clone())
}

pub(crate) fn validate_draft_sync(
    draft: &Value,
    bindings: &Value,
) -> Result<Value, InteractiveValidationError> {
    let Some(draft_obj) = draft.as_object() else {
        return Err(err("invalid_draft", "", ""));
    };
    let title = draft_obj
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && s.chars().count() <= 160)
        .ok_or_else(|| err("invalid_draft", "title", ""))?;
    let text_fallback = draft_obj
        .get("textFallback")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && s.len() <= FALLBACK_BYTES_LIMIT)
        .ok_or_else(|| err("invalid_draft", "textFallback", ""))?;
    let program = draft_obj
        .get("program")
        .and_then(Value::as_str)
        .ok_or_else(|| err("invalid_draft", "program", ""))?;

    let norm_bindings = normalize_bindings(bindings)?;
    let compiled = compile_program(program, &norm_bindings)?;
    let initial_val = Value::Object(compiled.defaults.clone());
    check_bounded_json(
        &initial_val,
        STATE_BYTES_LIMIT,
        STATE_FIELDS_LIMIT,
        16,
        TEXT_CHARS_LIMIT,
        None,
    )?;

    let mut evaluator = Evaluator::new(&compiled, &compiled.defaults);
    let tree = evaluator.render_root()?;
    let state_schema = Value::Object(evaluator.schema);
    let state_schema_hash = interactive_json_digest(&state_schema)
        .map_err(|_| err("invalid_json", "stateSchema", ""))?;

    Ok(json!({
        "schemaVersion": CONTENT_SCHEMA_VERSION,
        "engine": ENGINE_VERSION,
        "libraryVersion": LIBRARY_VERSION,
        "specHash": SPEC_HASH,
        "title": title.trim(),
        "textFallback": text_fallback,
        "program": program,
        "bindings": Value::Object(norm_bindings),
        "initialValues": initial_val,
        "stateSchema": state_schema,
        "stateSchemaHash": state_schema_hash,
        "numberPolicy": NUMBER_POLICY,
        "tree": tree,
    }))
}

pub(crate) fn evaluate_content_sync(
    content: &Value,
    values: &Value,
) -> Result<Value, InteractiveValidationError> {
    let Some(obj) = content.as_object() else {
        return Err(err("invalid_json", "", ""));
    };
    if obj.get("schemaVersion").and_then(Value::as_u64) != Some(CONTENT_SCHEMA_VERSION)
        || obj.get("engine").and_then(Value::as_str) != Some(ENGINE_VERSION)
        || obj.get("libraryVersion").and_then(Value::as_str) != Some(LIBRARY_VERSION)
        || obj.get("specHash").and_then(Value::as_str) != Some(SPEC_HASH)
    {
        return Err(err("incompatible_catalog", "", ""));
    }
    let state_schema = obj
        .get("stateSchema")
        .ok_or_else(|| err("incompatible_catalog", "stateSchema", ""))?;
    let expected_schema_hash = interactive_json_digest(state_schema)
        .map_err(|_| err("incompatible_catalog", "stateSchema", ""))?;
    if obj.get("stateSchemaHash").and_then(Value::as_str) != Some(expected_schema_hash.as_str()) {
        return Err(err("incompatible_catalog", "stateSchemaHash", ""));
    }
    let program = obj
        .get("program")
        .and_then(Value::as_str)
        .ok_or_else(|| err("invalid_program", "program", ""))?;
    let norm_bindings = normalize_bindings(obj.get("bindings").unwrap_or(&Value::Null))?;
    let compiled = compile_program(program, &norm_bindings)?;

    // Verify initialValues and stateSchema match re-compiled defaults.
    let mut init_eval = Evaluator::new(&compiled, &compiled.defaults);
    let _ = init_eval.render_root()?;
    let compiled_schema = Value::Object(init_eval.schema);
    if interactive_canonical_json(obj.get("initialValues").unwrap_or(&Value::Null)).ok()
        != interactive_canonical_json(&Value::Object(compiled.defaults.clone())).ok()
        || interactive_canonical_json(state_schema).ok()
            != interactive_canonical_json(&compiled_schema).ok()
    {
        return Err(err("incompatible_state_schema", "", ""));
    }

    let eff_values = if values.is_null() {
        obj.get("initialValues").unwrap_or(&Value::Null)
    } else {
        values
    };
    let validated_values = validate_values(eff_values, state_schema)?;
    let mut evaluator = Evaluator::new(&compiled, &validated_values);
    let tree = evaluator.render_root()?;
    let component_count = evaluator.component_count;
    let evaluation_steps = (EVALUATION_STEPS_LIMIT as isize - evaluator.budget).max(0);
    let values_val = Value::Object(validated_values);
    let state_digest =
        interactive_json_digest(&values_val).map_err(|_| err("invalid_json", "", ""))?;

    Ok(json!({
        "tree": tree,
        "componentCount": component_count,
        "evaluationSteps": evaluation_steps,
        "values": values_val,
        "contentVersion": obj.get("contentVersion").cloned().unwrap_or(Value::Null),
        "specHash": SPEC_HASH,
        "stateDigest": state_digest,
    }))
}

pub(crate) fn describe_state_sync(
    content: &Value,
    values: &Value,
    fields: &[String],
    is_zh: bool,
) -> Result<Value, InteractiveValidationError> {
    let eval_initial = evaluate_content_sync(content, &Value::Null)?;
    let state_schema = content
        .get("stateSchema")
        .ok_or_else(|| err("invalid_state", "", ""))?;
    let normalized = validate_values(values, state_schema)?;
    let mut content_with_tree = content.clone();
    content_with_tree["tree"] = eval_initial["tree"].clone();
    let text = project_state_text(&content_with_tree, &normalized, None, fields, is_zh)?;
    Ok(json!({
        "text": text,
        "specHash": content["specHash"],
        "stateSchemaHash": content["stateSchemaHash"],
    }))
}

// ---------------------------------------------------------------------------
// Native Rust `InteractiveContentBridge` (Zero Electron Reverse Callbacks!)
// ---------------------------------------------------------------------------

#[derive(Default)]
pub(crate) struct NativeInteractiveContentBridge;

impl InteractiveContentBridge for NativeInteractiveContentBridge {
    fn validate_draft(
        &self,
        draft: Value,
        bindings: Value,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Value, InteractiveValidationError>> + Send>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(err("interactive_cancelled", "", ""));
            }
            tokio::task::spawn_blocking(move || validate_draft_sync(&draft, &bindings))
                .await
                .map_err(|_| err("interactive_worker_failed", "", "join_error"))?
        })
    }

    fn evaluate_content(
        &self,
        content: Value,
        values: Value,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Value, InteractiveValidationError>> + Send>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(err("interactive_cancelled", "", ""));
            }
            tokio::task::spawn_blocking(move || evaluate_content_sync(&content, &values))
                .await
                .map_err(|_| err("interactive_worker_failed", "", "join_error"))?
        })
    }

    fn catalog_prompt(&self) -> Option<String> {
        Some(CATALOG_PROMPT.to_owned())
    }
}
