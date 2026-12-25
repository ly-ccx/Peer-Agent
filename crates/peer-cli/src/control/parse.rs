use super::*;
use crate::workspace_rpc::Flags;
use std::io::Read;

pub(super) fn invalid() -> Value {
    failure("INVALID_INPUT")
}

fn body(d: &Descriptor) -> Reply<Value> {
    let mut bytes = Vec::new();
    io::stdin()
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(invalid());
    }
    let mut v: Value = peer_protocol::decode_json_bounded(
        &bytes,
        peer_protocol::JsonLimits {
            bytes: MAX_INPUT_BYTES,
            depth: 24,
            nodes: 8192,
            string_bytes: MAX_INPUT_BYTES,
        },
    )
    .map_err(|_| invalid())?
    .value;
    if !safe_body(&v) {
        return Err(invalid());
    }
    let props = &d.input_schema["properties"];
    for k in ["brief", "patch"] {
        if props.get(k).is_some() && v.get(k).is_none() {
            v = json!({(k):v})
        }
    }
    let obj = v.as_object().ok_or_else(invalid)?;
    if d.input_schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .any(|k| !obj.contains_key(k.as_str().unwrap()))
    {
        return Err(invalid());
    }
    for (k, val) in obj {
        let field = props.get(k).ok_or_else(invalid)?;
        if !match field["type"].as_str() {
            Some("boolean") => val.is_boolean(),
            Some("object") => val.is_object(),
            Some("array") => val.is_array(),
            Some("integer") => val.as_u64().is_some(),
            _ => val.as_str().is_some_and(|s| !s.trim().is_empty()),
        } || field["enum"].as_array().is_some_and(|a| !a.contains(val))
        {
            return Err(invalid());
        }
    }
    if let Some(b) = v.get("brief") {
        serde_json::from_value::<peer_project_agent::matter::Brief>(b.clone())
            .map_err(|_| invalid())?;
    }
    if let Some(b) = v.get("patch") {
        serde_json::from_value::<peer_project_agent::matter::Update>(b.clone())
            .map_err(|_| invalid())?;
    }
    Ok(v)
}
pub(super) fn params(
    d: &Descriptor,
    args: &[String],
    op: Option<&str>,
) -> Reply<(Option<String>, Value)> {
    let mut iter = args.iter().filter(|s| s.as_str() != "--json");
    let mut p = json!({"version":1});
    if let Some(arg) = d.positionals.first() {
        let raw = iter
            .next()
            .filter(|s| !s.starts_with('-') && !s.trim().is_empty())
            .ok_or_else(invalid)?;
        if arg.name == "query" {
            p["query"] = raw.clone().into()
        } else {
            let key = match arg.name.as_str() {
                "worker" => "runId",
                "worktree" => "worktreeId",
                "wait" => "waitId",
                "delivery" => "deliveryId",
                _ => "matterId",
            };
            p[key] = selector(&arg.name, raw).ok_or_else(invalid)?.into();
        }
    }
    let mut flags = std::collections::BTreeMap::new();
    while let Some(key) = iter.next() {
        let arg = d
            .flags
            .iter()
            .find(|a| a.name == *key)
            .ok_or_else(invalid)?;
        let value = if arg.kind == "boolean" {
            "true"
        } else {
            iter.next()
                .filter(|v| !v.is_empty() && !v.starts_with("--"))
                .ok_or_else(invalid)?
                .as_str()
        };
        if !arg.choices.is_empty() && !arg.choices.contains(&value)
            || flags.insert(key.as_str(), value).is_some()
        {
            return Err(invalid());
        }
    }
    let get = |k: &str| flags.get(k).copied();
    let method = d.rpc.unwrap_or_default();
    for a in &d.flags {
        let name = a.name.as_str();
        let Some(raw) = get(name) else {
            if a.required {
                return Err(invalid());
            }
            continue;
        };
        if a.conflicts.iter().any(|k| get(k).is_some()) {
            return Err(invalid());
        }
        let value = if let Some([min, max]) = a.range {
            json!(
                raw.parse::<u64>()
                    .ok()
                    .filter(|n| (min..=max).contains(n))
                    .ok_or_else(invalid)?
            )
        } else if a.kind == "boolean" {
            json!(true)
        } else {
            json!(raw)
        };
        let key = match name {
            "--idempotency-key" | "--input-id" => {
                if !valid_operation(raw) || op != Some(raw) {
                    return Err(invalid());
                }
                continue;
            }
            "--workspace" | "--decision-id" | "--revision" | "--text" | "--text-file"
            | "--option-id" | "--input" => continue,
            "--expected-version"
                if method.starts_with("project.matter.")
                    && method != "project.matter.answer_gate"
                    || method == "project.worker.start"
                    || method == "project.wait.create" =>
            {
                "revision"
            }
            "--expected-version" => "expectedVersion",
            "--expected-matter-version" => "expectedMatterVersion",
            "--expected-epoch" => "expectedEpoch",
            "--brief-revision" => "briefRevision",
            "--preview-id" => "previewId",
            "--after-seq" => "afterSeq",
            "--run-id" => "runId",
            "--conversation" => "conversationId",
            "--matter" | "--worktree" | "--gate" => {
                let kind = &name[2..];
                p[format!("{kind}Id")] = selector(kind, raw).ok_or_else(invalid)?.into();
                continue;
            }
            _ => &name[2..],
        };
        p[key] = value;
    }
    if let Some(operation) = op {
        p["operationId"] = operation.into();
    }
    if d.flags.iter().any(|a| a.name == "--limit") && p["limit"].is_null() {
        p["limit"] = 50.into();
    }
    if method == "project.bot.search" && p["scope"].is_null() {
        p["scope"] = "workspace".into();
    }
    if method == "project.worker.send" {
        if let Some(raw_text) = get("--text") {
            p["text"] = raw_text.into();
        } else if let Some(path) = get("--text-file") {
            let content = if path == "-" {
                let mut s = String::new();
                io::stdin()
                    .take((MAX_INPUT_BYTES + 1) as u64)
                    .read_to_string(&mut s)
                    .map_err(|_| invalid())?;
                s
            } else {
                std::fs::read_to_string(path).map_err(|_| invalid())?
            };
            if content.len() > MAX_INPUT_BYTES || content.trim().is_empty() {
                return Err(invalid());
            }
            p["text"] = content.into();
        }
        if p["text"].as_str().is_none_or(|s| s.trim().is_empty()) {
            return Err(invalid());
        }
    }
    if method == "project.matter.answer_decision" {
        let args: Vec<_> = args
            .iter()
            .skip(1)
            .filter(|k| k.as_str() != "--json")
            .cloned()
            .collect();
        let f = Flags::parse(
            &args,
            "workspace decision-id revision option-id text text-file input-id idempotency-key",
            "",
            "",
        )
        .ok_or_else(invalid)?;
        let mut answer = json!({"requestId":get("--decision-id"),"decisionRevision":get("--revision").and_then(|n|n.parse::<u64>().ok())});
        if let Some(id) = get("--option-id") {
            answer["optionId"] = id.into()
        } else {
            answer["text"] = f.body("text")?.into()
        }
        p["answer"] = answer;
        p["inputId"] = p.as_object_mut().unwrap().remove("operationId").unwrap();
    }
    if method == "project.wait.create" {
        if p["matterId"].is_null() != p["revision"].is_null() {
            return Err(invalid());
        }
        match d.path[1] {
            "watch-pr" => p["kind"] = "pr".into(),
            "watch-run" => p["kind"] = "workflow_run".into(),
            _ if p["kind"] == "timer_once" && p["by"].is_null()
                || p["kind"] != "timer_once" && get("--input").is_none() =>
            {
                return Err(invalid());
            }
            _ => (),
        }
        p["once"] = true.into();
    }
    if get("--input").is_some() {
        let b = body(d)?;
        if method == "project.worker.start"
            && ((p.get("profile").is_some() && b.get("profile").is_some())
                || ((p.get("profile").is_some() || b.get("profile").is_some())
                    && b.get("runtimeSpec").is_some()))
        {
            return Err(invalid());
        }

        if method == "project.wait.create" {
            p["filterJson"] = b
        } else {
            p.as_object_mut()
                .unwrap()
                .extend(b.as_object().unwrap().clone());
        }
    }
    if method == "project.matter.update"
        && p["briefRevision"].is_null() != p["patch"]["brief"].is_null()
    {
        return Err(invalid());
    }
    Ok((get("--workspace").map(str::to_owned), p))
}
