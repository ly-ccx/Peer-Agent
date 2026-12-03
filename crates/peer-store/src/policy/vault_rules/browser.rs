//! Exact browser origins have no path, user information, wildcard, or implicit port.
use super::{Result, RuleError};
use peer_protocol::browser::{BrowserOriginScope, TargetKind};
use std::net::{IpAddr, Ipv4Addr};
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
/// The transaction orders the first transport poll with Vault and Bot revocation.
pub struct BrowserImageGate {
    database: rusqlite::Connection,
}

fn current_binding(
    db: &rusqlite::Connection,
    binding: &ImageGrantBinding,
    capability: &str,
) -> Result<bool> {
    use peer_protocol::vault::{VaultRuleDecision, VaultScopeConstraint};
    let policy = super::current(db, &binding.workspace_id)?;
    if binding.expires_at <= chrono::Utc::now().timestamp()
        || binding.policy_revision != policy.revision
        || binding.related_origins.len() > 8
    {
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
fn ensure_unrevoked(db: &rusqlite::Connection, grant: &str) -> Result<()> {
    if super::replay(db, &format!("{grant}/revoke"), "browser_revoke")?.is_some() {
        return Err(RuleError::ApprovalUnavailable);
    }
    Ok(())
}
impl super::PolicyStore {
    /// Record the identity supplied by the admitted Core call before starting its adapter.
    pub fn register_browser_grant(
        &self,
        workspace: &str,
        conversation: &str,
        call: &str,
        grant: &str,
    ) -> Result<()> {
        self.read_existing(workspace)?;
        let key = call_key(conversation, call)?;
        let grant_key = grant_key(workspace, grant)?;
        let owner = serde_json::json!({"workspace":workspace,"conversation":conversation,"call":call,"grant":grant});
        self.vault_write(|tx| {
            publish_receipt(tx, &format!("{key}/owner"), "browser_owner", &owner)?;
            publish_receipt(tx, &grant_key, "browser_grant", &serde_json::json!(key))?;
            ensure_unrevoked(tx, &grant_key)
        })
    }

    pub fn check_browser_grant(&self, workspace: &str, grant: &str) -> Result<()> {
        let db = self.connect(false)?;
        let key = grant_key(workspace, grant)?;
        super::replay(&db, &key, "browser_grant")?.ok_or(RuleError::ApprovalUnavailable)?;
        ensure_unrevoked(&db, &key)
    }

    pub fn revoke_browser_call(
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
        let signature = super::hash(&("revoke_browser_call", workspace, conversation, call))?;
        self.vault_write(|tx| {
            if let Some(result) = super::replay(tx, operation, &signature)? {
                return Ok(result);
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
            || origin.target_kind != TargetKind::ManagedIsolated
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
        self.read_existing(&binding.workspace_id)?;
        self.vault_write(|tx| {
            let capability = if kind == "browser_transfer" {
                "local.browser.transfer"
            } else {
                "local.browser.observe"
            };
            if !current_binding(tx, binding, capability)? {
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
        self.read_existing(workspace)?;
        let database = self.connect(true)?;
        database.execute_batch("BEGIN IMMEDIATE")?;
        Ok(BrowserImageGate { database })
    }

    pub fn revoke_browser_image(&self, workspace: &str, grant_id: &str) -> Result<()> {
        self.vault_write(|tx| {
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

impl BrowserImageGate {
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
            || binding.workspace_id != workspace
            || binding.conversation_id != conversation
            || binding.tool_call_id != call
            || !current_binding(&self.database, binding, capability)?
        {
            return Err(RuleError::ApprovalUnavailable);
        }
        Ok(())
    }
}
