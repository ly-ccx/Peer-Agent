//! One button can hand the *owner's current* subscription prompt to the OS.
//! Never accept a URL from a view, calendar link, document or model output.
use super::RuntimeBridge;
use crate::{rpc::OAuthSessionPhase, state_wave4::edits::Source};
use peer_contract::events::OAuthEvent;
use peer_core_rpc::subscription::accepts_prompt;
use std::time::Duration;

/// A prompt or receipt from an old Core connection cannot attest to a new one.
/// Leave the current account to the directory; never re-open the previous URL.
pub(crate) fn interrupted(s: &mut super::RuntimeSnapshot) {
    let Some(session) = s.oauth_session.as_mut().filter(|v| v.domain == "llm") else {
        return;
    };
    if session.pending() {
        session.clear_prompt();
        session.status = OAuthSessionPhase::CheckRequired;
    } else if session.status != OAuthSessionPhase::CheckRequired {
        s.oauth_session = None;
    }
}

/// A new read can establish the current channel state, never the success of a
/// past, indeterminate attempt. Only consume the exact receipt being reviewed.
pub(crate) fn reviewed(s: &mut super::RuntimeSnapshot, expected: &crate::rpc::OAuthSessionState) {
    if expected.domain != "llm"
        || s.oauth_session.as_ref() != Some(expected)
        || !s.connected
        || s.reconnecting
        || s.edits.uncertain
        || s.settings_domain_errors.contains_key("providers")
    {
        return;
    }
    let mut matching = s.providers.iter().filter(|p| expected.for_channel(p));
    let Some(row) = matching.next() else { return };
    if matching.next().is_some() {
        return;
    }
    match (expected.status, row.oauth_status.as_deref()) {
        (OAuthSessionPhase::CheckRequired, Some("connected" | "expired" | "disconnected"))
        | (OAuthSessionPhase::Completed, Some("expired" | "disconnected")) => {
            s.oauth_session = None
        }
        _ => {}
    }
}

#[derive(Clone)]
pub(crate) struct Click {
    pub source: Source,
    pub session: String,
    pub method: String,
    pub group: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Checking,
    Stale,
    Refused,
    Opened,
}
impl Outcome {
    pub(crate) fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Checking, true) => "正在核对登录请求…",
            (Self::Checking, false) => "Checking sign-in…",
            (Self::Stale, true) => "无法确认当前登录请求。请取消授权后重新登录。",
            (Self::Stale, false) => {
                "Cannot verify the current request. Cancel and start sign-in again."
            }
            (Self::Refused, true) => "系统未能打开登录页。请检查默认浏览器后再试。",
            (Self::Refused, false) => {
                "Could not open sign-in. Check your default browser and try again."
            }
            (Self::Opened, true) => "已请求系统打开浏览器，请在浏览器中完成授权。",
            (Self::Opened, false) => "Browser requested. Finish sign-in in your browser.",
        }
    }
}

impl RuntimeBridge {
    // The existing RPC is scoped to this connection and excludes cancelled sessions.
    async fn pending_subscription(&self, source: Source) -> Option<OAuthEvent> {
        #[cfg(test)]
        if self.read_client.get().is_none() {
            return fixture::pending();
        }
        let (rpc, worker) = self.read_client.get()?;
        let rpc = rpc.clone();
        if !self.snapshot.lock().is_ok_and(|s| source.valid(&rpc, &s)) {
            return None;
        }
        worker
            .spawn(async move {
                tokio::time::timeout(Duration::from_secs(3), rpc.llm_oauth_pending())
                    .await
                    .ok()?
                    .ok()?
            })
            .await
            .ok()?
    }

    fn verified_page(&self, click: &Click, event: OAuthEvent) -> Option<VerifiedPage> {
        let snapshot = self.snapshot.lock().ok()?;
        let s = &*snapshot;
        if !s.ready
            || !s.connected
            || s.reconnecting
            || s.edits.source != click.source
            || self
                .read_client
                .get()
                .is_some_and(|(rpc, _)| !click.source.valid(rpc, s))
            || click.session.is_empty()
            || click.group.is_empty()
        {
            return None;
        }
        let prompt = s.oauth_session.as_ref()?;
        let mut records = s.providers.iter().filter(|p| p.group_id == click.group);
        let p = records.next()?;
        let target = event.authorization_url?;
        if records.next().is_some()
            || !prompt.for_channel(p)
            || p.auth_method != click.method
            || prompt.status != OAuthSessionPhase::AwaitingAuthorization
            || prompt.session_id != click.session
            || event.session_id != click.session
            || event.provider_id.as_ref() != Some(&prompt.provider_or_server_id)
            || event.auth_method.as_ref() != Some(&p.auth_method)
            || event.flow.as_ref() != Some(&prompt.flow)
            || event.user_code != prompt.user_code
            || target != prompt.authorization_url
            || event.expires_at.as_ref().map(|t| t.as_display_string()) != prompt.expires_at
            || prompt.expires_at.as_ref().is_some_and(|t| {
                !chrono::DateTime::parse_from_rfc3339(t).is_ok_and(|t| t > chrono::Utc::now())
            })
            || (prompt.flow == "device"
                && (prompt.expires_at.is_none()
                    || prompt
                        .user_code
                        .as_ref()
                        .is_none_or(|v| v.trim().is_empty())))
            || !accepts_prompt(&click.method, &prompt.flow, &target)
        {
            return None;
        }
        Some(VerifiedPage(target))
    }

    pub(crate) async fn open_subscription(
        &self,
        click: Click,
        still_mounted: impl FnOnce() -> bool,
    ) -> Outcome {
        let Some(event) = self.pending_subscription(click.source).await else {
            return Outcome::Stale;
        };
        let Some(page) = self.verified_page(&click, event) else {
            return Outcome::Stale;
        };
        if !still_mounted() {
            return Outcome::Stale;
        }
        if crate::platform::subscription::open(page).await {
            Outcome::Opened
        } else {
            Outcome::Refused
        }
    }
}

pub(crate) struct VerifiedPage(String);
impl VerifiedPage {
    pub(crate) fn target(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
pub(crate) mod fixture {
    use super::*;
    use std::sync::Mutex;
    // The headless UI runs on a different thread. Tests hold the conversation harness lock.
    static OWNER: Mutex<(Option<OAuthEvent>, bool, usize)> = Mutex::new((None, false, 0));
    pub(crate) fn prepare(event: Option<OAuthEvent>, accept: bool) {
        *OWNER.lock().unwrap() = (event, accept, 0);
    }
    pub(super) fn pending() -> Option<OAuthEvent> {
        OWNER.lock().unwrap().0.clone()
    }
    pub(crate) fn handoff(target: &str) -> bool {
        let mut f = OWNER.lock().unwrap();
        assert!(f.0.as_ref().and_then(|e| e.authorization_url.as_deref()) == Some(target));
        f.2 += 1;
        f.1
    }
    pub(crate) fn count() -> usize {
        OWNER.lock().unwrap().2
    }
}
