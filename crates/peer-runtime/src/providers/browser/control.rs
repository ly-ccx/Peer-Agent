//! Transient choices made by a local human. A choice becomes executable only
//! through a subsequent one-time browser_session tool admission for the same owner.
use super::*;
use peer_browser::{
    explicit_attach::{ExternalInstance, SelectedTab},
    named_profile::ProfileCatalog,
};
use peer_protocol::browser::BrowserControl;
use std::collections::HashMap;
use tokio::time::Instant;

pub(super) enum Choice {
    Named(String),
    Attached(SelectedTab),
}
enum State {
    Discovering(CancellationToken),
    Instance(ExternalInstance),
    Choice(Choice),
    Running(CancellationToken),
}
struct Entry {
    owner: Owner,
    home: PathBuf,
    expires: Instant,
    details: Value,
    state: State,
    reservation: Option<(String, Option<String>)>,
    assigned: bool,
    turn: Option<String>,
    profile: Option<String>,
}
type Entries = HashMap<String, Entry>;
static ENTRIES: LazyLock<Mutex<Entries>> = LazyLock::new(Mutex::default);
fn fresh_id() -> String {
    uuid::Uuid::new_v4().to_string()
}
fn save(
    home: &Path,
    owner: &Owner,
    state: State,
    details: Value,
    expires: Instant,
) -> Result<String, BrowserError> {
    save_with_id(home, owner, state, details, expires, fresh_id())
}
fn save_with_id(
    home: &Path,
    owner: &Owner,
    state: State,
    details: Value,
    expires: Instant,
    id: String,
) -> Result<String, BrowserError> {
    let mut all = ENTRIES.lock().map_err(|_| BrowserError::Disconnected)?;
    all.retain(|_, e| e.expires > Instant::now());
    if all.len() >= 128 || all.contains_key(&id) {
        return Err(BrowserError::Busy);
    }
    all.insert(
        id.clone(),
        Entry {
            owner: owner.clone(),
            home: home.into(),
            expires,
            details,
            state,
            reservation: None,
            assigned: false,
            turn: None,
            profile: None,
        },
    );
    let key = id.clone();
    tokio::spawn(async move {
        tokio::time::sleep_until(expires).await;
        if let Ok(mut map) = ENTRIES.lock()
            && map.get(&key).is_some_and(|e| e.expires == expires)
        {
            map.remove(&key);
        }
    });
    Ok(id)
}
// If the RPC future is dropped before publishing its instance, release its slot immediately.
struct PendingDiscovery {
    id: String,
    expires: Instant,
    completed: bool,
}
impl Drop for PendingDiscovery {
    fn drop(&mut self) {
        if !self.completed
            && let Ok(mut map) = ENTRIES.lock()
            && map.get(&self.id).is_some_and(|e| {
                e.expires == self.expires && matches!(e.state, State::Discovering(_))
            })
        {
            map.remove(&self.id);
        }
    }
}
fn remove(
    home: &Path,
    owner: &Owner,
    id: &str,
    eligible: impl Fn(&Entry) -> bool,
) -> Result<Entry, BrowserError> {
    let mut all = ENTRIES.lock().map_err(|_| BrowserError::Disconnected)?;
    if !all.get(id).is_some_and(|e| {
        e.owner == *owner && e.home == home && e.expires > Instant::now() && eligible(e)
    }) {
        return Err(BrowserError::TargetKindUnavailable);
    }
    all.remove(id).ok_or(BrowserError::TargetKindUnavailable)
}
// A queue ID is a restriction, never a grant. An assignment exists only in the
// daemon process that owns the live websocket. Its turn guard survives revocation
// so a later browser_session call cannot fall back to a newly launched target.
type TurnKey = (PathBuf, String, String);
static PINS: LazyLock<Mutex<HashMap<TurnKey, String>>> = LazyLock::new(Mutex::default);
pub struct AttachedTurn(TurnKey);
impl Drop for AttachedTurn {
    fn drop(&mut self) {
        if let Ok(mut pins) = PINS.lock() {
            pins.remove(&self.0);
        }
    }
}
fn live_attachment(entry: &Entry) -> bool {
    entry.expires > Instant::now()
        && match &entry.state {
            State::Choice(Choice::Attached(tab)) => !tab.connection().is_cancelled(),
            State::Running(stop) => {
                entry.details["targetKind"] == "explicit_attach" && !stop.is_cancelled()
            }
            _ => false,
        }
}
pub fn assign_input(
    home: &Path,
    owner: &Owner,
    id: &str,
    generation: u64,
) -> Result<(), BrowserError> {
    let mut all = ENTRIES.lock().map_err(|_| BrowserError::Disconnected)?;
    let entry = all
        .get_mut(id)
        .filter(|e| {
            e.home == home
                && e.owner == *owner
                && live_attachment(e)
                && e.details["connectionGeneration"].as_u64() == Some(generation)
                && e.turn.is_none()
                && e.reservation.is_none()
        })
        .ok_or(BrowserError::TargetKindUnavailable)?;
    entry.assigned = true;
    Ok(())
}
pub fn bind_turn(
    home: &Path,
    workspace: &str,
    conversation: &str,
    turn: &str,
    anchors: &[String],
) -> Result<Option<AttachedTurn>, &'static str> {
    let Some(id) = anchors.iter().find_map(|s| {
        s.strip_prefix("input-")?
            .strip_prefix(peer_protocol::browser::ATTACH_INPUT_PREFIX)
    }) else {
        return Ok(None);
    };
    if anchors.len() != 1 {
        return Err("BROWSER_ATTACH_MIXED_INPUTS");
    }
    let mut all = ENTRIES.lock().map_err(|_| "BROWSER_DISCONNECTED")?;
    let entry = all
        .get_mut(id)
        .filter(|e| {
            e.assigned
                && e.turn.is_none()
                && e.home == home
                && e.owner.bot == workspace
                && e.owner.conversation == conversation
                && live_attachment(e)
        })
        .ok_or("BROWSER_ATTACH_SELECTION_EXPIRED")?;
    let key = (home.to_owned(), conversation.to_owned(), turn.to_owned());
    let mut pins = PINS.lock().map_err(|_| "BROWSER_DISCONNECTED")?;
    if pins.contains_key(&key) {
        return Err("BROWSER_ATTACH_TURN_ALREADY_BOUND");
    }
    entry.turn = Some(turn.to_owned());
    pins.insert(key.clone(), id.into());
    Ok(Some(AttachedTurn(key)))
}
pub(crate) fn check_turn(
    home: &Path,
    conversation: &str,
    turn: &str,
    capability: &str,
    args: &Value,
) -> Result<(), HostError> {
    let error = HostError("browser_attach_scope_changed");
    let selection = PINS
        .lock()
        .map_err(|_| error)?
        .get(&(home.to_owned(), conversation.to_owned(), turn.to_owned()))
        .cloned();
    if let Some(id) = selection {
        let all = ENTRIES.lock().map_err(|_| error)?;
        let entry = all.get(&id).filter(|e| live_attachment(e)).ok_or(error)?;
        if args["targetKey"].as_str().unwrap_or("page") != entry.owner.target_key {
            return Err(error);
        }
        if capability == "local.browser.session" && args["action"] == "open" {
            if args["targetKind"] != "explicit_attach" || args["selectionId"] != id {
                return Err(error);
            }
        } else if !entry.profile.as_ref().is_some_and(|profile| {
            (capability == "local.browser.session" || args["profileId"] == *profile)
                && super::bound_target_kind(home, entry.owner.clone(), profile)
                    == Some(TargetKind::ExplicitAttach)
        }) {
            return Err(error);
        }
    }
    Ok(())
}
pub(crate) struct SelectionReview {
    id: String,
    call: String,
    pub details: Value,
}
impl SelectionReview {
    pub(crate) fn reserve(
        home: &Path,
        owner: &Owner,
        id: &str,
        kind: TargetKind,
        call: &str,
        turn: &str,
    ) -> Result<Self, HostError> {
        let error = HostError("browser_selection_unavailable");
        let mut all = ENTRIES.lock().map_err(|_| error)?;
        let entry = all
            .get_mut(id)
            .filter(|e| {
                e.home == home
                    && e.owner == *owner
                    && e.expires > Instant::now()
                    && e.reservation.is_none()
                    && (!e.assigned || e.turn.as_deref() == Some(turn))
            })
            .ok_or(error)?;
        if !matches!(
            (&entry.state, kind),
            (
                State::Choice(Choice::Attached(_)),
                TargetKind::ExplicitAttach
            ) | (State::Choice(Choice::Named(_)), TargetKind::ManagedIsolated)
        ) {
            return Err(error);
        }
        entry.reservation = Some((call.into(), None));
        let mut details = entry.details.clone();
        details["ownerBotId"] = json!(owner.bot);
        details["conversationId"] = json!(owner.conversation);
        details["selectionId"] = json!(id);
        Ok(Self {
            id: id.into(),
            call: call.into(),
            details,
        })
    }
    pub(crate) fn approve(&self, grant: &str) -> Result<(), HostError> {
        let error = HostError("browser_selection_unavailable");
        let mut all = ENTRIES.lock().map_err(|_| error)?;
        let entry = all
            .get_mut(&self.id)
            .filter(|e| e.expires > Instant::now())
            .ok_or(error)?;
        let (_, receipt) = entry
            .reservation
            .as_mut()
            .filter(|(call, _)| *call == self.call)
            .ok_or(error)?;
        *receipt = Some(grant.into());
        Ok(())
    }
}
impl Drop for SelectionReview {
    fn drop(&mut self) {
        // A successful claim takes over socket ownership. Until then every
        // denial or early return, including after admission, drops the choice.
        if let Ok(mut all) = ENTRIES.lock()
            && all.get(&self.id).is_some_and(|e| {
                matches!(e.state, State::Choice(_))
                    && e.reservation
                        .as_ref()
                        .is_some_and(|(call, _)| call == &self.call)
            })
            && let Some(entry) = all.remove(&self.id)
            && let State::Choice(Choice::Attached(tab)) = entry.state
        {
            tab.disconnect();
        }
    }
}

pub(super) fn claim(
    home: &Path,
    owner: &Owner,
    id: &str,
    kind: TargetKind,
    call: &str,
    grant: &str,
) -> Result<Choice, BrowserError> {
    let mut all = ENTRIES.lock().map_err(|_| BrowserError::Disconnected)?;
    let e = all
        .get_mut(id)
        .filter(|e| e.home == home && e.owner == *owner && e.expires > Instant::now())
        .ok_or(BrowserError::TargetKindUnavailable)?;
    if !e
        .reservation
        .as_ref()
        .is_some_and(|(c, g)| c == call && g.as_deref() == Some(grant))
    {
        return Err(BrowserError::OriginDenied);
    }
    let control = match &e.state {
        State::Choice(Choice::Attached(tab)) if kind == TargetKind::ExplicitAttach => {
            tab.connection()
        }
        State::Choice(Choice::Named(_)) if kind == TargetKind::ManagedIsolated => {
            CancellationToken::new()
        }
        _ => return Err(BrowserError::TargetKindUnavailable),
    };
    match std::mem::replace(&mut e.state, State::Running(control)) {
        State::Choice(choice) => Ok(choice),
        _ => Err(BrowserError::Protocol),
    }
}
pub(super) fn opened_external(id: &str, profile: &str) -> Result<(), BrowserError> {
    let mut all = ENTRIES.lock().map_err(|_| BrowserError::Disconnected)?;
    let entry = all
        .get_mut(id)
        .filter(|e| live_attachment(e) && matches!(e.state, State::Running(_)))
        .ok_or(BrowserError::Disconnected)?;
    entry.profile = Some(profile.to_owned());
    Ok(())
}
pub fn review(home: &Path, owner: &Owner, id: &str) -> Option<Value> {
    ENTRIES
        .lock()
        .ok()?
        .get(id)
        .filter(|e| e.owner == *owner && e.home == home && e.expires > Instant::now())
        .map(|e| e.details.clone())
}
pub async fn control(
    home: &Path,
    owner: Owner,
    operation: BrowserControl,
    client_stop: &CancellationToken,
) -> Result<Value, BrowserError> {
    use BrowserControl::*;
    let catalog = ProfileCatalog::new(home);
    let ws = &owner.bot;
    let expires = Instant::now() + Duration::from_secs(60);
    match operation {
        Status | Sessions => {
            let manager = OPEN_TARGETS
                .lock()
                .map_err(|_| BrowserError::Disconnected)?
                .get(&(home.into(), owner.clone()))
                .and_then(Weak::upgrade);
            let session = manager.and_then(|m| m.target(&owner).ok());
            let embedded = session
                .as_ref()
                .is_some_and(|t| t.kind() == TargetKind::EmbeddedWorkbench);
            let foreground = peer_browser::host_bridge::DesktopRegistration::is_foreground(
                home,
                &owner,
                &CancellationToken::new(),
            )
            .await?;
            let takeover = match (embedded, foreground) {
                (true, true) => {
                    json!({"available":true,"surface":"embedded_workbench","workspaceId":owner.bot,"conversationId":owner.conversation})
                }
                (false, true) => {
                    json!({"available":false,"reason":"TARGET_NOT_EMBEDDED","entry":"Desktop > current Bot > browser workbench"})
                }
                _ => json!({"available":false,"reason":"NO_FOREGROUND_DESKTOP","entry":null}),
            };
            let session = session.map(|t| json!({"targetKind":t.kind(),"profileId":t.profile_id(),"headed":t.visibility==Visibility::Headed}));
            let all = ENTRIES.lock().map_err(|_| BrowserError::Disconnected)?;
            let selections:Vec<_> = all.iter()
                .filter(|(_,e)|e.home==home && e.owner==owner && e.expires>Instant::now() && !matches!(e.state,State::Discovering(_) | State::Instance(_)))
                .map(|(id,e)|json!({"selectionId":id,"details":e.details,"turnId":e.turn,"expiresInSeconds":e.expires.saturating_duration_since(Instant::now()).as_secs()}))
                .collect();
            Ok(
                json!({"ok":true,"session":session,"selections":selections,"defaultTarget":if foreground {"embedded_workbench"} else {"managed_isolated"},"takeover":takeover}),
            )
        }
        Profiles => Ok(json!({"ok":true,"profiles":catalog.list(ws,ws)?})),
        CreateProfile { name } => Ok(json!({"ok":true,"profile":catalog.create(ws,ws,&name)?})),
        DeleteProfile { profile_id } => {
            catalog.delete(ws, ws, &profile_id, || {
                peer_store::PolicyStore::new(home)
                    .retire_named_browser_profile(&profile_id, &crate::capability::now())
                    .map_err(|_| BrowserError::OriginDenied)
            })?;
            ENTRIES
                .lock()
                .map_err(|_| BrowserError::Disconnected)?
                .retain(|_, e| {
                    !(e.home == home && e.details["profile"]["profileId"] == profile_id)
                });
            Ok(json!({"ok":true,"deleted":true}))
        }
        SelectProfile { profile_id } => {
            let profile = catalog
                .list(ws, ws)?
                .into_iter()
                .find(|p| p.profile_id == profile_id)
                .ok_or(BrowserError::ProfileUnavailable)?;
            let details = json!({"targetKind":"managed_isolated","profile":profile});
            let id = save(
                home,
                &owner,
                State::Choice(Choice::Named(profile_id)),
                details.clone(),
                expires,
            )?;
            Ok(json!({"ok":true,"selectionId":id,"details":details,"expiresInSeconds":60}))
        }
        Discover {
            endpoint_file,
            discovery_id,
        } => {
            let id = discovery_id.unwrap_or_else(fresh_id);
            if uuid::Uuid::parse_str(&id).is_err() {
                return Err(BrowserError::Protocol);
            }
            let stop = client_stop.child_token();
            save_with_id(
                home,
                &owner,
                State::Discovering(stop.clone()),
                Value::Null,
                expires,
                id.clone(),
            )?;
            let mut pending = PendingDiscovery {
                id,
                expires,
                completed: false,
            };
            let instance = ExternalInstance::discover(Path::new(&endpoint_file), &stop).await?;
            let tabs = json!(instance.tabs);
            let mut all = ENTRIES.lock().map_err(|_| BrowserError::Disconnected)?;
            let entry = all
                .get_mut(&pending.id)
                .filter(|e| {
                    e.expires == expires && e.expires > Instant::now() && !stop.is_cancelled()
                })
                .ok_or(BrowserError::Cancelled)?;
            entry.state = State::Instance(instance);
            pending.completed = true;
            Ok(json!({"ok":true,"instanceId":pending.id,"tabs":tabs}))
        }
        Attach {
            instance_id,
            target_id,
            ttl_seconds,
        } => {
            let State::Instance(instance) = remove(home, &owner, &instance_id, |e| {
                matches!(e.state, State::Instance(_))
            })?
            .state
            else {
                return Err(BrowserError::Protocol);
            };
            let tab = instance.select(&target_id, Duration::from_secs(u64::from(ttl_seconds)))?;
            let details = json!({"targetKind":"explicit_attach","profileCategory":"external","targetId":target_id,"origin":tab.origin,"connectionGeneration":tab.generation(),"ttlSeconds":ttl_seconds});
            let expires = tab.expires;
            let id = save(
                home,
                &owner,
                State::Choice(Choice::Attached(tab)),
                details.clone(),
                expires,
            )?;
            Ok(json!({"ok":true,"selectionId":id,"details":details,"expiresInSeconds":ttl_seconds}))
        }
        Detach { selection_id } | Revoke { selection_id } => {
            let entry = remove(home, &owner, &selection_id, |e| {
                matches!(e.state, State::Discovering(_) | State::Instance(_))
                    || e.details["targetKind"] == "explicit_attach"
            })?;
            match entry.state {
                State::Discovering(stop) | State::Running(stop) => {
                    stop.cancel();
                }
                State::Choice(Choice::Attached(tab)) => tab.disconnect(),
                _ => (),
            }
            Ok(json!({"ok":true,"disconnected":true}))
        }
    }
}

#[cfg(test)]
mod turn_tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_discovery_drops_its_pending_chrome_handshake() {
        use tokio::io::AsyncReadExt;
        let home = tempfile::tempdir().unwrap();
        let owner = Owner {
            bot: "one".into(),
            conversation: "chat".into(),
            target_key: "page".into(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let file = home.path().join("DevToolsActivePort");
        std::fs::write(
            &file,
            format!(
                "{}\n/devtools/browser/fixture",
                listener.local_addr().unwrap().port()
            ),
        )
        .unwrap();
        for lost_client in [false, true] {
            let id = fresh_id();
            let stop = CancellationToken::new();
            let request = control(
                home.path(),
                owner.clone(),
                BrowserControl::Discover {
                    endpoint_file: file.display().to_string(),
                    discovery_id: Some(id.clone()),
                },
                &stop,
            );
            let cancel = async {
                let (mut socket, _) = listener.accept().await.unwrap();
                if lost_client {
                    stop.cancel();
                } else {
                    let detach = BrowserControl::Detach {
                        selection_id: id.clone(),
                    };
                    assert_eq!(
                        control(home.path(), owner.clone(), detach, &stop)
                            .await
                            .unwrap()["disconnected"],
                        true
                    );
                }
                let mut buffer = Vec::new();
                socket.read_to_end(&mut buffer).await.unwrap();
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(request, cancel)
            })
            .await
            .unwrap();
            assert!(matches!(result, Err(BrowserError::Cancelled)));
            assert!(review(home.path(), &owner, &id).is_none());
        }
    }

    #[tokio::test]
    async fn unused_one_time_selection_is_released_on_denial_or_abandoned_dispatch() {
        let home = tempfile::tempdir().unwrap();
        let owner = Owner {
            bot: "one".into(),
            conversation: "chat".into(),
            target_key: "page".into(),
        };
        for (approved, dispatched) in [(false, false), (true, false), (true, true)] {
            let id = save(
                home.path(),
                &owner,
                State::Choice(Choice::Named("profile".into())),
                json!({"targetKind":"managed_isolated"}),
                Instant::now() + Duration::from_secs(20),
            )
            .unwrap();
            let guard = SelectionReview::reserve(
                home.path(),
                &owner,
                &id,
                TargetKind::ManagedIsolated,
                "call",
                "turn",
            )
            .unwrap();
            if approved {
                guard.approve("grant").unwrap();
            }
            if dispatched {
                let choice = claim(
                    home.path(),
                    &owner,
                    &id,
                    TargetKind::ManagedIsolated,
                    "call",
                    "grant",
                )
                .unwrap();
                assert!(matches!(choice, Choice::Named(_)));
            }
            drop(guard);
            assert_eq!(review(home.path(), &owner, &id).is_some(), dispatched);
            ENTRIES.lock().unwrap().remove(&id);
        }
    }

    #[tokio::test]
    async fn an_attachment_input_is_restricted_to_its_daemon_generation_owner_and_exact_turn() {
        let home = tempfile::tempdir().unwrap();
        let owner = Owner {
            bot: "ws".into(),
            conversation: "conv".into(),
            target_key: "page".into(),
        };
        let stop = CancellationToken::new();
        let id = save(
            home.path(),
            &owner,
            State::Running(stop.clone()),
            json!({"targetKind":"explicit_attach","connectionGeneration":42}),
            Instant::now() + Duration::from_secs(30),
        )
        .unwrap();
        let anchor = format!("input-{}", peer_protocol::browser::attach_input_id(&id));
        let anchors = [anchor.clone()];
        assert!(
            bind_turn(
                home.path(),
                "ws",
                "conv",
                "normal",
                &["input-normal".into()]
            )
            .unwrap()
            .is_none()
        );
        assert!(assign_input(home.path(), &owner, &id, 41).is_err());
        assert!(bind_turn(home.path(), "ws", "conv", "before", &anchors).is_err());
        assign_input(home.path(), &owner, &id, 42).unwrap();
        assert!(
            bind_turn(
                home.path(),
                "ws",
                "conv",
                "mixed",
                &[anchor, "input-other".into()]
            )
            .is_err()
        );
        assert!(bind_turn(home.path(), "other", "conv", "turn", &anchors).is_err());
        assert!(bind_turn(home.path(), "ws", "other", "turn", &anchors).is_err());
        let guard = bind_turn(home.path(), "ws", "conv", "turn", &anchors)
            .unwrap()
            .unwrap();
        let args = json!({"action":"open","targetKind":"explicit_attach","selectionId":id});
        assert!(check_turn(home.path(), "conv", "turn", "local.browser.session", &args).is_ok());
        assert!(
            check_turn(
                home.path(),
                "conv",
                "turn",
                "local.browser.session",
                &json!({"action":"open"})
            )
            .is_err()
        );
        assert!(bind_turn(home.path(), "ws", "conv", "next", &anchors).is_err());
        stop.cancel();
        assert!(check_turn(home.path(), "conv", "turn", "local.browser.session", &args).is_err());
        drop(guard);
        ENTRIES.lock().unwrap().remove(&id);
        assert!(bind_turn(home.path(), "ws", "conv", "restarted", &anchors).is_err());
        let expired = save(
            home.path(),
            &owner,
            State::Running(CancellationToken::new()),
            json!({"targetKind":"explicit_attach","connectionGeneration":44}),
            Instant::now(),
        )
        .unwrap();
        assert!(assign_input(home.path(), &owner, &expired, 44).is_err());
    }
}
