//! Exact browser origins have no path, user information, wildcard, or implicit port.
use super::{Result, RuleError};
use peer_protocol::browser::{BrowserOriginScope, TargetKind};
use std::{
    net::{IpAddr, Ipv4Addr},
    path::Path,
};
use url::{Host, Url};

fn domain(raw: &str) -> Result<String> {
    if raw.is_empty()
        || raw.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, '*' | '?' | '#' | '/' | '\\' | '@' | '%')
        })
    {
        return Err(RuleError::Scope);
    }
    let host = Host::parse(raw).map_err(|_| RuleError::Scope)?;
    if let Host::Domain(d) = &host
        && (d.len() > 253
            || d.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }))
    {
        return Err(RuleError::Scope);
    }
    Ok(host.to_string())
}

pub fn normalize(scope: &mut BrowserOriginScope) -> Result<()> {
    scope.scheme.make_ascii_lowercase();
    if !matches!(scope.scheme.as_str(), "http" | "https")
        || scope.port == 0
        || scope.profile_id.is_empty()
        || scope.profile_id.len() > 128
        || !scope
            .profile_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(RuleError::Scope);
    }
    scope.host = domain(&scope.host)?;
    Ok(())
}

pub fn destination(
    url: &str,
    target_kind: TargetKind,
    profile_id: &str,
) -> Result<BrowserOriginScope> {
    if url.len() > 16384 || url.trim() != url || url.chars().any(|c| c.is_control() || c == '\\') {
        return Err(RuleError::Scope);
    }
    let parsed = Url::parse(url).map_err(|_| RuleError::Scope)?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(RuleError::Scope);
    }
    let mut scope = BrowserOriginScope {
        scheme: parsed.scheme().to_owned(),
        host: parsed.host_str().ok_or(RuleError::Scope)?.to_owned(),
        port: parsed.port_or_known_default().ok_or(RuleError::Scope)?,
        target_kind,
        profile_id: profile_id.to_owned(),
    };
    normalize(&mut scope)?;
    Ok(scope)
}

/// Check each resolved address again at connection admission. Local preview is a distinct grant.
pub fn address_allowed(address: IpAddr, local_preview: bool) -> bool {
    match address {
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return address_allowed(v4.into(), local_preview);
            }
            if v6.is_loopback() || v6.is_unique_local() {
                return local_preview;
            }
            // Global unicast only. Exclude documentation and transition prefixes.
            let [a, b, ..] = v6.segments();
            a >> 13 == 1 && a != 0x2002 && !(a == 0x2001 && (b < 0x0200 || b == 0x0db8))
        }
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            if v4.is_loopback() || v4.is_private() {
                return local_preview;
            }
            a != 0
                && a < 224
                && !v4.is_link_local()
                && !v4.is_documentation()
                && !(a == 100 && (64..128).contains(&b))
                && !(a == 198 && (18..=19).contains(&b))
                && !(a == 192 && (b == 0 && c == 0 || b == 88 && c == 99))
                && v4 != Ipv4Addr::BROADCAST
        }
    }
}

/// A rule for a literal local destination can be created from a tool prompt
/// only when the prompt explicitly requests the managed preview.
pub fn origin_address_allowed(scope: &BrowserOriginScope, local_preview: bool) -> bool {
    if scope.host == "localhost" {
        return local_preview;
    }
    scope
        .host
        .trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .map_or(true, |ip| address_allowed(ip, local_preview))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_origin_and_separate_preview() {
        let managed = TargetKind::ManagedIsolated;
        let scope = destination("HTTPS://BÜCHER.example/a?q=private", managed, "bot-1").unwrap();
        assert_eq!(scope.host, "xn--bcher-kva.example");
        assert_eq!(scope.port, 443);
        assert_eq!(
            destination("http://[::1]:8080/", managed, "bot-1")
                .unwrap()
                .host,
            "[::1]"
        );
        for raw in [
            "file:///tmp/a",
            "javascript:x",
            "data:,x",
            "https://a:b@example.org",
            "https://*.example.org",
        ] {
            assert!(destination(raw, managed, "bot-1").is_err());
        }
        for raw in ["::1", "127.0.0.1", "192.168.1.1", "::ffff:127.0.0.1"] {
            let addr = raw.parse().unwrap();
            assert!(!address_allowed(addr, false));
            assert!(address_allowed(addr, true));
        }
        assert!(!address_allowed("169.254.169.254".parse().unwrap(), true));
    }
}

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RelatedOriginGrant {
    pub origin: BrowserOriginScope,
    pub local_preview: bool,
    pub rule: Option<(String, u64)>,
}

/// The image attached to a settled Core call. Only the host publishes this binding,
/// after it obtains the artifact from the browser and rechecks effect admission.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageGrantBinding {
    pub grant_id: String,
    pub workspace_id: String,
    pub conversation_id: String,
    pub tool_call_id: String,
    pub origin: BrowserOriginScope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_origins: Vec<RelatedOriginGrant>,
    pub policy_revision: u64,
    pub rule: Option<(String, u64)>,
    pub artifact: crate::ToolArtifactRef,
    pub expires_at: i64,
}

/// Published from a completed AX capture under the same admitted call and origin as its image.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObservationReceipt {
    pub observation: ImageGrantBinding,
    pub stream_id: String,
    pub document_epoch: u64,
    pub captured_at: String,
    pub image: Option<crate::ToolArtifactRef>,
}

/// A transfer header is frozen under its own one-time grant. It contains no paths,
/// suggested filename, prompt text or file bytes.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TransferReceipt {
    pub binding: ImageGrantBinding,
    pub stream_id: String,
    pub document_epoch: u64,
    pub captured_at: String,
    pub source_sha256: String,
    pub bytes: u64,
    pub actual_mime: String,
    pub transfer_ref: Option<String>,
    pub published: Option<crate::ToolArtifactRef>,
}
/// Core derives Classic ownership from the authenticated execution workspace and conversation.
pub fn classic_owner(workspace: &Path, conversation: &str) -> Result<String> {
    if !workspace.is_absolute() || !crate::valid_id(conversation, false) {
        return Err(RuleError::Scope);
    }
    // '@' cannot start a Bot workspace id. Neither component appears in the public owner key.
    Ok(format!(
        "@classic-{}",
        super::hash(&(workspace, conversation))?
    ))
}

pub fn is_classic_owner(owner: &str) -> bool {
    owner.strip_prefix("@classic-").is_some_and(|id| {
        id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// Scope frozen by the permission host before the provider starts. Old managed
/// grants have no scope record and retain their original read contract.
#[derive(serde::Serialize)]
pub struct AdmittedBrowserScope<'a> {
    pub capability: &'a str,
    pub origin: Option<&'a BrowserOriginScope>,
    pub related_origins: &'a [RelatedOriginGrant],
    pub revision: u64,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DispatchScope {
    capability: String,
    origin: Option<BrowserOriginScope>,
    related_origins: Vec<RelatedOriginGrant>,
    revision: u64,
}

fn check_dispatch(
    db: &rusqlite::Connection,
    workspace: &str,
    scope: &AdmittedBrowserScope<'_>,
    revision: Option<u64>,
) -> Result<()> {
    use peer_protocol::vault::{VaultRuleDecision, VaultScopeConstraint};
    if revision.is_some_and(|r| r != scope.revision) || scope.related_origins.len() > 8 {
        return Err(RuleError::ApprovalUnavailable);
    }
    let rules = if revision.is_some() {
        super::rows(db, Some(scope.capability), Some(workspace), false)?
    } else {
        Vec::new()
    };
    let check = |origin: &BrowserOriginScope| -> Result<Option<(String, u64)>> {
        ensure_profile_current(db, &origin.profile_id)?;
        let selected = super::pick(
            rules.clone(),
            &VaultScopeConstraint::BrowserOrigin(origin.clone()),
        );
        if selected
            .as_ref()
            .is_some_and(|r| r.decision == VaultRuleDecision::Deny)
        {
            return Err(RuleError::ApprovalUnavailable);
        }
        Ok(selected.map(|r| (r.id, r.revision)))
    };
    if let Some(origin) = scope.origin {
        let _ = check(origin)?;
    }
    for related in scope.related_origins {
        if check(&related.origin)? != related.rule {
            return Err(RuleError::ApprovalUnavailable);
        }
    }
    Ok(())
}

/// The transaction orders the first transport poll with Vault and Bot revocation.
pub struct BrowserImageGate {
    owner: String,
    home: std::path::PathBuf,
    database: rusqlite::Connection,
    admission: ImageAdmission,
}

enum ImageAdmission {
    Live(Box<super::VaultWriteGuard>, Option<u64>),
    Verified {
        _slot: Box<super::super::reader::Reservation>,
    },
}

impl super::VaultWriteGuard {
    fn browser_revision(&mut self, workspace: &str) -> Result<Option<u64>> {
        if is_classic_owner(workspace) {
            return Ok(None);
        }
        if workspace.starts_with('@') {
            return Err(RuleError::Scope);
        }
        Ok(Some(self.bind(workspace)?.revision))
    }
}

fn current_binding_with_revision(
    _home: &Path,
    db: &rusqlite::Connection,
    binding: &ImageGrantBinding,
    capability: &str,
    bot_policy_revision: Option<u64>,
) -> Result<bool> {
    use peer_protocol::vault::{VaultRuleDecision, VaultScopeConstraint};
    if binding.expires_at <= chrono::Utc::now().timestamp() || binding.related_origins.len() > 8 {
        return Ok(false);
    }
    ensure_profile_current(db, &binding.origin.profile_id)?;
    let call = call_key(&binding.conversation_id, &binding.tool_call_id)?;
    let grant = grant_key(&binding.workspace_id, &binding.grant_id)?;
    let scope = super::replay(db, &format!("{grant}/scope"), "browser_dispatch_scope")?;
    let classic = is_classic_owner(&binding.workspace_id);
    if !classic && binding.workspace_id.starts_with('@') {
        return Err(RuleError::Scope);
    }
    if classic || binding.origin.target_kind == TargetKind::EmbeddedWorkbench || scope.is_some() {
        let expected = serde_json::json!(AdmittedBrowserScope {
            capability,
            origin: Some(&binding.origin),
            related_origins: &binding.related_origins,
            revision: binding.policy_revision,
        });
        if scope != Some(expected)
            || super::replay(db, &grant, "browser_grant")? != Some(serde_json::json!(call))
        {
            return Ok(false);
        }
    }
    if classic {
        return Ok(binding.rule.is_none()
            && binding
                .related_origins
                .iter()
                .all(|related| related.rule.is_none()));
    }
    let current_revision = bot_policy_revision.ok_or(RuleError::ApprovalUnavailable)?;
    if binding.policy_revision != current_revision {
        return Ok(false);
    }
    let rules = super::rows(db, Some(capability), Some(&binding.workspace_id), false)?;
    let all = std::iter::once((&binding.origin, &binding.rule))
        .chain(binding.related_origins.iter().map(|r| (&r.origin, &r.rule)));
    Ok(all.into_iter().all(|(origin, stamp)| {
        let rule = super::pick(
            rules.clone(),
            &VaultScopeConstraint::BrowserOrigin(origin.clone()),
        );
        origin.profile_id == binding.origin.profile_id
            && origin.target_kind == binding.origin.target_kind
            && rule
                .as_ref()
                .is_none_or(|r| r.decision != VaultRuleDecision::Deny)
            && *stamp == rule.map(|r| (r.id, r.revision))
    }))
}

// Public operation IDs reject control characters. Internal receipts share the
// existing Vault journal so older Classic hosts can still open its schema.
fn call_key(conversation: &str, call: &str) -> Result<String> {
    Ok(format!(
        "browser-image\x1e{}",
        super::hash(&(conversation, call))?
    ))
}

fn grant_key(workspace: &str, id: &str) -> Result<String> {
    Ok(format!(
        "browser-grant\x1e{}",
        super::hash(&(workspace, id))?
    ))
}

fn publish_receipt(
    db: &rusqlite::Connection,
    key: &str,
    fingerprint: &str,
    document: &serde_json::Value,
) -> Result<()> {
    if let Some(existing) = super::replay(db, key, fingerprint)? {
        if existing != *document {
            return Err(RuleError::OperationConflict);
        }
        return Ok(());
    }
    super::receipt(db, key, fingerprint, document)
}
pub(super) fn ensure_profile_current(db: &rusqlite::Connection, profile: &str) -> Result<()> {
    if profile.starts_with("named-")
        && super::replay(
            db,
            &format!("browser-profile/{profile}/retired"),
            "browser_profile_retired",
        )?
        .is_some()
    {
        return Err(RuleError::Scope);
    }
    Ok(())
}
fn ensure_unrevoked(db: &rusqlite::Connection, grant: &str) -> Result<()> {
    if super::replay(db, &format!("{grant}/revoke"), "browser_revoke")?.is_some() {
        return Err(RuleError::ApprovalUnavailable);
    }
    Ok(())
}
#[derive(PartialEq)]
struct RetirementPlan {
    workspace: String,
    rules: Vec<peer_protocol::vault::VaultApprovalRule>,
    grants: Vec<String>,
}

/// Restrict the effect of the upstream, locked management action. A dispatch
/// is evidence of affected scope only. It grants no management permission.
fn retirement_plan(db: &rusqlite::Connection, profile: &str) -> Result<RetirementPlan> {
    use peer_protocol::vault::{VaultBotScope, VaultRuleDecision, VaultScopeConstraint};
    let mut workspace = None;
    let mut bind = |id: &str| -> Result<()> {
        if !crate::valid_id(id, true) || workspace.as_deref().is_some_and(|old| old != id) {
            return Err(RuleError::Scope);
        }
        workspace = Some(id.to_owned());
        Ok(())
    };
    let mut rules = Vec::new();
    for rule in super::rows(db, None, None, false)? {
        if matches!(&rule.scope_constraint, VaultScopeConstraint::BrowserOrigin(origin) if origin.profile_id == profile)
            && rule.decision == VaultRuleDecision::AllowAlways
        {
            let VaultBotScope::Bot { bot_id } = &rule.bot_scope else {
                return Err(RuleError::Scope);
            };
            bind(bot_id)?;
            rules.push(rule);
        }
    }
    let mut grants = Vec::new();
    let mut stmt = db.prepare("SELECT operation_id,receipt FROM vault_rule_operations WHERE fingerprint='browser_dispatch_scope' ORDER BY operation_id")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let scope: String = row.get(0)?;
        let document: DispatchScope = super::decode(&row.get::<_, String>(1)?)?;
        let mut origins = document
            .origin
            .iter()
            .chain(document.related_origins.iter().map(|r| &r.origin));
        if !origins.clone().any(|o| o.profile_id == profile) {
            continue;
        }
        if origins.any(|o| o.profile_id != profile) {
            return Err(RuleError::Scope);
        }
        let grant = scope.strip_suffix("/scope").ok_or(RuleError::Scope)?;
        let call = super::replay(db, grant, "browser_grant")?.ok_or(RuleError::Scope)?;
        let call = call.as_str().ok_or(RuleError::Scope)?;
        let owner = super::replay(db, &format!("{call}/owner"), "browser_owner")?
            .ok_or(RuleError::Scope)?;
        let field = |key: &str| owner[key].as_str().ok_or(RuleError::Scope);
        let id = field("workspace")?;
        if grant_key(id, field("grant")?)? != grant
            || call_key(field("conversation")?, field("call")?)? != call
        {
            return Err(RuleError::Scope);
        }
        bind(id)?;
        grants.push(grant.to_owned());
    }
    Ok(RetirementPlan {
        workspace: workspace.ok_or(RuleError::Scope)?,
        rules,
        grants,
    })
}

impl super::PolicyStore {
    /// Revoke all scopes derived from a named directory before its physical removal.
    /// A tombstone also closes concurrent or late registration of a new rule/grant.
    pub fn retire_named_browser_profile(&self, profile: &str, at: &str) -> Result<()> {
        if profile
            .strip_prefix("named-")
            .and_then(|s| uuid::Uuid::parse_str(s).ok())
            .is_none()
        {
            return Err(RuleError::Scope);
        }
        // Only the existing Bot management callback can reach this mutation.
        // A standalone Classic Vault does not attest the original management right.
        let mut guard = self.vault_guard()?;
        if !guard.source.has_bot_authority() || guard.existing.is_none() {
            return Err(crate::StoreError::PolicyUnavailable.into());
        }
        let key = format!("browser-profile/{profile}/retired");
        let fingerprint = "browser_profile_retired";
        if let Some(done) = super::replay(guard.existing()?, &key, fingerprint)? {
            guard.check()?;
            return if done == true {
                Ok(())
            } else {
                Err(RuleError::OperationConflict)
            };
        }
        let plan = retirement_plan(guard.existing()?, profile)?;
        guard.bind(&plan.workspace)?;
        self.vault_write(guard, |tx| {
            if retirement_plan(tx, profile)? != plan {
                return Err(crate::StoreError::VersionChanged.into());
            }
            publish_receipt(tx, &key, fingerprint, &serde_json::json!(true))?;
            for mut rule in plan.rules {
                rule.revoked_at = Some(at.to_owned());
                rule.revision = rule
                    .revision
                    .checked_add(1)
                    .ok_or(crate::StoreError::PolicyLimit)?;
                super::store_rule(tx, &rule, Some(("revoke", at)))?;
            }
            for grant in plan.grants {
                publish_receipt(
                    tx,
                    &format!("{grant}/revoke"),
                    "browser_revoke",
                    &serde_json::json!(true),
                )?;
            }
            Ok(())
        })
    }

    /// Record the identity supplied by the admitted Core call before starting its adapter.
    pub fn register_browser_grant(
        &self,
        workspace: &str,
        conversation: &str,
        call: &str,
        grant: &str,
    ) -> Result<()> {
        if is_classic_owner(workspace) {
            return Err(RuleError::Scope);
        }
        self.register_browser_dispatch(workspace, conversation, call, grant, None)
    }

    pub fn register_browser_dispatch(
        &self,
        workspace: &str,
        conversation: &str,
        call: &str,
        grant: &str,
        scope: Option<&AdmittedBrowserScope<'_>>,
    ) -> Result<()> {
        if is_classic_owner(workspace) && scope.is_none() {
            return Err(RuleError::Scope);
        }
        let mut guard = self.vault_guard()?;
        let revision = guard.browser_revision(workspace)?;
        if let (Some(actual), Some(scope)) = (revision, scope)
            && actual != scope.revision
        {
            return Err(RuleError::Revision(actual));
        }
        let key = call_key(conversation, call)?;
        let grant_key = grant_key(workspace, grant)?;
        let owner = serde_json::json!({"workspace":workspace,"conversation":conversation,"call":call,"grant":grant});
        self.vault_write(guard, |tx| {
            publish_receipt(tx, &format!("{key}/owner"), "browser_owner", &owner)?;
            publish_receipt(tx, &grant_key, "browser_grant", &serde_json::json!(key))?;
            if let Some(scope) = scope {
                check_dispatch(tx, workspace, scope, revision)?;
                publish_receipt(
                    tx,
                    &format!("{grant_key}/scope"),
                    "browser_dispatch_scope",
                    &serde_json::json!(scope),
                )?;
            }
            ensure_unrevoked(tx, &grant_key)
        })
    }

    pub fn check_browser_grant(&self, workspace: &str, grant: &str) -> Result<()> {
        let classic = is_classic_owner(workspace);
        if !classic && workspace.starts_with('@') {
            return Err(RuleError::Scope);
        }
        let deadline = crate::ReadDeadline::after(super::super::vault_store::VAULT_READ_TIMEOUT);
        if std::time::Instant::now() >= deadline {
            return Err(crate::StoreError::LockBusy.into());
        }
        let _budget = crate::ReadDeadline::enter(deadline);
        let _slot = super::super::reader::reserve(&self.home, deadline)?;
        let key = grant_key(workspace, grant)?;
        let target_ws = (!classic).then_some(workspace);
        // This call validates an already-issued grant. A second snapshot
        // cannot establish that the original grant survived an intervening commit.
        {
            let bracket = super::super::vault_store::BotAuthorityBracket::begin(
                &self.home, target_ws, deadline, 0,
            )?;
            if bracket.is_vacuum() {
                return Err(RuleError::ApprovalUnavailable);
            }
            let target_db = bracket.open_vault_read(&self.home)?;
            if !classic && !bracket.has_bot_authority() {
                return if target_db.is_some() {
                    Err(crate::StoreError::PolicyUnavailable.into())
                } else {
                    Err(RuleError::ApprovalUnavailable)
                };
            }
            let Some(vt) = target_db else {
                match bracket.finish(None, None)? {
                    super::super::vault_store::BracketFinish::Admitted => {
                        return Err(RuleError::ApprovalUnavailable);
                    }
                    super::super::vault_store::BracketFinish::RetryUnrelatedWrite(_) => {
                        return Err(crate::StoreError::VersionChanged.into());
                    }
                }
            };
            let revision = if classic {
                None
            } else {
                Some(
                    bracket
                        .resolve_bot_revision_mid(workspace)?
                        .ok_or(crate::StoreError::VersionChanged)?,
                )
            };
            let conn = super::target_conn(&bracket, &vt)?;
            let granted = super::super::vault_store::with_read_deadline_ref(
                conn,
                deadline,
                RuleError::from,
                |c, hit| {
                    let tx = c
                        .unchecked_transaction()
                        .map_err(|err| super::read_sql_err(err, Some(hit)))?;
                    let present =
                        super::replay_with_deadline(&tx, &key, "browser_grant", Some(hit))?
                            .is_some();
                    if !present {
                        return Ok(false);
                    }
                    let revoked = super::replay_with_deadline(
                        &tx,
                        &format!("{key}/revoke"),
                        "browser_revoke",
                        Some(hit),
                    )?
                    .is_some();
                    if revoked {
                        return Ok(false);
                    }
                    if let Some(doc) = super::replay_with_deadline(
                        &tx,
                        &format!("{key}/scope"),
                        "browser_dispatch_scope",
                        Some(hit),
                    )? {
                        let scope: DispatchScope =
                            serde_json::from_value(doc).map_err(|_| RuleError::Scope)?;
                        check_dispatch(
                            &tx,
                            workspace,
                            &AdmittedBrowserScope {
                                capability: &scope.capability,
                                origin: scope.origin.as_ref(),
                                related_origins: &scope.related_origins,
                                revision: scope.revision,
                            },
                            revision,
                        )?;
                    } else if classic {
                        return Ok(false);
                    }
                    Ok(true)
                },
            )
            .inspect_err(|err| {
                super::invalidate_target_quick_check_on_db_err(&bracket, &vt, err)
            })?;
            match bracket.finish(None, Some(&vt))? {
                super::super::vault_store::BracketFinish::Admitted => {
                    if granted {
                        Ok(())
                    } else {
                        Err(RuleError::ApprovalUnavailable)
                    }
                }
                super::super::vault_store::BracketFinish::RetryUnrelatedWrite(_) => {
                    Err(crate::StoreError::VersionChanged.into())
                }
            }
        }
    }

    pub fn revoke_browser_call(
        &self,
        workspace: &str,
        conversation: &str,
        call: &str,
        operation: &str,
    ) -> Result<serde_json::Value> {
        if is_classic_owner(workspace) {
            return Err(RuleError::Scope);
        }
        self.revoke_owned_call(workspace, conversation, call, operation)
    }

    pub fn revoke_classic_browser_call(
        &self,
        workspace: &Path,
        conversation: &str,
        call: &str,
        operation: &str,
    ) -> Result<serde_json::Value> {
        self.revoke_owned_call(
            &classic_owner(workspace, conversation)?,
            conversation,
            call,
            operation,
        )
    }

    fn revoke_owned_call(
        &self,
        workspace: &str,
        conversation: &str,
        call: &str,
        operation: &str,
    ) -> Result<serde_json::Value> {
        let operation = super::operation_key(operation)?;
        for id in [workspace, conversation, call] {
            if !super::clean(id) || id.len() > 512 {
                return Err(RuleError::Scope);
            }
        }
        let mut guard = self.vault_guard()?;
        guard.browser_revision(workspace)?;
        if guard.existing.is_none() {
            return Err(RuleError::Scope);
        }
        let signature = super::hash(&("revoke_browser_call", workspace, conversation, call))?;
        if let Some(result) = super::replay(guard.existing()?, operation, &signature)? {
            guard.check()?;
            return Ok(result);
        }
        self.vault_write(guard, |tx| {
            if super::replay(tx, operation, &signature)?.is_some() {
                return Err(crate::StoreError::VersionChanged.into());
            }
            let key = call_key(conversation, call)?;
            let owner = super::replay(tx, &format!("{key}/owner"), "browser_owner")?;
            let grant = if let Some(owner) = owner {
                if owner["workspace"] != workspace
                    || owner["conversation"] != conversation
                    || owner["call"] != call
                {
                    return Err(RuleError::Scope);
                }
                grant_key(workspace, owner["grant"].as_str().ok_or(RuleError::Scope)?)?
            } else {
                // Captures written before per-dispatch registration still have their
                // original, host-published identity and the reverse grant receipt.
                let capture = if let Some(doc) =
                    super::replay(tx, &format!("{key}/observation"), "browser_observation")?
                {
                    serde_json::from_value::<ObservationReceipt>(doc).map(|r| r.observation)
                } else if let Some(doc) =
                    super::replay(tx, &format!("{key}/transfer"), "browser_transfer")?
                {
                    serde_json::from_value::<TransferReceipt>(doc).map(|r| r.binding)
                } else {
                    serde_json::from_value::<ImageGrantBinding>(
                        super::replay(tx, &key, "browser_image")?.ok_or(RuleError::Scope)?,
                    )
                }
                .map_err(|_| RuleError::Scope)?;
                if capture.workspace_id != workspace
                    || capture.conversation_id != conversation
                    || capture.tool_call_id != call
                {
                    return Err(RuleError::Scope);
                }
                grant_key(workspace, &capture.grant_id)?
            };
            if super::replay(tx, &grant, "browser_grant")? != Some(serde_json::json!(key)) {
                return Err(RuleError::Scope);
            }
            publish_receipt(
                tx,
                &format!("{grant}/revoke"),
                "browser_revoke",
                &serde_json::Value::Bool(true),
            )?;
            let result = serde_json::json!({"ok":true,"revoked":true,"toolCallId":call});
            super::receipt(tx, operation, &signature, &result)?;
            Ok(result)
        })
    }

    pub fn bind_browser_image(&self, binding: &ImageGrantBinding) -> Result<()> {
        self.bind_capture(
            binding,
            crate::ToolArtifactFormat::ImageManifest,
            "browser_image",
            &serde_json::json!(binding),
        )
    }

    pub fn bind_browser_observation(&self, capture: &ObservationReceipt) -> Result<()> {
        if capture.stream_id.is_empty()
            || capture.stream_id.len() > 512
            || capture.image.as_ref().is_some_and(|image| {
                image.format != crate::ToolArtifactFormat::ImageManifest
                    || image.conversation_id != capture.observation.conversation_id
            })
        {
            return Err(RuleError::Scope);
        }
        self.bind_capture(
            &capture.observation,
            crate::ToolArtifactFormat::BrowserObservation,
            "browser_observation",
            &serde_json::json!(capture),
        )
    }

    pub fn bind_browser_transfer(&self, transfer: &TransferReceipt) -> Result<()> {
        if transfer.stream_id.is_empty()
            || transfer.bytes > 32 * 1024 * 1024
            || transfer.source_sha256.len() != 64
            || !transfer
                .source_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
            || transfer.published.as_ref().is_some_and(|r| {
                r.format != crate::ToolArtifactFormat::BrowserDownload
                    || r.conversation_id != transfer.binding.conversation_id
                    || r.sha256 != transfer.source_sha256
                    || r.bytes != transfer.bytes
            })
        {
            return Err(RuleError::Scope);
        }
        self.bind_capture(
            &transfer.binding,
            crate::ToolArtifactFormat::BrowserObservation,
            "browser_transfer",
            &serde_json::json!(transfer),
        )
    }
    fn bind_capture(
        &self,
        binding: &ImageGrantBinding,
        format: crate::ToolArtifactFormat,
        kind: &str,
        doc: &serde_json::Value,
    ) -> Result<()> {
        let mut origin = binding.origin.clone();
        normalize(&mut origin)?;
        if origin != binding.origin
            || origin.target_kind == TargetKind::ExplicitAttach
            || binding.artifact.format != format
            || binding.artifact.conversation_id != binding.conversation_id
            || [
                &binding.grant_id,
                &binding.workspace_id,
                &binding.tool_call_id,
                &binding.conversation_id,
            ]
            .iter()
            .any(|id| id.is_empty() || id.len() > 512)
        {
            return Err(RuleError::Scope);
        }
        let mut guard = self.vault_guard()?;
        let revision = guard.browser_revision(&binding.workspace_id)?;
        self.vault_write(guard, |tx| {
            let capability = if kind == "browser_transfer" {
                "local.browser.transfer"
            } else {
                "local.browser.observe"
            };
            if !current_binding_with_revision(&self.home, tx, binding, capability, revision)? {
                return Err(RuleError::ApprovalUnavailable);
            }
            let call = call_key(&binding.conversation_id, &binding.tool_call_id)?;
            let grant = grant_key(&binding.workspace_id, &binding.grant_id)?;
            if super::replay(tx, &format!("{grant}/revoke"), "browser_revoke")?.is_some() {
                return Err(RuleError::ApprovalUnavailable);
            }
            let key = if kind == "browser_transfer" {
                format!("{call}/transfer")
            } else if format == crate::ToolArtifactFormat::BrowserObservation {
                format!("{call}/observation")
            } else {
                call.clone()
            };
            publish_receipt(tx, &key, kind, doc)?;
            publish_receipt(tx, &grant, "browser_grant", &serde_json::json!(call))?;
            Ok(())
        })
    }

    pub fn browser_image_gate(&self, workspace: &str) -> Result<BrowserImageGate> {
        if is_classic_owner(workspace) {
            return Err(RuleError::Scope);
        }
        self.owner_image_gate(workspace)
    }

    pub fn classic_image_gate(
        &self,
        workspace: &Path,
        conversation: &str,
    ) -> Result<BrowserImageGate> {
        self.owner_image_gate(&classic_owner(workspace, conversation)?)
    }

    fn owner_image_gate(&self, workspace: &str) -> Result<BrowserImageGate> {
        let mut guard = self.vault_guard()?;
        let revision = guard.browser_revision(workspace)?;
        if !matches!(
            &guard.existing,
            Some(
                super::super::vault_store::VaultReadTarget::Split(_)
                    | super::super::vault_store::VaultReadTarget::Standalone(_)
            )
        ) {
            return Err(RuleError::ApprovalUnavailable);
        }
        let _budget = crate::ReadDeadline::enter(guard.deadline);
        guard.check()?;
        let database = super::super::vault_store::open_guarded_vault_write(
            &self.home,
            guard.existing.as_ref(),
            &guard.source,
        )?;
        database.execute_batch("BEGIN IMMEDIATE")?;
        guard.check()?;
        Ok(BrowserImageGate {
            admission: ImageAdmission::Live(Box::new(guard), revision),
            database,
            owner: workspace.to_owned(),
            home: self.home.clone(),
        })
    }

    pub fn revoke_browser_image(&self, workspace: &str, grant_id: &str) -> Result<()> {
        let mut guard = self.vault_guard()?;
        guard.browser_revision(workspace)?;
        if guard.existing.is_none() {
            return Err(RuleError::ApprovalUnavailable);
        }
        self.vault_write(guard, |tx| {
            let grant = grant_key(workspace, grant_id)?;
            super::replay(tx, &grant, "browser_grant")?.ok_or(RuleError::ApprovalUnavailable)?;
            publish_receipt(
                tx,
                &format!("{grant}/revoke"),
                "browser_revoke",
                &serde_json::Value::Bool(true),
            )?;
            Ok(())
        })
    }
}

/// Identity of a masked delivery returned by the authenticated guest lease.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GoalImageReceipt {
    pub owner: String,
    pub conversation: String,
    pub tool_call: String,
    pub grant: String,
    pub profile: String,
    pub target_generation: String,
    pub document_epoch: u64,
    pub plan_id: String,
    pub artifact_ref: String,
    pub artifact_hash: String,
    pub desktop_connection: String,
}

/// Desktop presentation requests identify a previously settled capture.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GoalImagePresentation {
    pub conversation_id: String,
    pub tool_call_id: String,
    pub grant_id: String,
    pub plan_id: String,
    pub artifact_ref: String,
    pub artifact_hash: String,
    pub document_epoch: u64,
    pub target_generation: String,
}

/// A weak observation of the live Host target. A disconnected or rebuilt
/// target returns no witness after restart.
pub type GoalImageTarget = std::sync::Arc<dyn Fn() -> Option<(String, u64)> + Send + Sync>;

struct LiveGoalImage {
    plan_id: String,
    tool_call: String,
    observe: GoalImageTarget,
}
type LiveGoalTargets = std::collections::HashMap<(std::path::PathBuf, String), LiveGoalImage>;
static LIVE_GOAL_TARGETS: std::sync::LazyLock<std::sync::Mutex<LiveGoalTargets>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(LiveGoalTargets::new()));

impl super::PolicyStore {
    pub fn verify_desktop_goal_image(
        &self,
        connection: &str,
        image: &GoalImagePresentation,
    ) -> Result<()> {
        let (_gate, receipt) = self.verified_goal_image(
            &image.conversation_id,
            &image.tool_call_id,
            &image.grant_id,
            &image.artifact_ref,
        )?;
        if receipt.desktop_connection != connection
            || receipt.plan_id != image.plan_id
            || receipt.document_epoch != image.document_epoch
            || receipt.target_generation != image.target_generation
            || receipt.artifact_hash != image.artifact_hash
        {
            return Err(RuleError::Scope);
        }
        Ok(())
    }

    /// Validate the Vault receipt and the current live target for this Plan under
    /// a read-only cross-DB `[t1, t2, t3]` bracket with zero write transactions.
    pub(crate) fn verified_goal_image(
        &self,
        conversation: &str,
        call: &str,
        grant: &str,
        artifact: &str,
    ) -> Result<(BrowserImageGate, GoalImageReceipt)> {
        let key = call_key(conversation, call)?;
        let deadline = crate::ReadDeadline::after(super::super::vault_store::VAULT_READ_TIMEOUT);
        if std::time::Instant::now() >= deadline {
            return Err(crate::StoreError::LockBusy.into());
        }
        let _budget = crate::ReadDeadline::enter(deadline);
        let slot = super::super::reader::reserve(&self.home, deadline)?;
        let mut target_ws: Option<String> = None;
        let artifacts = crate::ToolArtifactStore::new(&self.home);
        for attempt in 0..super::super::vault_store::MAX_JOINT_ATTEMPTS {
            let bracket = super::super::vault_store::BotAuthorityBracket::begin(
                &self.home,
                target_ws.as_deref(),
                deadline,
                attempt,
            )?;
            if bracket.is_vacuum() {
                return Err(RuleError::Scope);
            }
            let Some(vt) = bracket.open_vault_read(&self.home)? else {
                match bracket.finish(None, None)? {
                    super::super::vault_store::BracketFinish::Admitted => {
                        return Err(RuleError::Scope);
                    }
                    super::super::vault_store::BracketFinish::RetryUnrelatedWrite(_) => continue,
                }
            };
            let is_legacy_single =
                matches!(vt, super::super::vault_store::VaultReadTarget::LegacySingle);
            let conn = super::target_conn(&bracket, &vt)?;
            let outcome: Result<(GoalImageReceipt, bool)> =
                super::super::vault_store::with_read_deadline_ref(
                    conn,
                    deadline,
                    RuleError::from,
                    |c, hit| {
                        let tx = c
                            .unchecked_transaction()
                            .map_err(|err| super::read_sql_err(err, Some(hit)))?;
                        let doc = super::replay_with_deadline(
                            &tx,
                            &format!("{key}/goal"),
                            "browser_goal_image",
                            Some(hit),
                        )?
                        .ok_or(RuleError::Scope)?;
                        let receipt: GoalImageReceipt =
                            serde_json::from_value(doc).map_err(|_| RuleError::Scope)?;
                        if receipt.conversation != conversation
                            || receipt.tool_call != call
                            || receipt.grant != grant
                            || receipt.artifact_ref != artifact
                        {
                            return Err(RuleError::Scope);
                        }
                        let bot_policy_revision = if is_classic_owner(&receipt.owner) {
                            None
                        } else if receipt.owner.starts_with('@') {
                            return Err(RuleError::Scope);
                        } else if !bracket.has_bot_authority() {
                            return Err(crate::StoreError::PolicyUnavailable.into());
                        } else if is_legacy_single {
                            Some(bracket.resolve_bot_revision_in_legacy_tx(
                                &tx,
                                &receipt.owner,
                                hit,
                            )?)
                        } else {
                            match bracket.resolve_bot_revision_mid(&receipt.owner)? {
                                Some(rev) => Some(rev),
                                None => return Ok((receipt, false)),
                            }
                        };
                        {
                            let current = LIVE_GOAL_TARGETS.lock().map_err(|_| RuleError::Scope)?;
                            let target = current
                                .get(&(self.home.clone(), conversation.into()))
                                .ok_or(RuleError::Scope)?;
                            if target.plan_id != receipt.plan_id
                                || target.tool_call != call
                                || (target.observe)()
                                    != Some((
                                        receipt.target_generation.clone(),
                                        receipt.document_epoch,
                                    ))
                            {
                                return Err(RuleError::Scope);
                            }
                        }
                        verify_goal_image_in_conn(
                            &self.home,
                            &tx,
                            &receipt.owner,
                            &receipt,
                            &artifacts,
                            bot_policy_revision,
                        )?;
                        Ok((receipt, true))
                    },
                )
                .inspect_err(|err| {
                    super::invalidate_target_quick_check_on_db_err(&bracket, &vt, err)
                });
            let (receipt, verified_in_snapshot) = outcome?;
            let discovered_bot =
                (!is_classic_owner(&receipt.owner)).then_some(receipt.owner.as_str());
            match bracket.finish(discovered_bot, Some(&vt))? {
                super::super::vault_store::BracketFinish::Admitted if verified_in_snapshot => {
                    let database = match vt {
                        super::super::vault_store::VaultReadTarget::Split(vdb)
                        | super::super::vault_store::VaultReadTarget::Standalone(vdb) => vdb.conn,
                        super::super::vault_store::VaultReadTarget::LegacySingle => bracket
                            .into_legacy_conn()
                            .ok_or(crate::StoreError::PolicyUnavailable)?,
                    };
                    let gate = BrowserImageGate {
                        admission: ImageAdmission::Verified {
                            _slot: Box::new(slot),
                        },
                        database,
                        owner: receipt.owner.clone(),
                        home: self.home.clone(),
                    };
                    return Ok((gate, receipt));
                }
                super::super::vault_store::BracketFinish::Admitted => {
                    return Err(crate::StoreError::VersionChanged.into());
                }
                super::super::vault_store::BracketFinish::RetryUnrelatedWrite(ws) => {
                    if target_ws.is_none() {
                        target_ws = ws.or_else(|| discovered_bot.map(str::to_owned));
                    }
                    continue;
                }
            }
        }
        Err(crate::StoreError::VersionChanged.into())
    }
}

fn check_binding_in_conn(
    home: &Path,
    db: &rusqlite::Connection,
    owner: &str,
    workspace: &str,
    conversation: &str,
    call: &str,
    binding: &ImageGrantBinding,
    capability: &str,
    bot_policy_revision: Option<u64>,
) -> Result<()> {
    let grant = grant_key(workspace, &binding.grant_id)?;
    if super::replay(db, &format!("{grant}/revoke"), "browser_revoke")?.is_some()
        || owner != workspace
        || binding.workspace_id != workspace
        || binding.conversation_id != conversation
        || binding.tool_call_id != call
        || !current_binding_with_revision(home, db, binding, capability, bot_policy_revision)?
    {
        return Err(RuleError::ApprovalUnavailable);
    }
    Ok(())
}

fn verify_goal_image_in_conn(
    home: &Path,
    db: &rusqlite::Connection,
    owner: &str,
    receipt: &GoalImageReceipt,
    artifacts: &crate::ToolArtifactStore,
    bot_policy_revision: Option<u64>,
) -> Result<()> {
    let r = receipt;
    if r.plan_id.is_empty()
        || r.plan_id.len() > 200
        || !r
            .plan_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        || uuid::Uuid::parse_str(&r.target_generation).is_err()
        || uuid::Uuid::parse_str(&r.desktop_connection).is_err()
        || r.artifact_hash.len() != 64
        || !r
            .artifact_hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        || r.artifact_ref
            .strip_prefix("local-web-ui-artifact://")
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
            .is_none()
    {
        return Err(RuleError::Scope);
    }
    let key = call_key(&r.conversation, &r.tool_call)?;
    let obs_doc = super::replay(db, &format!("{key}/observation"), "browser_observation")?
        .ok_or(RuleError::ApprovalUnavailable)?;
    let observation: ObservationReceipt =
        serde_json::from_value(obs_doc).map_err(|_| RuleError::ApprovalUnavailable)?;
    check_binding_in_conn(
        home,
        db,
        owner,
        &r.owner,
        &r.conversation,
        &r.tool_call,
        &observation.observation,
        "local.browser.observe",
        bot_policy_revision,
    )?;
    let img_doc =
        super::replay(db, &key, "browser_image")?.ok_or(RuleError::ApprovalUnavailable)?;
    let binding: ImageGrantBinding =
        serde_json::from_value(img_doc).map_err(|_| RuleError::ApprovalUnavailable)?;
    check_binding_in_conn(
        home,
        db,
        owner,
        &r.owner,
        &r.conversation,
        &r.tool_call,
        &binding,
        "local.browser.observe",
        bot_policy_revision,
    )?;
    if observation.image.as_ref() != Some(&binding.artifact)
        || observation.document_epoch != r.document_epoch
        || binding.grant_id != r.grant
        || binding.origin.profile_id != r.profile
        || binding.origin.target_kind != TargetKind::EmbeddedWorkbench
    {
        return Err(RuleError::Scope);
    }
    let (info, _) = artifacts
        .read_browser_pixels(
            &binding.artifact,
            &crate::browser_image::ImageAccess {
                owner_bot_id: &r.owner,
                conversation_id: &r.conversation,
                tool_call_id: &r.tool_call,
                grant_active: &|g| g == r.grant,
            },
            &|| false,
        )
        .map_err(|_| RuleError::ApprovalUnavailable)?;
    if info.capture.sensitivity_class != crate::browser_image::SensitivityClass::D2
        || info.capture.document_epoch != r.document_epoch
    {
        return Err(RuleError::Scope);
    }
    Ok(())
}

impl BrowserImageGate {
    fn current_revision(&self) -> Result<Option<u64>> {
        match &self.admission {
            ImageAdmission::Live(guard, revision) => {
                guard.check()?;
                Ok(*revision)
            }
            ImageAdmission::Verified { .. } => Err(RuleError::ApprovalUnavailable),
        }
    }

    fn verify_goal_image(
        &self,
        receipt: &GoalImageReceipt,
        artifacts: &crate::ToolArtifactStore,
    ) -> Result<()> {
        verify_goal_image_in_conn(
            &self.home,
            &self.database,
            &self.owner,
            receipt,
            artifacts,
            self.current_revision()?,
        )
    }
    pub fn bind_goal_image(
        self,
        receipt: &GoalImageReceipt,
        artifacts: &crate::ToolArtifactStore,
        observe: GoalImageTarget,
    ) -> Result<()> {
        self.verify_goal_image(receipt, artifacts)?;
        let mut current = LIVE_GOAL_TARGETS.lock().map_err(|_| RuleError::Scope)?;
        if observe() != Some((receipt.target_generation.clone(), receipt.document_epoch)) {
            return Err(RuleError::Scope);
        }
        let key = call_key(&receipt.conversation, &receipt.tool_call)?;
        publish_receipt(
            &self.database,
            &format!("{key}/goal"),
            "browser_goal_image",
            &serde_json::json!(receipt),
        )?;
        self.current_revision()?;
        self.database.execute_batch("COMMIT")?;
        let key = (self.home.clone(), receipt.conversation.clone());
        if current.len() >= 1024
            && !current.contains_key(&key)
            && let Some(old) = current.keys().next().cloned()
        {
            current.remove(&old);
        }
        current.insert(
            key,
            LiveGoalImage {
                plan_id: receipt.plan_id.clone(),
                tool_call: receipt.tool_call.clone(),
                observe,
            },
        );
        Ok(())
    }

    pub fn resolve(
        &self,
        workspace: &str,
        conversation: &str,
        call: &str,
    ) -> Result<ImageGrantBinding> {
        let key = call_key(conversation, call)?;
        let doc = super::replay(&self.database, &key, "browser_image")?
            .ok_or(RuleError::ApprovalUnavailable)?;
        let binding: ImageGrantBinding =
            serde_json::from_value(doc).map_err(|_| RuleError::ApprovalUnavailable)?;
        self.check(
            workspace,
            conversation,
            call,
            &binding,
            "local.browser.observe",
        )?;
        Ok(binding)
    }

    pub fn observation(
        &self,
        workspace: &str,
        conversation: &str,
        call: &str,
    ) -> Result<ObservationReceipt> {
        let key = format!("{}/observation", call_key(conversation, call)?);
        let doc = super::replay(&self.database, &key, "browser_observation")?
            .ok_or(RuleError::ApprovalUnavailable)?;
        let receipt: ObservationReceipt =
            serde_json::from_value(doc).map_err(|_| RuleError::ApprovalUnavailable)?;
        self.check(
            workspace,
            conversation,
            call,
            &receipt.observation,
            "local.browser.observe",
        )?;
        Ok(receipt)
    }

    pub fn transfer(
        &self,
        workspace: &str,
        conversation: &str,
        call: &str,
    ) -> Result<TransferReceipt> {
        let key = format!("{}/transfer", call_key(conversation, call)?);
        let doc = super::replay(&self.database, &key, "browser_transfer")?
            .ok_or(RuleError::ApprovalUnavailable)?;
        let receipt: TransferReceipt = serde_json::from_value(doc).map_err(|_| RuleError::Scope)?;
        self.check(
            workspace,
            conversation,
            call,
            &receipt.binding,
            "local.browser.transfer",
        )?;
        Ok(receipt)
    }

    fn check(
        &self,
        workspace: &str,
        conversation: &str,
        call: &str,
        binding: &ImageGrantBinding,
        capability: &str,
    ) -> Result<()> {
        let grant = grant_key(workspace, &binding.grant_id)?;
        if super::replay(&self.database, &format!("{grant}/revoke"), "browser_revoke")?.is_some()
            || self.owner != workspace
            || binding.workspace_id != workspace
            || binding.conversation_id != conversation
            || binding.tool_call_id != call
            || !current_binding_with_revision(
                &self.home,
                &self.database,
                binding,
                capability,
                self.current_revision()?,
            )?
        {
            return Err(RuleError::ApprovalUnavailable);
        }
        Ok(())
    }
}

#[cfg(test)]
mod embedded_grant_tests {
    use super::*;

    #[test]
    fn named_profile_retirement_revokes_existing_and_rejects_late_grants() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("projects/bot");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(
            profile.join("profile.json"),
            r#"{"workspaceId":"bot","agentConversationId":"conv","displayName":"Bot","avatar":{}}"#,
        )
        .unwrap();
        let store = crate::PolicyStore::new(root.path());
        store
            .initialize(peer_protocol::LocalAccessLevel::AskBeforeLocal, "now", None)
            .unwrap();
        let id = format!("named-{}", uuid::Uuid::new_v4());
        let origin = destination("https://example.test", TargetKind::ManagedIsolated, &id).unwrap();
        let register = |call: &str| {
            store.register_browser_dispatch(
                "bot",
                "conv",
                call,
                call,
                Some(&AdmittedBrowserScope {
                    capability: "local.browser.observe",
                    revision: 1,
                    origin: Some(&origin),
                    related_origins: &[],
                }),
            )
        };
        register("first").unwrap();
        store.check_browser_grant("bot", "first").unwrap();
        store.retire_named_browser_profile(&id, "now").unwrap();
        use super::super::super::receipt_tests::AFTER_VAULT_BEGIN;
        AFTER_VAULT_BEGIN.set(Some(Box::new(|| {
            panic!("retirement replay entered writer")
        })));
        crate::PolicyStore::new(root.path())
            .retire_named_browser_profile(&id, "later")
            .unwrap();
        assert!(AFTER_VAULT_BEGIN.take().is_some());
        assert!(store.check_browser_grant("bot", "first").is_err());
        assert!(register("late").is_err());
    }

    #[test]
    fn evidence_requires_exact_admitted_scope_and_stays_with_its_principal() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("projects/bot");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("profile.json"), r#"{"workspaceId":"bot","agentConversationId":"bot-conversation","displayName":"Bot","avatar":{}}"#).unwrap();
        let store = crate::PolicyStore::new(root.path());
        store
            .initialize(peer_protocol::LocalAccessLevel::AskBeforeLocal, "now", None)
            .unwrap();
        let classic = classic_owner(root.path(), "conversation").unwrap();
        let origin = destination(
            "https://example.test",
            TargetKind::EmbeddedWorkbench,
            "profile",
        )
        .unwrap();
        for (owner, conversation) in [("bot", "bot-conversation"), (&classic, "conversation")] {
            let mut binding = ImageGrantBinding {
                workspace_id: owner.into(),
                conversation_id: conversation.into(),
                tool_call_id: "call".into(),
                grant_id: "grant".into(),
                origin: origin.clone(),
                related_origins: vec![],
                policy_revision: 1,
                rule: None,
                expires_at: chrono::Utc::now().timestamp() + 100,
                artifact: crate::ToolArtifactRef {
                    schema_version: 1,
                    conversation_id: conversation.into(),
                    sha256: "a".repeat(64),
                    bytes: 2,
                    format: crate::ToolArtifactFormat::ImageManifest,
                },
            };
            assert!(store.bind_browser_image(&binding).is_err());
            store
                .register_browser_dispatch(
                    owner,
                    conversation,
                    "call",
                    "grant",
                    Some(&AdmittedBrowserScope {
                        capability: "local.browser.observe",
                        revision: 1,
                        origin: Some(&origin),
                        related_origins: &[],
                    }),
                )
                .unwrap();
            binding.origin.profile_id = "other".into();
            assert!(store.bind_browser_image(&binding).is_err());
            binding.origin = origin.clone();
            binding.origin.target_kind = TargetKind::ManagedIsolated;
            assert!(store.bind_browser_image(&binding).is_err());
            binding.origin = origin.clone();
            binding.origin.host = "other.test".into();
            assert!(store.bind_browser_image(&binding).is_err());
            binding.origin = origin.clone();
            store.bind_browser_image(&binding).unwrap();
        }
        let bot_gate = store.browser_image_gate("bot").unwrap();
        bot_gate.resolve("bot", "bot-conversation", "call").unwrap();
        assert!(bot_gate.resolve(&classic, "conversation", "call").is_err());
        drop(bot_gate);
        let classic_gate = store
            .classic_image_gate(root.path(), "conversation")
            .unwrap();
        classic_gate
            .resolve(&classic, "conversation", "call")
            .unwrap();
        assert!(
            classic_gate
                .resolve("bot", "bot-conversation", "call")
                .is_err()
        );
        drop(classic_gate);
        assert!(
            store
                .revoke_browser_call("bot", "conversation", "call", "foreign")
                .is_err()
        );
        assert!(
            store
                .revoke_classic_browser_call(root.path(), "bot-conversation", "call", "foreign-bot")
                .is_err()
        );
        store
            .revoke_classic_browser_call(root.path(), "conversation", "call", "own")
            .unwrap();
        assert!(
            store
                .classic_image_gate(root.path(), "conversation")
                .unwrap()
                .resolve(&classic, "conversation", "call")
                .is_err()
        );
        store
            .browser_image_gate("bot")
            .unwrap()
            .resolve("bot", "bot-conversation", "call")
            .unwrap();
    }
}

#[cfg(test)]
mod goal_delivery_tests {
    use super::*;
    use crate::{
        HostToolEvidence, PolicyStore, ToolArtifactStore,
        browser_image::{ImageCapture, SensitivityClass},
    };
    use serde_json::json;

    #[test]
    fn only_the_live_d2_receipt_can_attribute_a_plan_during_commit_or_recovery() {
        let home = tempfile::tempdir().unwrap();
        let conversation = "classic-chat";
        std::fs::create_dir(home.path().join("conversations")).unwrap();
        std::fs::write(
            home.path().join("conversations/classic-chat.jsonl"),
            b"{}\n",
        )
        .unwrap();
        let owner = classic_owner(home.path(), conversation).unwrap();
        let policy = PolicyStore::new(home.path());
        policy
            .initialize(peer_protocol::LocalAccessLevel::AskBeforeLocal, "now", None)
            .unwrap();
        let artifacts = ToolArtifactStore::new(home.path());
        let scope = destination(
            "https://example.test",
            TargetKind::EmbeddedWorkbench,
            "profile",
        )
        .unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        for (call, class) in [
            ("ordinary", SensitivityClass::D2),
            ("sensitive", SensitivityClass::D3),
        ] {
            let grant = format!("grant-{call}");
            policy
                .register_browser_dispatch(
                    &owner,
                    conversation,
                    call,
                    &grant,
                    Some(&AdmittedBrowserScope {
                        capability: "local.browser.observe",
                        origin: Some(&scope),
                        related_origins: &[],
                        revision: 1,
                    }),
                )
                .unwrap();
            let expiry = chrono::Utc::now().timestamp() + 900;
            let capture = ImageCapture {
                owner_bot_id: owner.clone(),
                conversation_id: conversation.into(),
                tool_call_id: call.into(),
                grant_id: grant.clone(),
                document_epoch: 2,
                logical_width: 2,
                logical_height: 2,
                dpr: 1.,
                crop_scale_transform: [1., 0., 0., 1., 0., 0.],
                sensitivity_class: class,
                expires_at: expiry,
            };
            let pixels = png.get_ref().as_slice();
            let manifest = artifacts
                .publish_browser_image(
                    capture,
                    pixels,
                    (class == SensitivityClass::D2).then_some(pixels),
                    &|| false,
                )
                .unwrap();
            let bound = ImageGrantBinding {
                grant_id: grant.clone(),
                workspace_id: owner.clone(),
                conversation_id: conversation.into(),
                tool_call_id: call.into(),
                origin: scope.clone(),
                related_origins: vec![],
                policy_revision: 1,
                rule: None,
                artifact: manifest.clone(),
                expires_at: expiry,
            };
            policy.bind_browser_image(&bound).unwrap();
            let observation = artifacts
                .publish_browser_observation(conversation, "button", &|| false)
                .unwrap();
            let time = "2026-12-04T00:00:00Z";
            policy
                .bind_browser_observation(&ObservationReceipt {
                    observation: ImageGrantBinding {
                        artifact: observation,
                        ..bound
                    },
                    stream_id: "turn".into(),
                    document_epoch: 2,
                    captured_at: time.into(),
                    image: Some(manifest),
                })
                .unwrap();
            let goal = GoalImageReceipt {
                owner: owner.clone(),
                conversation: conversation.into(),
                tool_call: call.into(),
                grant: grant.clone(),
                profile: "profile".into(),
                target_generation: uuid::Uuid::new_v4().to_string(),
                document_epoch: 2,
                plan_id: "plan-a".into(),
                artifact_ref: format!("local-web-ui-artifact://{}", uuid::Uuid::new_v4()),
                artifact_hash: "a".repeat(64),
                desktop_connection: uuid::Uuid::new_v4().to_string(),
            };
            let grant_row = json!({"toolCallId":call,"grantId":grant,"granted":true,"duration":"once","decidedAt":time});
            let output = json!({"goalPlanId":"plan-a","documentEpoch":2,"goalTargetGeneration":goal.target_generation,"goalArtifactRef":goal.artifact_ref});
            let result = json!({"toolCallId":call,"completedAt":time,"status":"success","output":output,"outputPreview":{},
                "evidence":{"toolCallId":call,"evidenceId":"ev","summary":"Observed","artifactRefs":[goal.artifact_ref]}});
            let report = |res: &serde_json::Value, plan| {
                (HostToolEvidence {
                    conversation_id: conversation,
                    plan_id: plan,
                    stream_id: Some("turn"),
                    tool_name: "browser_observe",
                    capability_id: "local.browser.observe",
                    tool_call_id: call,
                    grant: &grant_row,
                    result: res,
                })
                .project(home.path(), None)
            };
            assert!(report(&result, None).is_err());
            let current = std::sync::Arc::new(std::sync::Mutex::new(Some((
                goal.target_generation.clone(),
                goal.document_epoch,
            ))));
            let bound = policy
                .classic_image_gate(home.path(), conversation)
                .unwrap()
                .bind_goal_image(&goal, &artifacts, {
                    let current = current.clone();
                    std::sync::Arc::new(move || current.lock().unwrap().clone())
                });
            if class == SensitivityClass::D3 {
                assert!(bound.is_err());
                continue;
            }
            bound.unwrap();
            assert!(report(&result, Some("worker-plan")).is_err());
            let mut wrong = result.clone();
            wrong["output"]["goalPlanId"] = json!("other");
            assert!(report(&wrong, None).is_err());
            for (field, value) in [
                ("documentEpoch", json!(3)),
                (
                    "goalTargetGeneration",
                    json!(uuid::Uuid::new_v4().to_string()),
                ),
                (
                    "goalArtifactRef",
                    json!(format!("local-web-ui-artifact://{}", uuid::Uuid::new_v4())),
                ),
            ] {
                let mut forged = result.clone();
                forged["output"][field] = value;
                assert!(report(&forged, None).is_err(), "{field}");
            }
            let mut presentation = GoalImagePresentation {
                conversation_id: goal.conversation.clone(),
                tool_call_id: goal.tool_call.clone(),
                grant_id: goal.grant.clone(),
                plan_id: goal.plan_id.clone(),
                artifact_ref: goal.artifact_ref.clone(),
                artifact_hash: goal.artifact_hash.clone(),
                document_epoch: goal.document_epoch,
                target_generation: goal.target_generation.clone(),
            };
            assert!(
                policy
                    .verify_desktop_goal_image(&goal.desktop_connection, &presentation)
                    .is_ok()
            );
            assert!(
                policy
                    .verify_desktop_goal_image("another-client", &presentation)
                    .is_err()
            );
            presentation.artifact_hash = "b".repeat(64);
            assert!(
                policy
                    .verify_desktop_goal_image(&goal.desktop_connection, &presentation)
                    .is_err()
            );
            let saved = report(&result, None).unwrap();
            assert!(saved.iter().all(|r| r["planId"] == "plan-a"));
            assert_eq!(report(&result, None).unwrap(), saved);
            *current.lock().unwrap() =
                Some((goal.target_generation.clone(), goal.document_epoch + 1));
            assert!(report(&result, None).is_err());
            *current.lock().unwrap() =
                Some((uuid::Uuid::new_v4().to_string(), goal.document_epoch));
            assert!(report(&result, None).is_err());
            *current.lock().unwrap() = Some((goal.target_generation.clone(), goal.document_epoch));
            policy
                .revoke_classic_browser_call(home.path(), conversation, call, "revoke")
                .unwrap();
            assert!(report(&result, None).is_err());
        }
    }
}
