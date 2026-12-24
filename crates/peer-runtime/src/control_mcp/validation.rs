use super::ControlTool;
use serde_json::{Value, json};

#[derive(Debug)]
pub(super) struct ControlValidationError {
    field: &'static str,
    reason: &'static str,
    expected: &'static str,
    actual: &'static str,
}

impl ControlValidationError {
    fn new(
        field: &'static str,
        reason: &'static str,
        expected: &'static str,
        value: &Value,
    ) -> Self {
        let actual = match value {
            Value::Null => "null or missing",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::Object(_) => "object",
            Value::Array(_) => "array",
            Value::String(_) => "string",
        };
        Self {
            field,
            reason,
            expected,
            actual,
        }
    }
    pub(super) fn invalid() -> Self {
        Self::new(
            "arguments",
            "schema_mismatch",
            "tools/list inputSchema",
            &Value::Object(Default::default()),
        )
    }
    pub(super) fn encode(self, tool: ControlTool) -> Value {
        let Self {
            field,
            reason,
            expected,
            actual,
        } = self;
        let example = if tool == ControlTool::MatterDispatch {
            json!({"operation_id":"research-01","title":"Review","goal":"List gaps","done_means":["Report gaps"],"spec_body":"Review only","access_mode":"read_only","workspace_binding":"in_place"})
        } else {
            json!({})
        };
        let hint = "Check tools/list and retry with corrected fields";
        let text = format!(
            "{} INVALID_INPUT {field} ({reason}): expected {expected}, got {actual}. {hint}. {example}",
            tool.wire_name()
        );
        json!({"isError":true,"content":[{"type":"text","text":text}],"structuredContent":{"tool":tool,"ok":false,"error":"INVALID_INPUT","stage":"validation","field":field,"reason":reason,"expected":expected,"actual":actual,"hint":hint,"effect":"not_dispatched","example":example}})
    }
}

pub(super) fn normalize(
    tool: ControlTool,
    mut args: Value,
) -> Result<Value, ControlValidationError> {
    use ControlValidationError as E;
    let Some(map) = args.as_object_mut() else {
        return Err(E::new("arguments", "invalid_type", "object", &args));
    };
    if !tool.wire_name().starts_with("matter_") {
        return Ok(args);
    }
    for key in [
        "worker_title",
        "upgrade_to_write",
        "target_runtime",
        "candidate_links",
        "include_closed",
        "operation_id",
        "done_means",
        "spec_body",
        "task_kind",
        "access_mode",
        "workspace_binding",
        "workspace_mode",
        "delivery_contract",
        "runtime_spec",
        "subgoal_id",
        "target_repo",
        "base_ref",
        "base_sha",
        "matter_id",
        "expected_revision",
        "short_summary",
        "report_body",
        "parallel_split",
        "detail_markdown",
        "reply_to",
        "must_fix",
        "cleanup_worktree",
        "include_spec",
        "include_report",
        "after_seq",
        "report_offset",
        "spec_offset",
    ] {
        let (head, tail) = key.split_once('_').unwrap();
        let mut alias = head.to_owned();
        for part in tail.split('_') {
            alias.push_str(&part[..1].to_ascii_uppercase());
            alias.push_str(&part[1..]);
        }
        if let Some(value) = map.remove(&alias) {
            if map.get(key).is_some_and(|v| v != &value) {
                return Err(E::new(
                    key,
                    "alias_conflict",
                    "one consistent value",
                    &value,
                ));
            }
            map.insert(key.into(), value);
        }
    }
    if let Some(id) = map.get("operation_id")
        && !id.as_str().is_some_and(|s| {
            (1..=160).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_:.-".contains(&b))
        })
    {
        return Err(E::new(
            "operation_id",
            "invalid_format",
            "^[A-Za-z0-9_:.-]{1,160}$",
            id,
        ));
    }
    if tool == ControlTool::MatterUpdate
        && map.get("summary").is_none_or(Value::is_null)
        && map
            .get("candidate_links")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
    {
        return Err(E::new(
            "summary",
            "empty_update",
            "nonblank summary or candidate_links",
            &Value::Null,
        ));
    }
    if tool == ControlTool::MatterDispatch {
        for key in [
            "constraints",
            "instruction",
            "subgoal_id",
            "target_repo",
            "base_ref",
            "base_sha",
            "runtime_spec",
            "parallel_split",
            "task_kind",
            "workspace_binding",
            "delivery_contract",
            "workspace_mode",
            "isolation",
        ] {
            if map.get(key) == Some(&Value::Null) {
                map.remove(key);
            }
        }
        if map.get("workspace_binding").and_then(Value::as_str) == Some("auto") {
            map.remove("workspace_binding");
        }
        for (key, max, desc) in [
            ("operation_id", 160, "operation identifier"),
            ("title", 240, "1..240 UTF-8 bytes"),
            ("goal", 4000, "1..4000 UTF-8 bytes"),
            ("spec_body", 32768, "1..32768 UTF-8 bytes"),
        ] {
            let value = &args[key];
            if !value
                .as_str()
                .is_some_and(|s| !s.trim().is_empty() && s.len() <= max && !s.contains('\0'))
            {
                return Err(E::new(key, "invalid_text", desc, value));
            }
        }
        for (key, allowed) in [
            ("task_kind", &["general", "research", "code", "ops"][..]),
            ("workspace_binding", &["in_place", "git_worktree"][..]),
            (
                "delivery_contract",
                &["research_report", "conditional_fix", "code_patch"][..],
            ),
            (
                "workspace_mode",
                &[
                    "worktree",
                    "git_worktree",
                    "in_place",
                    "shared_workspace",
                    "read_only",
                ][..],
            ),
            (
                "isolation",
                &[
                    "auto",
                    "none",
                    "in_place",
                    "worktree",
                    "git_worktree",
                    "shared_workspace",
                    "read_only",
                ][..],
            ),
        ] {
            if let Some(v) = args.get(key)
                && !v.as_str().is_some_and(|v| allowed.contains(&v))
            {
                return Err(E::new(
                    key,
                    "invalid_enum",
                    match key {
                        "task_kind" => "general, research, code, ops",
                        "workspace_binding" => "auto, in_place, git_worktree",
                        "delivery_contract" => "research_report, conditional_fix, code_patch",
                        "workspace_mode" => {
                            "worktree, git_worktree, in_place, shared_workspace, read_only"
                        }
                        _ => {
                            "auto, none, worktree, git_worktree, in_place, shared_workspace, read_only"
                        }
                    },
                    v,
                ));
            }
        }
        if let Some(v) = args.get("parallel_split")
            && !v.is_boolean()
        {
            return Err(E::new("parallel_split", "invalid_type", "boolean", v));
        }
        let done = &args["done_means"];
        if !done.as_array().is_some_and(|a| {
            (1..=16).contains(&a.len())
                && a.iter().all(|v| {
                    v.as_str()
                        .is_some_and(|s| !s.trim().is_empty() && s.len() <= 500)
                })
                && a.iter()
                    .filter_map(Value::as_str)
                    .map(str::len)
                    .sum::<usize>()
                    + a.len()
                    - 1
                    <= 1000
        }) {
            return Err(E::new(
                "done_means",
                "invalid_list",
                "1..16 nonblank strings, <=500 bytes each, <=1000 joined with LF",
                done,
            ));
        }
        if let Some(mode) = args.get("access_mode")
            && !matches!(mode.as_str(), Some("read_only" | "workspace_write"))
        {
            return Err(E::new(
                "access_mode",
                "invalid_enum",
                "read_only or workspace_write",
                mode,
            ));
        }
        if matches!(
            (
                args["access_mode"].as_str(),
                args["delivery_contract"].as_str()
            ),
            (Some("read_only"), Some("code_patch"))
                | (Some("workspace_write"), Some("research_report"))
        ) {
            return Err(E::new(
                "delivery_contract",
                "access_conflict",
                "权限与交付冲突 / pair read_only with research_report or workspace_write with code_patch",
                &args["delivery_contract"],
            ));
        }
        if let Some(spec) = args.get("runtime_spec")
            && !spec["instance_id"]
                .as_str()
                .or_else(|| spec["instanceId"].as_str())
                .is_some_and(|s| !s.trim().is_empty())
        {
            return Err(E::new(
                "runtime_spec.instance_id",
                "missing_instance",
                "existing instance_id or omit runtime_spec for Bot default",
                &spec["instance_id"],
            ));
        }
    }
    Ok(args)
}

#[test]
fn dispatch_canonicalization_and_safe_diagnostics() {
    let tool = ControlTool::MatterDispatch;
    let valid = json!({"operationId":"research-01","title":"中".repeat(67),"goal":"review","specBody":"private","doneMeans":["review"],"accessMode":"read_only","workspaceBinding":"auto","parallelSplit":null,"taskKind":null,"runtimeSpec":null});
    let canonical = normalize(tool, valid.clone()).unwrap();
    assert_eq!(canonical["operation_id"], "research-01");
    assert!(canonical.get("workspace_binding").is_none());
    for patch in [
        json!({"operationId":"bad id"}),
        json!({"doneMeans":[]}),
        json!({"goal":" "}),
        json!({"accessMode":null}),
        json!({"access_mode":"workspace_write"}),
        json!({"runtimeSpec":{"model":"private"}}),
        json!({"deliveryContract":"code_patch"}),
        json!({"doneMeans":["a".repeat(500),"b".repeat(500)]}),
    ] {
        let mut input = valid.clone();
        input
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let failure = normalize(tool, input).unwrap_err().encode(tool);
        assert_eq!(failure["structuredContent"]["effect"], "not_dispatched");
        assert!(failure["content"][0]["text"].as_str().unwrap().len() <= 500);
        assert!(!failure.to_string().contains("private"));
    }
}
