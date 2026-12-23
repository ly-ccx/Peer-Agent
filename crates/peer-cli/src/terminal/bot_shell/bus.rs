//! Owner controls share the authenticated daemon's bus RPCs with Desktop.
use peer_core_rpc::DaemonClient;
use peer_protocol::bot_bus::{HostResourceKind, LeaseState, valid_id};
use peer_tui::{BotRowView, commands::BusCommand, frost::HostLeaseStatus, terminal_text};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{sync::watch, task::JoinHandle};

const IO_TIMEOUT: Duration = Duration::from_secs(3);

use peer_store::bot_bus_store::StoredLease as Lease;

#[derive(Clone)]
struct Snapshot {
    seq: u64,
    leases: Vec<Lease>,
    mutes: Vec<String>,
}

fn name<'a>(id: &'a str, bots: &'a [BotRowView]) -> &'a str {
    bots.iter()
        .find(|b| b.workspace_id == id)
        .map_or(id, |b| &b.display_name)
}

fn resource(kind: HostResourceKind, zh: bool) -> (String, String) {
    let (full, short) = match (kind, zh) {
        (HostResourceKind::GpuExclusive, true) => ("GPU 独占", "GPU"),
        (HostResourceKind::GpuExclusive, false) => ("GPU exclusive", "GPU"),
        (HostResourceKind::HeavyBuildSlots, true) => ("重型构建", "Build"),
        (HostResourceKind::HeavyBuildSlots, false) => ("Heavy build", "Build"),
        (HostResourceKind::AudioRealtime, true) => ("实时音频", "Audio"),
        (HostResourceKind::AudioRealtime, false) => ("Realtime audio", "Audio"),
        (HostResourceKind::DesktopForeground, true) => ("桌面前台", "前台"),
        (HostResourceKind::DesktopForeground, false) => ("Desktop foreground", "Desktop"),
        (HostResourceKind::LocalPort(port), true) => {
            return (format!("端口 {port}"), format!(":{port}"));
        }
        (HostResourceKind::LocalPort(port), false) => {
            return (format!("Port {port}"), format!(":{port}"));
        }
    };
    (full.into(), short.into())
}

fn remaining(lease: &Lease) -> u64 {
    let at = peer_project_agent::bot_bus::now();
    let deadline = if lease.state == LeaseState::Draining {
        lease.expires.min(lease.drain_until)
    } else {
        lease.expires
    };
    (deadline.saturating_sub(at).max(0) as u64).div_ceil(1000)
}

pub(super) struct Badge<'a> {
    resource: String,
    short: String,
    holder: &'a str,
    lease: &'a Lease,
}

impl Badge<'_> {
    pub(super) fn view(&self) -> HostLeaseStatus<'_> {
        HostLeaseStatus {
            resource: &self.resource,
            short_resource: &self.short,
            holder: self.holder,
            remaining_seconds: remaining(self.lease),
            draining: self.lease.state == LeaseState::Draining,
        }
    }
}

async fn connect(home: &Path) -> io::Result<DaemonClient> {
    tokio::time::timeout(
        Duration::from_millis(750),
        DaemonClient::connect_data_home(home, "peer-tui", crate::VERSION.trim(), vec![]),
    )
    .await
    .map_err(io::Error::other)?
}

async fn request(client: &mut DaemonClient, method: &str, params: Value) -> io::Result<Value> {
    let value = client
        .request_with_timeout(method, params, IO_TIMEOUT)
        .await?
        .map_err(|error| io::Error::other(error.message))?;
    if value["ok"] != true {
        return Err(io::Error::other(
            value["code"].as_str().unwrap_or("CORE_ERROR"),
        ));
    }
    Ok(value)
}

async fn snapshot(client: &mut DaemonClient) -> io::Result<Snapshot> {
    let value = request(client, "lease.list", json!({})).await?;
    Ok(Snapshot {
        seq: value["seq"]
            .as_u64()
            .ok_or_else(|| io::Error::other("INVALID_BUS_CURSOR"))?,
        leases: serde_json::from_value(value["leases"].clone()).map_err(io::Error::other)?,
        mutes: serde_json::from_value(value["mutes"].clone()).map_err(io::Error::other)?,
    })
}

async fn observe(home: PathBuf, output: watch::Sender<Option<Snapshot>>) {
    loop {
        if let Ok(mut client) = connect(&home).await {
            while let Ok(value) = snapshot(&mut client).await {
                if output.send(Some(value)).is_err() {
                    return;
                }
                // The daemon may close a socket without reporting a notification. A
                // periodic authoritative list doubles as reconnect detection.
                loop {
                    match client.next_notification(Duration::from_secs(10)).await {
                        Ok(Some((method, event))) => {
                            if method == "lease.changed"
                                || (method == "bus.event" && event["kind"] == "mute_changed")
                            {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(_) => {
                            let _ = output.send(None);
                            break;
                        }
                    }
                }
            }
        }
        if output.send(None).is_err() {
            return;
        }
        tokio::time::sleep(IO_TIMEOUT).await;
    }
}

pub(super) struct BusPanel {
    updates: watch::Receiver<Option<Snapshot>>,
    observer: JoinHandle<()>,
    state: Option<Snapshot>,
    listed: Vec<Lease>,
    pub(super) report: Option<Vec<String>>,
    pub(super) scroll: u16,
}

impl Drop for BusPanel {
    fn drop(&mut self) {
        self.observer.abort();
    }
}

impl BusPanel {
    pub(super) fn new(home: &Path) -> Self {
        let (output, updates) = watch::channel(None);
        Self {
            updates,
            observer: tokio::spawn(observe(home.to_owned(), output)),
            state: None,
            listed: Vec::new(),
            report: None,
            scroll: 0,
        }
    }

    pub(super) fn refresh(&mut self) -> bool {
        if !self.updates.has_changed().unwrap_or(false) {
            return false;
        }
        let update = self.updates.borrow_and_update().clone();
        if update
            .as_ref()
            .zip(self.state.as_ref())
            .is_some_and(|(new, old)| new.seq < old.seq)
        {
            return false;
        }
        self.state = update;
        true
    }

    pub(super) fn badge<'a>(&'a self, bots: &'a [BotRowView], zh: bool) -> Option<Badge<'a>> {
        let lease = self.state.as_ref()?.leases.first()?;
        let (resource, short) = resource(lease.resource, zh);
        Some(Badge {
            resource,
            short,
            holder: name(&lease.holder, bots),
            lease,
        })
    }

    pub(super) fn muted(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|state| state.mutes.iter().any(|id| id == "*"))
    }

    pub(super) async fn command(
        &mut self,
        home: &Path,
        bots: &[BotRowView],
        command: BusCommand,
        zh: bool,
    ) {
        let result = self.execute(home, bots, command, zh).await;
        self.scroll = 0;
        self.report = Some(match result {
            Ok(lines) => lines,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || error.to_string() == "DAEMON_REQUIRED" =>
            {
                vec![
                    if zh {
                        "需要连接本地常驻 Daemon 才能查看或控制跨 Bot 总线。"
                    } else {
                        "Connect to the local Core daemon to view or control the inter-bot bus."
                    }
                    .into(),
                ]
            }
            Err(error) => vec![format!(
                "{} {}",
                if zh {
                    "Core 未确认操作 ·"
                } else {
                    "Core did not confirm the operation ·"
                },
                terminal_text(&error.to_string())
            )],
        });
    }

    async fn execute(
        &mut self,
        home: &Path,
        bots: &[BotRowView],
        command: BusCommand,
        zh: bool,
    ) -> io::Result<Vec<String>> {
        let mut client = connect(home).await?;
        let current = snapshot(&mut client).await?;
        self.state = Some(current.clone());
        match command {
            BusCommand::List => {
                self.listed.clone_from(&current.leases);
                let mut lines = Vec::new();
                for (index, lease) in current.leases.iter().enumerate() {
                    let second = remaining(lease);
                    let label = resource(lease.resource, zh).0;
                    let holder = name(&lease.holder, bots);
                    let state = match (lease.state, zh) {
                        (LeaseState::Draining, true) => "清场中",
                        (LeaseState::Draining, false) => "Draining",
                        (_, true) => "活跃",
                        (_, false) => "Active",
                    };
                    lines.push(format!(
                        "{}. {label} · {holder} · {state} {:02}:{:02}",
                        index + 1,
                        second / 60,
                        second % 60
                    ));
                    lines.push(format!("   {} #{}", lease.id, lease.token));
                }
                if current.leases.is_empty() {
                    lines.push(
                        if zh {
                            "暂无活跃租约"
                        } else {
                            "No active host leases"
                        }
                        .into(),
                    );
                }
                lines.push(mutes_line(&current.mutes, zh));
                let trace = request(
                    &mut client,
                    "bus.trace",
                    json!({"after":current.seq.saturating_sub(10),"limit":10}),
                )
                .await?;
                lines.push(
                    if zh {
                        "最近协调记录"
                    } else {
                        "Recent coordination"
                    }
                    .into(),
                );
                if let Some(events) = trace["events"].as_array() {
                    for event in events.iter().rev() {
                        lines.push(format!(
                            "#{} {} · {}",
                            event["seq"].as_u64().unwrap_or_default(),
                            event["kind"].as_str().unwrap_or_default(),
                            name(event["bot"].as_str().unwrap_or_default(), bots)
                        ));
                    }
                }
                Ok(lines)
            }
            BusCommand::Release { target, token } => {
                let named = if valid_id(&target) {
                    Some((
                        target.as_str(),
                        current
                            .leases
                            .iter()
                            .find(|l| l.id == target)
                            .map(|l| l.token),
                    ))
                } else {
                    target
                        .parse::<usize>()
                        .ok()
                        .and_then(|index| index.checked_sub(1))
                        .and_then(|index| self.listed.get(index))
                        .map(|lease| (lease.id.as_str(), Some(lease.token)))
                };
                let (id, generation) = named
                    .and_then(|(id, generation)| token.or(generation).map(|token| (id, token)))
                    .ok_or_else(|| {
                        io::Error::other(if zh {
                            "请先用 /leases 查看租约 ID、序号和代次。"
                        } else {
                            "Use /leases to look up the lease ID, index and token."
                        })
                    })?;
                let result = request(
                    &mut client,
                    "lease.force_release",
                    json!({"leaseId":id,"fencingToken":generation}),
                )
                .await?;
                let released = result["released"] == true;
                let label = match (released, zh) {
                    (true, true) => "Core 已释放租约",
                    (true, false) => "Core released the lease",
                    (false, true) => "Core 未释放租约",
                    (false, false) => "Core declined the release",
                };
                self.state = snapshot(&mut client).await.ok();
                Ok(vec![format!("{label} · {id} #{generation}")])
            }
            BusCommand::Mute { bot, enabled } => {
                if bot
                    .as_deref()
                    .is_some_and(|id| !peer_project_agent::is_uuid_v4(id))
                {
                    return Err(io::Error::other(if zh {
                        "需要 Bot UUID。"
                    } else {
                        "A bot UUID is required."
                    }));
                }
                let muted = enabled.unwrap_or_else(|| {
                    !current
                        .mutes
                        .iter()
                        .any(|id| id == bot.as_deref().unwrap_or("*"))
                });
                let args = match bot {
                    Some(bot) => json!({"botId":bot,"muted":muted}),
                    None => json!({"muted":muted}),
                };
                let result = request(&mut client, "bus.set_mute", args).await?;
                let mutes: Vec<String> =
                    serde_json::from_value(result["mutes"].clone()).map_err(io::Error::other)?;
                self.state = snapshot(&mut client).await.ok();
                Ok(vec![mutes_line(&mutes, zh)])
            }
        }
    }
}

fn mutes_line(mutes: &[String], zh: bool) -> String {
    let mut mutes: Vec<_> = mutes.iter().map(String::as_str).collect();
    mutes.sort_unstable();
    let label = if zh {
        "Core 静音列表"
    } else {
        "Core mute list"
    };
    if mutes.is_empty() {
        format!("{label} · {}", if zh { "未静音" } else { "No mutes" })
    } else {
        format!("{label} · {}", mutes.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_core_rpc::{CoreServerConfig, DaemonOptions, serve_daemon};
    use peer_project_agent::{
        BotProfileStore, CreateBotProfile, ProjectRegistry,
        bot_bus::{BotBus, HostResourceLease},
    };
    use peer_runtime::CancellationToken;

    #[tokio::test]
    async fn bus_controls_use_core_receipts_and_preserve_the_listed_generation() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("bot");
        std::fs::create_dir(&dir).unwrap();
        let bot = ProjectRegistry::new(home.path())
            .register(dir.to_str().unwrap(), None)
            .unwrap()
            .workspace_id;
        BotProfileStore::new(home.path())
            .create(&CreateBotProfile {
                workspace_id: &bot,
                display_name: "Build bot",
                managed: false,
                agent_conversation_id: &uuid::Uuid::new_v4().to_string(),
                avatar_salt: "bus",
            })
            .unwrap();
        let shutdown = CancellationToken::new();
        let (ready, wait) = tokio::sync::oneshot::channel();
        let daemon = tokio::spawn(serve_daemon(
            CoreServerConfig::new(crate::VERSION.trim(), home.path().into()),
            DaemonOptions::default(),
            shutdown.clone(),
            Some(Box::new(move |_| {
                let _ = ready.send(());
            })),
        ));
        tokio::time::timeout(IO_TIMEOUT, wait)
            .await
            .unwrap()
            .unwrap();

        // Descriptor publication only guarantees transport availability. The
        // first lease RPC waits for recovery of the previous generation.
        let mut ready_client = connect(home.path()).await.unwrap();
        assert!(snapshot(&mut ready_client).await.unwrap().leases.is_empty());
        drop(ready_client);
        let bus = BotBus::open(home.path()).unwrap();
        let result = HostResourceLease(&bus)
            .request(&bot, "build", HostResourceKind::GpuExclusive, 60_000, false)
            .unwrap();
        assert_eq!(result["lease"]["state"], "active");
        let mut panel = BusPanel::new(home.path());
        let list = panel
            .execute(home.path(), &[], BusCommand::List, false)
            .await
            .unwrap();
        assert!(list.iter().any(|line| line.contains("lease_granted")));

        let release = BusCommand::Release {
            target: "1".into(),
            token: None,
        };
        let report = panel
            .execute(home.path(), &[], release.clone(), false)
            .await
            .unwrap();
        assert!(report[0].starts_with("Core released the lease"));
        let replacement = HostResourceLease(&bus)
            .request(&bot, "next", HostResourceKind::GpuExclusive, 60_000, false)
            .unwrap();
        assert_eq!(replacement["lease"]["state"], "active");
        let report = panel
            .execute(home.path(), &[], release, false)
            .await
            .unwrap();
        assert!(report[0].starts_with("Core declined the release"));

        panel
            .execute(
                home.path(),
                &[],
                BusCommand::Mute {
                    bot: None,
                    enabled: Some(true),
                },
                false,
            )
            .await
            .unwrap();
        let report = panel
            .execute(
                home.path(),
                &[],
                BusCommand::Mute {
                    bot: Some(bot.clone()),
                    enabled: None,
                },
                false,
            )
            .await
            .unwrap();
        assert!(report[0].contains(&bot));
        assert!(report[0].contains('*'));
        let mut client = connect(home.path()).await.unwrap();
        let active = snapshot(&mut client).await.unwrap();
        assert_eq!(active.leases[0].id, replacement["lease"]["id"]);
        assert_eq!(active.mutes.len(), 2);
        drop(client);
        drop(panel);
        shutdown.cancel();
        tokio::time::timeout(IO_TIMEOUT, daemon)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}
