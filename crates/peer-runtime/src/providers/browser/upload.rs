//! A file selection exists only while its prepared effect is alive.
use super::{BrowserCallAuthority, BrowserOriginScope, ExecutionResourceScope, HostError, Owner};
use peer_browser::transfer::UploadSelection;
use peer_protocol::vault::VaultScopeConstraint;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
};

const INVALID: HostError = HostError("browser_upload_selection_invalid");
type Registry = HashMap<String, Weak<Candidate>>;
static LIVE: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);

struct Candidate {
    home: PathBuf,
    file: UploadSelection,
    identity: same_file::Handle,
    version: String,
    review: Mutex<Option<Review>>,
}
struct Review {
    row: Value,
    selected: bool,
    grant: Option<String>,
}
pub(super) struct PreparedUpload {
    reference: String,
    candidate: Arc<Candidate>,
}
impl Drop for PreparedUpload {
    fn drop(&mut self) {
        if let Ok(mut live) = LIVE.lock() {
            live.remove(&self.reference);
        }
    }
}
impl PreparedUpload {
    pub(super) fn new(home: &Path, path: &Path) -> Result<Self, HostError> {
        let file = UploadSelection::observe(path).map_err(|_| INVALID)?;
        let identity = same_file::Handle::from_path(file.path()).map_err(|_| INVALID)?;
        let version =
            peer_store::file_stat_token(&identity.as_file().metadata().map_err(|_| INVALID)?);
        let candidate = Arc::new(Candidate {
            home: home.into(),
            file,
            identity,
            version,
            review: Mutex::default(),
        });
        let reference = format!("browser-upload:{}", uuid::Uuid::new_v4());
        LIVE.lock()
            .map_err(|_| INVALID)?
            .insert(reference.clone(), Arc::downgrade(&candidate));
        Ok(Self {
            reference,
            candidate,
        })
    }
    pub(super) fn scope(&self) -> ExecutionResourceScope {
        ExecutionResourceScope::RemoteObject {
            r#ref: self.reference.clone(),
        }
    }
    pub(super) fn authorized(
        &self,
        owner: &Owner,
        authority: &BrowserCallAuthority,
        call: &str,
        origin: &BrowserOriginScope,
    ) -> Result<&UploadSelection, HostError> {
        let review = self.candidate.review.lock().map_err(|_| INVALID)?;
        let review = review.as_ref().filter(|r| r.selected).ok_or(INVALID)?;
        let row = &review.row;
        if review.grant.as_deref() != Some(&authority.grant)
            || !authority.prompted
            || row["workspaceId"] != owner.bot
            || row["conversationId"] != owner.conversation
            || row["streamId"] != authority.stream_id
            || row["toolCallId"] != call
            || row["approvalScope"]["originScope"]
                != serde_json::json!(VaultScopeConstraint::BrowserOrigin(origin.clone()))
        {
            return Err(INVALID);
        }
        self.candidate.check(self.candidate.file.path())?;
        Ok(&self.candidate.file)
    }
}
impl Candidate {
    fn check(&self, path: &Path) -> Result<(), HostError> {
        // observe rejects symlinks, reparse points and ambiguous path components.
        let selected = UploadSelection::observe(path).map_err(|_| INVALID)?;
        let handle = same_file::Handle::from_path(selected.path()).map_err(|_| INVALID)?;
        if selected.path() != self.file.path()
            || self.identity != handle
            || peer_store::file_stat_token(&handle.as_file().metadata().map_err(|_| INVALID)?)
                != self.version
            || !fs::symlink_metadata(selected.path()).is_ok_and(|m| m.is_file())
        {
            return Err(INVALID);
        }
        Ok(())
    }
}
fn candidate(home: &Path, row: &Value) -> Result<Arc<Candidate>, HostError> {
    let reference = row["approvalScope"]["arguments"]["uploadRef"]
        .as_str()
        .ok_or(INVALID)?;
    LIVE.lock()
        .map_err(|_| INVALID)?
        .get(reference)
        .and_then(Weak::upgrade)
        .filter(|c| {
            c.home == home
                && row["capabilityId"] == "local.browser.transfer"
                && row["approvalScope"]["arguments"]["action"] == "upload"
                && row["state"] == "open"
        })
        .ok_or(INVALID)
}
pub(crate) fn bind(home: &Path, row: &Value) -> Result<(), HostError> {
    let candidate = candidate(home, row)?;
    let mut review = candidate.review.lock().map_err(|_| INVALID)?;
    if review.is_some() {
        return Err(INVALID);
    }
    *review = Some(Review {
        row: row.clone(),
        selected: false,
        grant: None,
    });
    Ok(())
}
/// Verify the independently chosen local file against the live, immutable review.
/// Only the authenticated once-decision handler commits the selection.
pub fn check_selection(
    home: &Path,
    row: &Value,
    selected: &Path,
    commit: bool,
) -> Result<(), HostError> {
    let candidate = candidate(home, row)?;
    let mut review = candidate.review.lock().map_err(|_| INVALID)?;
    let review = review.as_mut().filter(|r| r.row == *row).ok_or(INVALID)?;
    candidate.check(selected)?;
    if commit {
        review.selected = true;
    }
    Ok(())
}
pub(crate) fn chosen(home: &Path, row: &Value) -> bool {
    candidate(home, row).is_ok_and(|c| {
        c.review
            .lock()
            .is_ok_and(|r| r.as_ref().is_some_and(|r| r.row == *row && r.selected))
            && c.check(c.file.path()).is_ok()
    })
}

pub(crate) fn bind_grant(home: &Path, facts: &Value, digest: &str) -> Result<(), HostError> {
    let reference = facts["scope"]["arguments"]["uploadRef"]
        .as_str()
        .ok_or(INVALID)?;
    let c = LIVE
        .lock()
        .map_err(|_| INVALID)?
        .get(reference)
        .and_then(Weak::upgrade)
        .ok_or(INVALID)?;
    let mut r = c.review.lock().map_err(|_| INVALID)?;
    let review = r.as_mut().ok_or(INVALID)?;
    if c.home != home
        || !review.selected
        || review.grant.is_some()
        || review.row["toolCallId"] != facts["toolCallId"]
        || review.row["operationArgsDigest"] != digest
        || review.row["approvalScope"] != facts["scope"]
    {
        return Err(INVALID);
    }
    review.grant = Some(facts["grantId"].as_str().ok_or(INVALID)?.into());
    Ok(())
}
