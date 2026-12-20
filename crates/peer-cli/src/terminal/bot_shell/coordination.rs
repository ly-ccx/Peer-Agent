//! Host adapter for the task detail coordination reducer. Reads are scoped and
//! serialized, with at most one queued interaction behind the current read.

use crate::bots::session::{decision_lines, item_lines, read_log, tui_page};
use crossterm::event::KeyEvent;
use peer_project_agent::get_session_projected;
use peer_protocol::CoordinationExchangeItem;
use peer_tui::coordination::{
    CoordinationInput, CoordinationLoad, CoordinationRequest, CoordinationResponse,
    CoordinationState, CoordinationView,
};
use serde_json::Value;
use std::{
    path::Path,
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;

type Response = CoordinationResponse<CoordinationExchangeItem, Value>;

#[derive(Default)]
pub(super) struct TaskCoordination {
    state: CoordinationState<CoordinationExchangeItem, Value>,
    active: Option<(CoordinationRequest, JoinHandle<Response>)>,
    queued: Option<CoordinationRequest>,
    epoch: Option<u64>,
    last_poll: Option<Instant>,
}

impl Drop for TaskCoordination {
    fn drop(&mut self) {
        if let Some((_, job)) = &self.active {
            job.abort();
        }
    }
}

impl TaskCoordination {
    pub(super) fn select(&mut self, home: &Path, workspace: &str, session: &str) {
        self.epoch = None;
        if let Some(request) = self.state.select(workspace, session) {
            self.schedule(home, request);
        }
    }

    pub(super) fn select_run(&mut self, home: &Path, workspace: &str, session: &str, epoch: u64) {
        self.epoch = Some(epoch);
        if let Some(request) = self.state.select_preview(workspace, session) {
            self.schedule(home, request);
        }
    }

    pub(super) fn leave(&mut self) {
        if self.state.has_scope() {
            self.state.leave();
        }
        self.queued = None;
    }

    pub(super) fn refresh(&mut self, home: &Path) {
        if self
            .last_poll
            .is_some_and(|last| last.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        if let Some(request) = self.state.refresh() {
            self.schedule(home, request);
        }
    }

    pub(super) fn handle_key(&mut self, home: &Path, key: KeyEvent, draft_empty: bool) -> bool {
        match self.state.handle_key(key, draft_empty) {
            CoordinationInput::Ignored => false,
            CoordinationInput::Redraw => {
                if !self.state.is_expanded() {
                    self.queued = None;
                }
                true
            }
            CoordinationInput::Load(request) => {
                self.schedule(home, request);
                true
            }
        }
    }

    fn schedule(&mut self, home: &Path, request: CoordinationRequest) {
        if self.active.is_some() {
            self.queued = Some(request);
            return;
        }
        self.last_poll = Some(Instant::now());
        let home = home.to_owned();
        let query = request.clone();
        let epoch = self.epoch;
        let job = tokio::task::spawn_blocking(move || load(&home, &query, epoch));
        self.active = Some((request, job));
    }

    pub(super) async fn receive(&mut self, home: &Path) -> bool {
        if !self
            .active
            .as_ref()
            .is_some_and(|(_, job)| job.is_finished())
        {
            return false;
        }
        let Some((request, job)) = self.active.take() else {
            return false;
        };
        let response = job.await.unwrap_or_else(|_| CoordinationResponse {
            page: None,
            decision: Err("coordination_read_failed".into()),
        });
        let redraw = self.state.apply(&request, response);
        if let Some(next) = self.queued.take() {
            self.schedule(home, next);
        }
        redraw
    }

    pub(super) fn view(&self, zh: bool) -> Option<CoordinationView> {
        self.state.view(
            |item| item_lines(item, zh),
            |decision, expanded| {
                let mut lines = decision_lines(decision, zh);
                if expanded {
                    lines.push(if zh {
                        "在命令行运行 peer bots session decide --help".into()
                    } else {
                        "For decision commands, run peer bots session decide --help".into()
                    });
                } else {
                    lines.truncate(1);
                }
                lines
            },
        )
    }
}

fn load(home: &Path, request: &CoordinationRequest, epoch: Option<u64>) -> Response {
    let page = (request.load != CoordinationLoad::Decision).then(|| {
        if let Some(cursor) = &request.scope_cursor {
            // Core revalidates scope/visibility before cached older rows may
            // survive a refresh. An expired cursor clears the cached snapshot.
            read_log(
                home,
                &request.workspace,
                &request.session,
                Some(cursor.clone()),
                Some(1),
                epoch,
            )?;
        }
        read_log(
            home,
            &request.workspace,
            &request.session,
            request.before_cursor.clone(),
            None,
            epoch,
        )
        .map(tui_page)
    });
    let decision = get_session_projected(home, &request.session, None)
        .filter(|session| session["workspaceId"] == request.workspace)
        .map(|session| {
            session
                .get("coordinationDecision")
                .filter(|d| epoch.is_none_or(|e| d["followUpEpoch"] == e))
                .cloned()
        })
        .ok_or_else(|| "out_of_scope".to_owned());
    CoordinationResponse { page, decision }
}
