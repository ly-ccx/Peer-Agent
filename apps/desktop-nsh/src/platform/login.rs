//! One click authorizes one exact Core-resolved terminal plan on this bridge.
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, process::Command, sync::Mutex};

#[derive(serde::Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Plan {
    instance_id: String,
    manifest_id: String,
    revision: u64,
    program: PathBuf,
    args: Vec<String>,
    env: BTreeMap<String, String>,
}
impl Plan {
    fn parse(v: Value) -> Option<Self> {
        let p: Self = serde_json::from_value(v).ok()?;
        if !p.program.is_absolute()
            || p.env.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "CLAUDE_CONFIG_DIR"
                        | "CODEX_HOME"
                        | "GEMINI_CLI_HOME"
                        | "PI_CODING_AGENT_DIR"
                        | "OPENCODE_CONFIG_DIR"
                        | "AGY_CONFIG_DIR"
                        | "ANTIGRAVITY_CONFIG_DIR"
                )
            })
            || p.args
                .iter()
                .chain(p.env.values())
                .map(String::as_str)
                .chain([p.program.to_str()?])
                .any(|x| x.chars().any(char::is_control))
        {
            return None;
        }
        Some(p)
    }
    fn command(&self) -> String {
        #[cfg(not(windows))]
        {
            let quote = |s: &str| format!("'{}'", s.replace('\'', "'\"'\"'"));
            self.env
                .iter()
                .map(|(k, v)| format!("{k}={}", quote(v)))
                .chain([quote(&self.program.to_string_lossy())])
                .chain(self.args.iter().map(|s| quote(s)))
                .collect::<Vec<_>>()
                .join(" ")
        }
        #[cfg(windows)]
        {
            let quote = |s: &str| format!("'{}'", s.replace('\'', "''"));
            let vars = self
                .env
                .iter()
                .map(|(k, v)| format!("$env:{k}={}; ", quote(v)))
                .collect::<String>();
            format!(
                "& {{ {vars}& {} {} }}",
                quote(&self.program.to_string_lossy()),
                self.args
                    .iter()
                    .map(|s| quote(s))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        }
    }
    fn open(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            // Script is fixed. Terminal receives a shell-quoted argument vector as data.
            Command::new("/usr/bin/osascript")
                .args([
                    "-e",
                    r#"on run argv
tell application "Terminal"
activate
do script (item 1 of argv)
end tell
end run"#,
                    "--",
                ])
                .arg(self.command())
                .output()
                .is_ok_and(|r| r.status.success())
        }
        #[cfg(target_os = "linux")]
        {
            Command::new("x-terminal-emulator")
                .arg("-e")
                .arg(&self.program)
                .args(&self.args)
                .envs(&self.env)
                .spawn()
                .is_ok()
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            Command::new(&self.program)
                .args(&self.args)
                .envs(&self.env)
                .creation_flags(0x10)
                .spawn()
                .is_ok()
        }
    }
}
#[derive(Default)]
pub(crate) struct Login {
    pending: Mutex<Option<Plan>>,
    pub(crate) reprobe: Mutex<Option<String>>,
}
impl Login {
    pub(crate) async fn preview(
        rpc: &crate::rpc::PeerRpcClient,
        id: &str,
        manifest: &str,
        revision: u64,
    ) -> Option<String> {
        let p = rpc
            .call::<peer_contract::registry::RuntimeLoginPlan>(
                &peer_contract::responses::LoginPlanParams {
                    instance_id: id.to_owned(),
                    expected_revision: revision,
                },
            )
            .await
            .ok()
            .and_then(|v| serde_json::to_value(v).ok())
            .and_then(Plan::parse)?;
        (p.instance_id == id && p.manifest_id == manifest && p.revision == revision)
            .then(|| p.command())
    }
    pub(crate) fn reviewed(&self, id: &str) {
        if let Ok(mut slot) = self.reprobe.lock()
            && slot.as_deref() == Some(id)
        {
            slot.take();
        }
    }
    fn consume(&self, input: Value) -> Option<Plan> {
        let candidate = Plan::parse(input)?;
        let mut pending = self.pending.lock().ok()?;
        if pending.as_ref() != Some(&candidate) {
            return None;
        }
        pending.take()
    }
    pub(crate) async fn reverse(&self, v: Value) -> Value {
        let Some(plan) = self.consume(v) else {
            return json!({"opened":false});
        };
        let opened = tokio::task::spawn_blocking(move || plan.open())
            .await
            .unwrap_or(false);
        json!({"opened":opened})
    }
    pub(crate) async fn run(
        &self,
        rpc: &crate::rpc::PeerRpcClient,
        b: &crate::state::RuntimeBridge,
        id: &str,
        manifest: &str,
        revision: u64,
        copy: bool,
    ) -> bool {
        let req = peer_contract::responses::LoginPlanParams {
            instance_id: id.to_owned(),
            expected_revision: revision,
        };
        let Some(mut plan) = rpc
            .call::<peer_contract::registry::RuntimeLoginPlan>(&req)
            .await
            .ok()
            .and_then(|v| serde_json::to_value(v).ok())
            .and_then(Plan::parse)
        else {
            return false;
        };
        if plan.instance_id != id
            || plan.manifest_id != manifest
            || plan.revision != revision
            || b.is_embedded_capture()
        {
            return false;
        }
        if copy {
            if let Ok(mut pending) = self.reprobe.lock() {
                *pending = Some(id.into());
            }
            b.send_ui_command(crate::state::AppCommand::CopyLogin(plan.command()));
            return true;
        }
        let Some(next) = revision.checked_add(1) else {
            return false;
        };
        plan.revision = next;
        {
            let Ok(mut slot) = self.pending.lock() else {
                return false;
            };
            if slot.is_some() {
                return false;
            }
            *slot = Some(plan);
        }
        let result = rpc
            .call::<peer_contract::registry::RuntimeOpenLoginTerminal>(&req)
            .await;
        if let Ok(mut p) = self.pending.lock() {
            p.take();
        }
        let opened = result.is_ok_and(|v| v.opened && v.revision == next && v.requires_reprobe);
        if opened && let Ok(mut pending) = self.reprobe.lock() {
            *pending = Some(id.into());
        }
        opened
    }
}
#[test]
fn exact_instance_once_and_quoted_paths() {
    let v = json!({"instanceId":"x","manifestId":"claude_code","program":if cfg!(windows){r"C:\Other Files\claude.exe"}else{"/Other Files/it's/.bin/claude"},"args":["auth","login"],"env":{},"revision":7});
    let p = Plan::parse(v.clone()).unwrap();
    #[cfg(unix)]
    assert_eq!(
        p.command(),
        r#"'/Other Files/it'"'"'s/.bin/claude' 'auth' 'login'"#
    );
    let login = Login::default();
    assert!(login.consume(v.clone()).is_none());
    *login.pending.lock().unwrap() = Some(p);
    for key in [
        "instanceId",
        "manifestId",
        "revision",
        "program",
        "args",
        "env",
    ] {
        let mut bad = v.clone();
        bad[key] = json!("other");
        assert!(login.consume(bad).is_none());
    }
    assert!(login.consume(v.clone()).is_some());
    assert!(login.consume(v).is_none());
}
