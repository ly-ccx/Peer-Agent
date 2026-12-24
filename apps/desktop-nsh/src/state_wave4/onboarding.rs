//! Isolated presentation states for the offscreen host and interaction tests.
use super::*;
use serde_json::json;
pub(crate) fn prepare(s: &mut RuntimeSnapshot, suite: &str) {
    apply_wave4_verification_fixture(s);
    let d = &mut s.runtime_directory;
    catalog_fixture(d);
    d.entries.clear();
    d.configured.clear();
    d.revision = 37;
    let cold = suite.contains("-cold-");
    for (id, name, version, state, label, reason) in [
        (
            "omp",
            "OMP",
            "19.8.9",
            "auth_required",
            "需配置",
            "runtime_auth_required",
        ),
        (
            "pi",
            "Pi",
            "0.0.35",
            "error",
            "缺少依赖",
            "runtime_missing_companion_cli",
        ),
        (
            "opencode",
            "OpenCode",
            "2.6.6",
            "unconfigured",
            "待启用",
            "",
        ),
        (
            "cursor_agent",
            "Cursor Agent",
            "2026.12.15",
            "error",
            "连接异常",
            "acp_session_new · runtime_acp_internal_error",
        ),
        ("codex", "Codex CLI", "0.179.0", "ready", "已就绪", ""),
        (
            "claude_code",
            "Claude Code",
            "2.1.71",
            "ready",
            "已就绪",
            "",
        ),
        ("gemini_cli", "Gemini CLI", "0.31.0", "ready", "已就绪", ""),
        (
            "antigravity_acp",
            "Google Antigravity",
            "1.6.2",
            "ready",
            "已就绪",
            "",
        ),
    ] {
        let probing = cold && matches!(id, "omp" | "pi" | "cursor_agent");
        let ready = state == "ready";
        let iid = format!("local:{id}");
        let path = match id {
            "omp" => "/Users/demo/.peer-agent/runtimes/managed/omp/19.8.9/omp".into(),
            "cursor_agent" => "/Users/demo/.local/bin/cursor-agent".into(),
            "pi" => "/opt/homebrew/bin/pi-acp".into(),
            _ => format!("/opt/homebrew/bin/{id}"),
        };
        if state != "unconfigured" {
            d.configured.push(serde_json::from_value(json!({"instanceId":iid,"manifestId":id,"displayName":name,"enabled":true,"authMode":"byos","launchArgs":[]})).unwrap());
        }
        d.guides.entry(id.into()).or_default().login_hint = Some("login".into());
        d.entries.push(RuntimeDirectoryEntry {
            instance_id: iid,
            kind: if matches!(id, "codex" | "claude_code") {
                id
            } else {
                "acp"
            }
            .into(),
            acp_product_id: (!matches!(id, "codex" | "claude_code")).then(|| id.into()),
            display_name: name.into(),
            version_label: if probing { "" } else { version }.into(),
            protocol_label: "ACP".into(),
            probe_state: if probing { "probing" } else { state }.into(),
            status_label: if probing { "正在检测" } else { label }.into(),
            auth_mode_label: "使用引擎账号".into(),
            account_status: if id == "cursor_agent" && !probing {
                "authenticated"
            } else {
                "unknown"
            }
            .into(),
            diagnostic: (!probing && !reason.is_empty()).then(|| reason.into()),
            command_preview: match id {
                "omp" => Some(format!("'{path}'")),
                "cursor_agent" => Some(format!("'{path}' login")),
                _ => None,
            },
            binary_path: Some(path.clone()),
            resolved_path: Some(path),
            managed_install_supported: true,
            admitted: ready,
            models: if ready {
                (1..=if id == "codex" { 9 } else { 4 })
                    .map(|i| format!("{name} {i}"))
                    .collect()
            } else {
                vec![]
            },
            is_default: id == "codex",
            ..Default::default()
        });
    }
    d.default_instance_id = "local:codex".into();
    let selected = if suite.contains("-pi-") {
        1
    } else if suite.contains("-opencode-") {
        2
    } else if suite.contains("-cursor-") {
        3
    } else {
        0
    };
    d.entries.swap(0, selected);
}

#[test]
fn r30_probe_is_sparse_and_invalidated_by_login_or_config_changes() {
    let mut s = RuntimeSnapshot::default();
    prepare(&mut s, "-cold-");
    let id = "local:omp";
    let mut d = s.runtime_directory.clone();
    d.entries[0].admitted = true;
    d.entries[0].probe_state = "ready".into();
    d.entries[1].admitted = true;
    let mut stale = d.clone();
    stale.configured.clear();
    merge_probe(&mut s, stale, Default::default(), id);
    assert!(!s.runtime_directory.entries[0].admitted);
    s.installation = Some(Installation::Failed("omp".into(), "probe".into()));
    s.install_log.probe_target = Some(id.into());
    merge_probe(&mut s, d.clone(), Default::default(), id);
    assert!(
        s.installation.is_none()
            && s.runtime_directory.entries[0].admitted
            && !s.runtime_directory.entries[1].admitted
    );
    login_dispatched(&mut s, id, 37);
    merge_probe(&mut s, d, Default::default(), id);
    assert!(!s.runtime_directory.entries[0].admitted);
    assert_eq!(s.runtime_directory.entries[0].probe_state, "awaiting_login");
    assert!(s.probing_instance.is_none());
}
