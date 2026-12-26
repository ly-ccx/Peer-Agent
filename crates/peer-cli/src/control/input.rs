//! Managed input is wire-shaped. The same scoped definition drives flag types
//! and leaf help; the host still validates and authorizes every call.
use super::*;
use parse::invalid;
use std::{io::Read, path::Path};

fn read(reader: impl Read) -> Reply<String> {
    let mut bytes = vec![];
    reader
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    if bytes.len() > MAX_INPUT_BYTES || bytes.contains(&0) {
        return Err(invalid());
    }
    String::from_utf8(bytes).map_err(|_| invalid())
}
fn file(path: &str, root: Option<&str>) -> Reply<String> {
    if path == "-" {
        return read(io::stdin().lock());
    }
    let denied = || failure("PERMISSION_DENIED");
    let root = root.ok_or_else(denied)?;
    read(
        peer_runtime::harness::open_managed_input(Path::new(root), Path::new(path))
            .ok_or_else(denied)?,
    )
}
fn decode(raw: &str) -> Reply<Value> {
    let parsed = peer_protocol::decode_unique_json(
        raw.as_bytes(),
        peer_protocol::JsonLimits {
            bytes: MAX_INPUT_BYTES,
            depth: 24,
            nodes: 8192,
            string_bytes: MAX_INPUT_BYTES,
        },
    )
    .map_err(|_| invalid())?
    .value;
    fn clean(v: &Value) -> bool {
        match v {
            Value::String(s) => !s.contains('\0'),
            Value::Object(o) => o.iter().all(|(k, v)| !k.contains('\0') && clean(v)),
            Value::Array(a) => a.iter().all(clean),
            _ => true,
        }
    }
    if !clean(&parsed) || !safe_body(&parsed) {
        return Err(invalid());
    }
    Ok(parsed)
}
fn flags(wire: &str, tail: &[String], schema: &Value, root: Option<&str>) -> Reply<Value> {
    let mut args = json!({});
    let mut it = tail.iter().peekable();
    if wire.starts_with("matter_") && it.peek().is_some_and(|v| !v.starts_with('-')) {
        args["matter_id"] = json!(it.next());
    }
    let mut consumed = false;
    while let Some(key) = it.next() {
        let key = key
            .strip_prefix("--")
            .ok_or_else(invalid)?
            .replace('-', "_");
        let (field, from_file) = match key.as_str() {
            "spec_file"
                if matches!(
                    wire,
                    "matter_dispatch" | "matter_create" | "matter_spec_write"
                ) =>
            {
                ("spec_body", true)
            }
            "body_file" if matches!(wire, "matter_post" | "mail_send") => ("body", true),
            "report_file" if wire == "matter_submit" => ("report_body", true),
            "expected_version" if matches!(wire, "matter_cancel" | "matter_resolve") => {
                ("expected_revision", false)
            }
            "idempotency_key" if schema["properties"].get("operation_id").is_some() => {
                ("operation_id", false)
            }
            k => (k, false),
        };
        let kind = schema["properties"][field]["type"]
            .as_str()
            .ok_or_else(invalid)?;
        let value = if from_file {
            if consumed {
                return Err(invalid());
            }
            consumed = true;
            json!(file(it.next().ok_or_else(invalid)?, root)?)
        } else if kind == "boolean" {
            json!(true)
        } else {
            let raw = it
                .next()
                .filter(|s| !s.starts_with("--"))
                .ok_or_else(invalid)?;
            match kind {
                "integer" => json!(raw.parse::<u64>().map_err(|_| invalid())?),
                "array" if !raw.starts_with('[') => {
                    if args.get(field).is_none() {
                        args[field] = json!([])
                    }
                    let arr = args[field].as_array_mut().ok_or_else(invalid)?;
                    if field == "paths" && raw.contains(',') {
                        for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                            arr.push(json!(part));
                        }
                    } else {
                        arr.push(json!(raw));
                    }
                    continue;
                }
                "array" | "object" => decode(raw)?,
                _ => json!(raw),
            }
        };
        if args.get(field).is_some() {
            return Err(invalid());
        }
        args[field] = value;
    }
    Ok(args)
}

pub(super) async fn invoke(argv: &[String], op: &mut Option<String>) -> Reply<Value> {
    let denied = || failure("PERMISSION_DENIED");
    if argv.iter().filter(|v| *v == "--json").count() > 1 {
        return Err(invalid());
    }
    let args = match argv {
        [flag, rest @ ..] | [rest @ .., flag] if flag == "--json" => rest,
        _ => argv,
    };
    let discover = args == ["agent-context"];
    let route = managed_route(args);
    if !discover && route.is_none() {
        return Err(denied());
    }
    let info =
        peer_runtime::control_mcp::managed_discovery(route.map(|(action, _)| action.wire)).await?;
    let visible = info["peerCommands"].as_array().ok_or_else(denied)?;
    if discover {
        let commands = MANAGED
            .iter()
            .filter(|a| visible.iter().any(|v| v == a.wire))
            .flat_map(|a| {
                a.paths
                    .iter()
                    .map(|path| json!({"path":path,"tool":a.wire}))
            })
            .collect::<Vec<_>>();
        return Ok(json!({"schemaVersion":1,"commands":commands}));
    }
    let (action, path) = route.ok_or_else(denied)?;
    let wire = action.wire;
    if !visible.iter().any(|v| v == wire) || info["peerHelp"]["name"] != wire {
        return Err(denied());
    }
    let tail = &args[path.len()..];
    let schema = &info["peerHelp"]["inputSchema"];
    if tail == ["--help"] || tail == ["-h"] {
        return Ok(json!({"command":path,"definition":info["peerHelp"],"input":"--json-stdin"}));
    }
    let mut input = if tail == ["--json-stdin"] {
        decode(&read(io::stdin().lock())?)?
    } else if tail.iter().any(|v| v == "--json-stdin") {
        return Err(invalid());
    } else if let Some(d) = CONTROL.iter().find(|d| d.path == path)
        && !matches!(
            wire,
            "matter_update"
                | "matter_resolve"
                | "matter_cancel"
                | "matter_handoff_run"
                | "matter_read"
                | "matter_diagnostics"
                | "matter_list"
        )
        && !tail.iter().any(|v| {
            matches!(
                v.as_str(),
                "--spec-file"
                    | "--body-file"
                    | "--report-file"
                    | "--operation-id"
                    | "--access-mode"
                    | "--workspace-binding"
                    | "--delivery-contract"
            )
        })
    {
        let key = d.mutating.then(|| {
            tail.windows(2)
                .find(|w| w[0] == "--idempotency-key")
                .map(|w| w[1].clone())
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
        });
        let (ws, p) = parse::params(d, tail, key.as_deref())?;
        session::arguments(d, ws, p)?
    } else {
        flags(wire, tail, schema, info["peerInputRoot"].as_str())?
    };
    if !input.is_object() || !safe_body(&input) {
        return Err(invalid());
    }
    if wire == "routine_manage" {
        let expected = path[1].replace('-', "_");
        if input.get("operation").is_some_and(|v| *v != expected) {
            return Err(invalid());
        }
        input["operation"] = json!(expected);
    }
    for key in ["operation_id", "idempotency_key"] {
        if schema["properties"].get(key).is_some() {
            if input.get(key).is_none() {
                if wire.starts_with("group_") {
                    return Err(invalid());
                }
                input[key] = uuid::Uuid::new_v4().to_string().into()
            }
            let id = input[key]
                .as_str()
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 160
                        && s.bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b":_.-".contains(&c))
                })
                .ok_or_else(invalid)?;
            *op = Some(id.to_owned());
        }
    }
    let mut result = peer_runtime::control_mcp::request_managed(wire, input)
        .await
        .map_err(|mut err| {
            if err["stage"] == "validation" {
                err["hint"] = format!("See peer {} --help", path.join(" ")).into();
            }
            err
        })?;
    if let Some(key) = op {
        result["operationId"] = json!(key);
    }
    Ok(result)
}

#[test]
fn strict_wire_json() {
    for raw in [
        r#"{"a":1,"a":2}"#,
        r#"{"a":{"x":0,"x":1}}"#,
        "{}{}",
        r#"{"a":"\u0000"}"#,
    ] {
        assert!(decode(raw).is_err())
    }
    assert_eq!(decode(r#"{"a":"中文\r\n\\"}"#).unwrap()["a"], "中文\r\n\\");
}

#[test]
fn r46_matter_commit_cli_flags_support_all_and_csv_paths() {
    let route = managed_route(&["matter".into(), "commit".into(), "--all".into()])
        .expect("matter commit must resolve to commit_task_changes");
    assert_eq!(route.0.wire, "commit_task_changes");
    let schema = json!({
        "type": "object",
        "properties": {
            "paths": {"type": "array"},
            "all": {"type": "boolean"},
            "message": {"type": "string"}
        }
    });
    let all_args = flags(
        "commit_task_changes",
        &["--all".into(), "--message".into(), "ship fix".into()],
        &schema,
        None,
    )
    .unwrap();
    assert_eq!(all_args["all"], true);
    assert_eq!(all_args["message"], "ship fix");

    let csv_args = flags(
        "commit_task_changes",
        &[
            "--paths".into(),
            "a.rs, b.rs".into(),
            "--message".into(),
            "two files".into(),
        ],
        &schema,
        None,
    )
    .unwrap();
    assert_eq!(csv_args["paths"], json!(["a.rs", "b.rs"]));
}
