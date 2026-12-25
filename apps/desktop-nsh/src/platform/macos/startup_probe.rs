//! Exercise live surfaces through the ordinary UI and worker queues in the
//! offscreen probe. Only counts and public section names leave the process.
use super::*;

pub(super) fn exercise(app: &NSApplication, bridge: &RuntimeBridge) {
    assert!(bridge.is_embedded_capture());
    let targets: Vec<(String, String)> = env::var("PEER_NSH_PROBE_MATTERS")
        .ok()
        .and_then(|input| serde_json::from_str(&input).ok())
        .unwrap_or_default();
    let wait = |ready: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            pump_run_loop(app, Duration::from_millis(120));
            if ready() || Instant::now() >= deadline {
                break;
            }
        }
    };
    bridge.send_ui_command(AppCommand::SetWorkPanelOpen(true));
    for bot in bridge.snapshot().bots.iter() {
        let ws = &bot.workspace_id;
        bridge.send_ui_command(AppCommand::SelectWorkspace(ws.clone()));
        bridge.send_worker_command(AppCommand::RequestConversation {
            workspace_id: ws.clone(),
            before: None,
        });
        bridge.send_worker_command(AppCommand::RequestProjection(ws.clone()));
        wait(&|| {
            let s = bridge.snapshot();
            s.projections.contains_key(ws) && s.conversations.contains_key(ws)
        });
        let s = bridge.snapshot();
        eprintln!(
            "PROBE_BOT projection={} conversation={} items={}",
            s.projections.contains_key(ws),
            s.conversations.contains_key(ws),
            s.projections.get(ws).map_or(0, |p| p.items.len())
        );
        for (_, id) in targets.iter().filter(|(w, _)| w == ws) {
            bridge.send_ui_command(AppCommand::SetRightPanelRoute(
                RightPanelRoute::MatterDetail(id.clone()),
            ));
            bridge.send_worker_command(AppCommand::LoadMatterDetail {
                workspace_id: ws.clone(),
                matter_id: id.clone(),
            });
            wait(&|| bridge.snapshot().matter_details.contains_key(id));
            if let Some(detail) = bridge.snapshot().matter_details.get(id) {
                eprintln!(
                    "PROBE_DETAIL runs={} activities={}",
                    detail.runs.len(),
                    detail.activities.len()
                );
                for run in &detail.runs {
                    bridge.send_ui_command(AppCommand::SetRightPanelRoute(
                        RightPanelRoute::TaskWorkspace {
                            matter_id: id.clone(),
                            run_id: run.run_id.clone(),
                        },
                    ));
                    pump_run_loop(app, Duration::from_millis(450));
                }
            }
            bridge.send_ui_command(AppCommand::SetRightPanelRoute(RightPanelRoute::Overview));
        }
    }
    for &section in SettingsSection::ALL {
        bridge.send_ui_command(AppCommand::OpenSettingsSection(section));
        pump_run_loop(app, Duration::from_millis(350));
        eprintln!("PROBE_SETTINGS section={}", section.id());
    }
    wait(&|| {
        bridge
            .snapshot()
            .security_state
            .computer_use_policy
            .is_some()
    });
    let s = bridge.snapshot();
    eprintln!(
        "PROBE_HYDRATION policy={} providers={} runtimes={} domain_errors={}",
        s.security_state.computer_use_policy.is_some(),
        s.providers.len(),
        s.runtime_catalog.loaded,
        s.settings_domain_errors.len()
    );
}
