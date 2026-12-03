//! Adapter for the shared Core bootstrap and preference CAS.
use super::{BotShellState, InteractiveMode};
use peer_core_rpc::DaemonClient;
use peer_project_agent::{
    BotProfile, GlobalBotPreferences, GlobalBotPreferencesPatch, NativeProjectHost,
    global_bot_preferences, update_global_bot_preferences,
};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

async fn rpc(home: &Path, method: &str, params: Value) -> io::Result<Option<Value>> {
    let connection = tokio::time::timeout(
        Duration::from_millis(750),
        DaemonClient::connect_data_home(home, "peer-tui", crate::VERSION.trim(), vec![]),
    )
    .await;
    let mut client = match connection {
        Ok(Ok(client)) => client,
        Ok(Err(error))
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Ok(Err(error)) => return Err(error),
        Err(error) => return Err(io::Error::other(error)),
    };
    // Only fall back before sending a request. A lost response may follow a commit.
    let result = tokio::time::timeout(Duration::from_secs(3), client.request(method, params))
        .await
        .map_err(io::Error::other)?
        .and_then(|reply| reply.map_err(|error| io::Error::other(error.message)))?;
    if result["ok"] != true {
        return Err(io::Error::other(
            result["code"].as_str().unwrap_or("CORE_ERROR"),
        ));
    }
    Ok(Some(result))
}

fn preferences(value: &Value) -> io::Result<GlobalBotPreferences> {
    let malformed = || io::Error::other("INVALID_GLOBAL_BOT_PREFERENCES");
    Ok(GlobalBotPreferences {
        visible: value["visible"].as_bool().ok_or_else(malformed)?,
        pinned: value["pinned"].as_bool().ok_or_else(malformed)?,
        revision: value["revision"].as_str().ok_or_else(malformed)?.to_owned(),
    })
}

pub(super) async fn load(home: &Path) -> io::Result<GlobalBotPreferences> {
    match rpc(home, "project.bot.globalPreferences.get", json!({})).await? {
        Some(value) => preferences(&value),
        None => global_bot_preferences(home).map_err(io::Error::other),
    }
}

pub(super) async fn ensure(host: &NativeProjectHost) -> io::Result<String> {
    match rpc(host.data_home(), "project.bot.ensureGlobal", json!({})).await? {
        Some(value) => value["workspaceId"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| io::Error::other("INVALID_GLOBAL_BOT_IDENTITY")),
        None => host
            .ensure_global_bot()
            .map(|result| result.workspace_id)
            .map_err(io::Error::other),
    }
}

pub(super) async fn startup(
    host: &NativeProjectHost,
    workspace: &Path,
    mode: InteractiveMode,
    pref: Option<&GlobalBotPreferences>,
) -> io::Result<Option<(PathBuf, BotProfile)>> {
    if mode == InteractiveMode::Bots {
        return Ok(None);
    }
    if mode == InteractiveMode::Auto
        && let Some(entry) = host
            .registry()
            .find_by_path(&workspace.to_string_lossy())
            .ok()
            .flatten()
        && let Some(profile) = host
            .profiles()
            .read(&entry.workspace_id)
            .filter(BotProfile::is_active)
        && !profile.is_global()
    {
        return Ok(Some((PathBuf::from(entry.path), profile)));
    }
    if mode == InteractiveMode::Global || pref.is_some_and(|p| p.visible) {
        let id = ensure(host).await?;
        let entry = host
            .registry()
            .get(&id)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::other("GLOBAL_BOT_REGISTRY_MISSING"))?;
        let profile = host
            .profiles()
            .read(&id)
            .filter(|p| p.is_global() && p.is_active())
            .ok_or_else(|| io::Error::other("GLOBAL_BOT_PROFILE_MISSING"))?;
        return Ok(Some((PathBuf::from(entry.path), profile)));
    }
    Ok(None)
}

impl BotShellState<'_> {
    pub(super) async fn start_new_conversation(&mut self) {
        let zh = self.prefs.locale.is_zh();
        let Some(workspace) = self
            .active_workspace_id
            .as_deref()
            .filter(|_| self.active_is_global && self.matter_panel.is_chat())
        else {
            self.notice = Some(
                if zh {
                    "请在全局 Bot 中新开对话。"
                } else {
                    "Open the global bot to start a new conversation."
                }
                .to_owned(),
            );
            return;
        };
        let result = match rpc(
            &self.home,
            "project.bot.newConversation",
            json!({"workspaceId":workspace}),
        )
        .await
        {
            Ok(Some(reply)) => Ok(reply["created"] == true),
            Ok(None) => self
                .host
                .new_conversation(workspace)
                .map(|receipt| receipt.created)
                .map_err(io::Error::other),
            Err(error) => Err(error),
        };
        self.notice = match result {
            Ok(created) => {
                if created {
                    self.anchor.jump_to_latest();
                }
                self.refresh_snapshot(false);
                None
            }
            Err(error) => {
                let code = error.to_string();
                let message = if code == "BOT_TURN_IN_FLIGHT" {
                    if zh {
                        "请等当前回复或审批结束后再开新对话。"
                    } else {
                        "Wait for the current reply or approval before starting a new conversation."
                    }
                } else if zh {
                    "暂时无法新开对话。"
                } else {
                    "Could not start a new conversation."
                };
                Some(format!("{message} ({code})"))
            }
        };
    }

    pub(super) async fn toggle_global_preference(&mut self, index: usize) {
        let result = self.commit_global_preference(index).await;
        self.notice = match result {
            Ok(true) => ensure(&self.host).await.err().map(|error| {
                let label = if self.prefs.locale.is_zh() {
                    "已保存可见性，暂时无法打开全局 Bot"
                } else {
                    "Visibility saved. The global bot could not open"
                };
                format!("{label} ({error})")
            }),
            Ok(false) => None,
            Err(error) => {
                self.global_preferences = global_bot_preferences(&self.home).ok();
                Some(format!(
                    "{} ({error})",
                    if self.prefs.locale.is_zh() {
                        "未应用全局 Bot 设置"
                    } else {
                        "Global bot setting was not applied"
                    }
                ))
            }
        };
        self.refresh_bots();
    }

    async fn commit_global_preference(&mut self, index: usize) -> io::Result<bool> {
        let Some(current) = self.global_preferences.as_ref() else {
            return Err(io::Error::other("INVALID_SETTINGS"));
        };
        let visible = index == 0;
        let next = if visible {
            !current.visible
        } else {
            !current.pinned
        };
        let field = if visible { "visible" } else { "pinned" };
        let mut params = json!({"expectedRevision":current.revision});
        params[field] = next.into();
        let updated = match rpc(&self.home, "project.bot.globalPreferences.update", params).await? {
            Some(value) => preferences(&value)?,
            None => update_global_bot_preferences(
                &self.home,
                GlobalBotPreferencesPatch {
                    visible: visible.then_some(next),
                    pinned: (!visible).then_some(next),
                    expected_revision: current.revision.clone(),
                },
            )
            .map_err(io::Error::other)?,
        };
        self.global_preferences = Some(updated);
        Ok(visible && next)
    }
}
