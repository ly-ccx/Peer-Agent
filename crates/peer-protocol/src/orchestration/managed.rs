//! Authenticated command routes. Owner DTOs and authority never enter this table.
use super::CONTROL;
use std::sync::LazyLock;

#[derive(Debug)]
pub struct ManagedAction {
    pub wire: &'static str,
    pub paths: Vec<Vec<&'static str>>,
}
impl ManagedAction {
    pub fn available(&self) -> bool {
        !self.paths.is_empty()
    }
}
pub static MANAGED: LazyLock<Vec<ManagedAction>> = LazyLock::new(|| {
    let mut routes: Vec<ManagedAction> = Vec::new();
    for d in CONTROL.iter() {
        let Some(wire) = d.mcp else { continue };
        if let Some(r) = routes.iter_mut().find(|r| r.wire == wire) {
            r.paths.push(d.path.clone());
        } else {
            routes.push(ManagedAction {
                wire,
                paths: vec![d.path.clone()],
            });
        }
    }
    routes
        .iter_mut()
        .find(|r| r.wire == "matter_read")
        .unwrap()
        .paths
        .insert(0, vec!["matter", "read"]);
    for (wire, path) in [
        ("group_list", "group list"),
        ("group_read", "group read"),
        ("group_create", "group create"),
        ("group_send", "group send"),
        ("bot_roster_list", "bot roster list"),
        ("bot_roster_upsert", "bot roster upsert"),
        ("bot_roster_remove", "bot roster remove"),
        ("workspace_read", "workspace read"),
        ("workspace_list", "workspace list"),
        ("workspace_search", "workspace search"),
        ("git_query", "git query"),
        ("readonly_exec", "readonly exec"),
        ("memory_read", "memory read"),
        ("memory_propose", "memory propose"),
        ("inter_bot_mail", "mail inter-bot"),
        ("global_bots_list", "global-bots list"),
        ("global_bot_inspect", "global-bots inspect"),
        ("global_bot_create", "global-bots create"),
        ("matter_dispatch", "matter dispatch"),
        ("matter_diagnostics", "matter diagnostics"),
        ("matter_post", "matter post"),
        ("matter_submit", "matter submit"),
    ] {
        routes.push(ManagedAction {
            wire,
            paths: vec![path.split_whitespace().collect()],
        });
    }
    routes.push(ManagedAction {
        wire: "commit_task_changes",
        paths: vec![vec!["matter", "commit"], vec!["worktree", "commit"]],
    });
    routes.push(ManagedAction {
        wire: "routine_manage",
        paths: ["list", "create", "update", "toggle", "delete", "run-now"]
            .into_iter()
            .map(|leaf| vec!["routine", leaf])
            .collect(),
    });
    routes.push(ManagedAction {
        wire: "browser_use",
        paths: vec![],
    });
    routes
});
pub fn managed_route(args: &[String]) -> Option<(&'static ManagedAction, &'static [&'static str])> {
    MANAGED.iter().find_map(|action| {
        action
            .paths
            .iter()
            .find(|path| {
                args.get(..path.len())
                    .is_some_and(|prefix| prefix == path.as_slice())
            })
            .map(|p| (action, p.as_slice()))
    })
}
