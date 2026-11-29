//! Native `peer bots --json` machine-readable Bot roster listing (ADR 80, ADR 122, ADR 129, ADR 133).

use peer_core_rpc::DaemonClient;
use peer_project_agent::{NativeProjectHost, bot_list_json};
use peer_protocol::{CliExit, data_home};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::Path,
    time::Duration,
};

const DAEMON_QUERY_TIMEOUT: Duration = Duration::from_secs(2);

fn env_truthy(key: &str) -> bool {
    std::env::var(key).ok().is_some_and(|raw| {
        matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "on" | "yes"
        )
    })
}

fn try_list_via_daemon(data_home: &Path) -> Option<Value> {
    crate::cancellation::run(|_| async move {
        tokio::time::timeout(DAEMON_QUERY_TIMEOUT, async {
            let mut client = DaemonClient::connect_data_home(
                data_home,
                "peer-cli",
                crate::VERSION.trim(),
                vec![],
            )
            .await?;
            let response = client.request("project.bot.list", json!({})).await?;
            let _ = client.disconnect().await;
            match response {
                Ok(val) if val.get("ok").and_then(Value::as_bool) == Some(true) => val
                    .get("items")
                    .filter(|v| v.is_array())
                    .cloned()
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "missing project.bot.list items")
                    }),
                Ok(_) | Err(_) => Err(io::Error::other("project.bot.list failed")),
            }
        })
        .await
        .ok()
        .and_then(Result::ok)
    })
    .ok()
    .flatten()
}

pub fn list_json(standalone: bool) -> io::Result<CliExit> {
    let Some(home) = data_home() else {
        writeln!(io::stderr(), "peer bots: data home unavailable")?;
        return Ok(CliExit::Runtime);
    };
    crate::core_rpc::report_memory_guard(&home)?;
    let force_standalone = standalone || env_truthy("PEER_STANDALONE");
    let payload = if !force_standalone && let Some(items) = try_list_via_daemon(&home) {
        items
    } else {
        let host = match NativeProjectHost::new(&home, crate::VERSION.trim(), None) {
            Ok(h) => h,
            Err(err) => {
                writeln!(io::stderr(), "peer bots: {}", err.code)?;
                return Ok(CliExit::Runtime);
            }
        };
        let payload = bot_list_json(&host);
        host.close();
        payload
    };
    let encoded = serde_json::to_string(&payload).map_err(io::Error::other)?;
    crate::finish_stdout(writeln!(
        io::stdout(),
        "{}",
        crate::text::escape_json_controls(&encoded)
    ))?;
    Ok(CliExit::Ok)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryPolicyCommand {
    workspace: String,
    change: Option<(&'static str, bool)>,
    json: bool,
    standalone: bool,
}

impl MemoryPolicyCommand {
    pub(crate) fn parse(args: &[String]) -> Option<Self> {
        let mut workspace = None;
        let mut change = None;
        let mut json = false;
        let mut standalone = false;
        let mut args = args.iter().map(String::as_str);
        while let Some(flag) = args.next() {
            match flag {
                "--workspace" if workspace.is_none() => workspace = Some(args.next()?.to_owned()),
                "--json" if !json => json = true,
                "--standalone" if !standalone => standalone = true,
                "--set" if change.is_none() => {
                    let key = match args.next()? {
                        "globalEnabled" | "memory.enabled" => "globalEnabled",
                        "projectEnabled" | "memoryEnabled" => "projectEnabled",
                        "autoCurate" | "memory.autoCurate" => "autoCurate",
                        "learnPreferences" | "memory.learnPreferences" => "learnPreferences",
                        _ => return None,
                    };
                    change = Some((key, args.next()?.parse().ok()?));
                }
                _ => return None,
            }
        }
        Some(Self {
            workspace: workspace?,
            change,
            json,
            standalone,
        })
    }
}

pub(crate) fn format_memory_policy(
    policy: &peer_project_agent::memory::policy::EffectiveMemoryPolicy,
) -> String {
    let state = |flag: Option<bool>| match flag {
        Some(true) => "on",
        Some(false) => "off",
        None => "unknown",
    };
    format!(
        "Memory v{} · Global {} · Project {} · Curate {} · Learn {} · Effective {} / {} / {} / {}{}",
        policy.policy_epoch,
        state(policy.global_enabled),
        state(policy.project_enabled),
        state(policy.raw_auto_curate),
        state(policy.raw_learn_preferences),
        state(Some(policy.use_memory)),
        state(Some(policy.collect_episodes)),
        state(Some(policy.auto_curate)),
        state(Some(policy.learn_preferences)),
        if policy.reason_codes.is_empty() {
            String::new()
        } else {
            format!(" · {}", policy.reason_codes.join(", "))
        },
    )
}

async fn daemon_policy(home: &Path, command: &MemoryPolicyCommand) -> io::Result<Option<Value>> {
    let connected = tokio::time::timeout(
        DAEMON_QUERY_TIMEOUT,
        DaemonClient::connect_data_home(home, "peer-cli", crate::VERSION.trim(), vec![]),
    )
    .await;
    let Ok(Ok(mut client)) = connected else {
        return Ok(None);
    };
    let read = client
        .request(
            "project.memory.policy",
            json!({"workspaceId": command.workspace}),
        )
        .await?
        .map_err(|error| io::Error::other(error.message))?;
    let value = if let Some((key, enabled)) = command.change {
        client.request(
            "project.memory.setSwitches",
            json!({
                "workspaceId": command.workspace,
                "expected": {"settingsRevision": read["policy"]["settingsRevision"], "profileRevision": read["policy"]["profileRevision"]},
                "patch": {key: enabled},
            }),
        ).await?.map_err(|error| io::Error::other(error.message))?
    } else {
        read["policy"].clone()
    };
    let _ = client.disconnect().await;
    Ok(Some(value))
}

pub fn memory_policy(command: MemoryPolicyCommand) -> io::Result<CliExit> {
    use peer_project_agent::memory::policy::{PolicyPatch, PolicyRevisions};
    let Some(home) = data_home() else {
        return Err(io::Error::other("data home unavailable"));
    };
    let daemon_value = if command.standalone || env_truthy("PEER_STANDALONE") {
        None
    } else {
        crate::cancellation::run(|_| daemon_policy(&home, &command))??
    };
    let result = if let Some(value) = daemon_value {
        value
    } else {
        let host =
            NativeProjectHost::new(&home, crate::VERSION.trim(), None).map_err(io::Error::other)?;
        let current = host.memory_policy(&command.workspace);
        if let Some((key, enabled)) = command.change {
            let patch: PolicyPatch =
                serde_json::from_value(json!({key: enabled})).map_err(io::Error::other)?;
            let revisions = PolicyRevisions {
                settings_revision: Some(current.settings_revision),
                profile_revision: Some(current.profile_revision),
            };
            serde_json::to_value(host.apply_memory_policy(&command.workspace, &patch, &revisions))
        } else {
            serde_json::to_value(current)
        }
        .map_err(io::Error::other)?
    };
    let encoded = if command.json {
        serde_json::to_string(&result)
    } else {
        serde_json::to_string_pretty(&result)
    }
    .map_err(io::Error::other)?;
    crate::finish_stdout(writeln!(
        io::stdout(),
        "{}",
        crate::text::escape_json_controls(&encoded)
    ))?;
    Ok(
        if result.is_null() || result["ok"] == false || result["policyEpoch"] == 0 {
            CliExit::Runtime
        } else {
            CliExit::Ok
        },
    )
}
