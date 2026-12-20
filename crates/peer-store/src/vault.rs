//! Vault Markdown shares the local writer lock and uses handle-relative I/O.
//! The operation journal contains only hashes and public metadata.
use crate::{
    BoundDirectory, DirectoryLock,
    memory_markdown::{credential_kind, legacy_memory_secret_reason},
};
use peer_protocol::{
    memory::MemoryErrorCode as FsCode,
    vault::{
        DeleteVaultTemplate, SaveVaultTemplate, SetVaultGlobalRules, VaultGlobalRules,
        VaultTemplate, VaultTemplateSummary,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};

const RULES_FILE: &str = "GLOBAL_RULES.md";
const RULES_LIMIT: usize = 32 * 1024;
const TEMPLATE_LIMIT: usize = 64 * 1024;
const RECEIPT_LIMIT: usize = 4096;
const MISSING: &str = "missing";
const TEMPLATE_METADATA: &str = "<!-- peer-template ";

#[derive(Debug, PartialEq, Eq)]
pub enum VaultError {
    InvalidInput,
    PathEscape,
    Unavailable,
    TooLarge,
    InvalidMarkdown,
    Sensitive {
        line: usize,
        field: &'static str,
        kind: &'static str,
    },
    NotFound,
    Archived,
    RevisionConflict {
        revision: String,
    },
    OperationConflict,
}

impl VaultError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput => "INVALID_INPUT",
            Self::PathEscape => "VAULT_PATH_ESCAPE",
            Self::Unavailable => "VAULT_UNAVAILABLE",
            Self::TooLarge => "VAULT_SIZE_LIMIT",
            Self::InvalidMarkdown => "INVALID_VAULT_MARKDOWN",
            Self::Sensitive { .. } => "VAULT_SECRET_REJECTED",
            Self::NotFound => "NOT_FOUND",
            Self::Archived => "TEMPLATE_ARCHIVED",
            Self::RevisionConflict { .. } => "REVISION_CONFLICT",
            Self::OperationConflict => "OPERATION_ID_CONFLICT",
        }
    }
}

impl From<FsCode> for VaultError {
    fn from(error: FsCode) -> Self {
        match error {
            FsCode::ParseWarning => Self::TooLarge,
            FsCode::PathEscape => Self::PathEscape,
            FsCode::NotFound => Self::NotFound,
            _ => Self::Unavailable,
        }
    }
}

type Result<T> = std::result::Result<T, VaultError>;

fn sha(input: &[u8]) -> String {
    format!("{:x}", Sha256::digest(input))
}

fn revision(bytes: Option<&[u8]>) -> String {
    bytes.map_or_else(|| MISSING.into(), sha)
}

fn fingerprint(input: &impl Serialize) -> Result<String> {
    serde_json::to_vec(input)
        .map(|bytes| sha(&bytes))
        .map_err(|_| VaultError::InvalidInput)
}

fn admit(text: &str, field: &'static str, limit: usize) -> Result<()> {
    if text.len() > limit {
        return Err(VaultError::TooLarge);
    }
    for (index, line) in text.lines().enumerate() {
        if let Some(kind) = credential_kind(line)
            .map(|kind| kind.code())
            .or_else(|| legacy_memory_secret_reason(line))
        {
            return Err(VaultError::Sensitive {
                line: index + 1,
                field,
                kind,
            });
        }
    }
    // Some credential formats can span line separators.
    if credential_kind(text).is_some() || legacy_memory_secret_reason(text).is_some() {
        return Err(VaultError::Sensitive {
            line: 1,
            field,
            kind: "sensitive",
        });
    }
    Ok(())
}

fn template_name(id: &str) -> Result<String> {
    if id.is_empty()
        || id.len() > 64
        || !id.as_bytes()[0].is_ascii_lowercase() && !id.as_bytes()[0].is_ascii_digit()
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte))
        || matches!(id, "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|prefix| {
            id.strip_prefix(prefix)
                .is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit())
        })
    {
        return Err(VaultError::InvalidInput);
    }
    Ok(format!("{id}.md"))
}

#[derive(Deserialize, Serialize)]
struct TemplateMeta {
    title: String,
    archived: bool,
    operation: String,
}

fn parse_template(id: &str, bytes: Vec<u8>) -> Result<VaultTemplate> {
    let revision = sha(&bytes);
    let raw = String::from_utf8(bytes).map_err(|_| VaultError::InvalidMarkdown)?;
    let (title, archived, content) = if let Some(raw) = raw.strip_prefix(TEMPLATE_METADATA) {
        let (metadata, body) = raw.split_once('\n').ok_or(VaultError::InvalidMarkdown)?;
        let metadata = metadata
            .strip_suffix(" -->")
            .ok_or(VaultError::InvalidMarkdown)?;
        let meta: TemplateMeta =
            serde_json::from_str(metadata).map_err(|_| VaultError::InvalidMarkdown)?;
        (meta.title, meta.archived, body.to_owned())
    } else {
        (id.to_owned(), false, raw)
    };
    admit(&title, "title", 640)?;
    admit(&content, "content", TEMPLATE_LIMIT)?;
    Ok(VaultTemplate {
        summary: VaultTemplateSummary {
            id: id.to_owned(),
            title,
            revision,
            archived,
        },
        content,
    })
}

fn render_template(title: &str, archived: bool, operation: &str, content: &str) -> Result<Vec<u8>> {
    if title.trim().is_empty() || title.chars().count() > 160 || title.chars().any(char::is_control)
    {
        return Err(VaultError::InvalidInput);
    }
    admit(title, "title", 640)?;
    admit(content, "content", TEMPLATE_LIMIT)?;
    let metadata = serde_json::to_string(&TemplateMeta {
        title: title.to_owned(),
        archived,
        operation: operation.to_owned(),
    })
    .map_err(|_| VaultError::InvalidInput)?
    .replace('<', "\\u003c")
    .replace('>', "\\u003e");
    let file = format!("{TEMPLATE_METADATA}{metadata} -->\n{content}");
    if file.len() > TEMPLATE_LIMIT {
        return Err(VaultError::TooLarge);
    }
    Ok(file.into_bytes())
}

#[derive(Deserialize, Serialize)]
struct Operation {
    operation: String,
    fingerprint: String,
    template_id: Option<String>,
    expected_revision: String,
    revision: String,
    summary: Option<VaultTemplateSummary>,
}

impl Operation {
    fn target(&self, vault: &BoundDirectory) -> Result<(BoundDirectory, String, usize)> {
        match &self.template_id {
            Some(id) => Ok((
                vault.child("templates", true)?,
                template_name(id)?,
                TEMPLATE_LIMIT,
            )),
            None => Ok((vault.clone(), RULES_FILE.into(), RULES_LIMIT)),
        }
    }

    fn file(&self) -> String {
        format!("{}.json", self.operation)
    }
}

pub struct Vault<'a> {
    home: &'a Path,
}

impl<'a> Vault<'a> {
    pub fn new(home: &'a Path) -> Self {
        Self { home }
    }

    fn directory(&self, create: bool) -> Result<BoundDirectory> {
        Ok(BoundDirectory::open(self.home)?.child("vault", create)?)
    }

    pub fn global_rules(&self) -> Result<VaultGlobalRules> {
        let file = match self.directory(false) {
            Ok(root) => root.read_file(RULES_FILE, RULES_LIMIT)?,
            Err(VaultError::NotFound) => None,
            Err(error) => return Err(error),
        };
        let revision = revision(file.as_deref());
        let content =
            String::from_utf8(file.unwrap_or_default()).map_err(|_| VaultError::InvalidMarkdown)?;
        admit(&content, "content", RULES_LIMIT)?;
        Ok(VaultGlobalRules { revision, content })
    }

    pub fn set_global_rules(
        &self,
        request: SetVaultGlobalRules,
    ) -> Result<(VaultGlobalRules, bool)> {
        admit(&request.content, "content", RULES_LIMIT)?;
        let operation = Operation {
            operation: operation_key(&request.operation_id)?,
            fingerprint: fingerprint(&request)?,
            template_id: None,
            expected_revision: request.expected_revision,
            revision: sha(request.content.as_bytes()),
            summary: None,
        };
        let (receipt, changed) =
            self.apply(operation, |_| Ok(request.content.as_bytes().to_vec()))?;
        Ok((
            VaultGlobalRules {
                revision: receipt.revision,
                content: request.content,
            },
            changed,
        ))
    }

    pub fn templates(&self) -> Result<Vec<VaultTemplateSummary>> {
        let directory = match self
            .directory(false)
            .and_then(|root| root.child("templates", false).map_err(Into::into))
        {
            Ok(directory) => directory,
            Err(VaultError::NotFound) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        directory
            .names()?
            .into_iter()
            .filter_map(|name| {
                let id = name.strip_suffix(".md")?;
                (template_name(id).ok().as_deref() == Some(&name)).then(|| {
                    let bytes = directory
                        .read_file(&name, TEMPLATE_LIMIT)?
                        .ok_or(VaultError::NotFound)?;
                    Ok(parse_template(id, bytes)?.summary)
                })
            })
            .collect()
    }

    pub fn template(&self, id: &str) -> Result<VaultTemplate> {
        let name = template_name(id)?;
        let bytes = self
            .directory(false)?
            .child("templates", false)?
            .read_file(&name, TEMPLATE_LIMIT)?
            .ok_or(VaultError::NotFound)?;
        parse_template(id, bytes)
    }

    pub fn save_template(&self, request: SaveVaultTemplate) -> Result<(VaultTemplate, bool)> {
        let key = operation_key(&request.operation_id)?;
        let id = request
            .template_id
            .clone()
            .unwrap_or_else(|| key[..32].to_owned());
        template_name(&id)?;
        let bytes = render_template(&request.title, false, &key, &request.content)?;
        let summary = parse_template(&id, bytes.clone())?.summary;
        let operation = Operation {
            operation: key,
            fingerprint: fingerprint(&request)?,
            template_id: Some(id.clone()),
            expected_revision: request.expected_revision.unwrap_or_else(|| MISSING.into()),
            revision: summary.revision.clone(),
            summary: Some(summary),
        };
        let (receipt, changed) = self.apply(operation, |prior| {
            if let Some(prior) = prior {
                // Permit replacing invalid manually edited text after CAS, while
                // preserving the archive boundary when the metadata is valid.
                if parse_template(&id, prior.to_vec())
                    .is_ok_and(|template| template.summary.archived)
                {
                    return Err(VaultError::Archived);
                }
            }
            Ok(bytes)
        })?;
        Ok((
            VaultTemplate {
                summary: receipt.summary.ok_or(VaultError::Unavailable)?,
                content: request.content,
            },
            changed,
        ))
    }

    pub fn delete_template(
        &self,
        request: DeleteVaultTemplate,
    ) -> Result<(VaultTemplateSummary, bool)> {
        let operation = Operation {
            operation: operation_key(&request.operation_id)?,
            fingerprint: fingerprint(&request)?,
            template_id: Some(request.template_id.clone()),
            expected_revision: request.expected_revision,
            revision: String::new(),
            summary: None,
        };
        let key = operation.operation.clone();
        let (receipt, changed) = self.apply(operation, |prior| {
            let template = parse_template(
                &request.template_id,
                prior.ok_or(VaultError::NotFound)?.to_vec(),
            )?;
            if template.summary.archived {
                return Err(VaultError::Archived);
            }
            render_template(&template.summary.title, true, &key, "")
        })?;
        Ok((receipt.summary.ok_or(VaultError::Unavailable)?, changed))
    }

    fn apply(
        &self,
        mut operation: Operation,
        render: impl FnOnce(Option<&[u8]>) -> Result<Vec<u8>>,
    ) -> Result<(Operation, bool)> {
        let vault = self.directory(true)?;
        let lock = DirectoryLock::acquire(
            &vault.path().join("mutation"),
            Duration::from_millis(750),
            None,
        )
        .map_err(|_| VaultError::Unavailable)?;
        vault.check_current()?;
        let journal = vault.child("operations", true)?;
        recover(&vault, &journal)?;
        if let Some(prior) = read_operation(&journal, &operation.file())? {
            if prior.fingerprint != operation.fingerprint {
                return Err(VaultError::OperationConflict);
            }
            return Ok((prior, false));
        }
        let (directory, name, limit) = operation.target(&vault)?;
        let before = directory.read_file(&name, limit)?;
        let previous = revision(before.as_deref());
        if previous != operation.expected_revision {
            return Err(VaultError::RevisionConflict { revision: previous });
        }
        let bytes = render(before.as_deref())?;
        operation.revision = sha(&bytes);
        if let Some(id) = &operation.template_id {
            operation.summary = Some(parse_template(id, bytes.clone())?.summary);
        }
        let result = serde_json::to_vec(&operation).map_err(|_| VaultError::Unavailable)?;
        let check_lock = || lock.check_owned().map_err(|_| FsCode::StorageUnavailable);
        journal.write_file("pending.json", &result, check_lock)?;
        directory.write_file(&name, &bytes, || {
            check_lock()?;
            if revision(directory.read_file(&name, limit)?.as_deref()) != previous {
                return Err(FsCode::RevisionConflict);
            }
            Ok(())
        })?;
        journal.write_file(&operation.file(), &result, check_lock)?;
        journal.remove_file("pending.json")?;
        let changed = previous != operation.revision;
        Ok((operation, changed))
    }
}

fn operation_key(id: &str) -> Result<String> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
    {
        return Err(VaultError::InvalidInput);
    }
    Ok(sha(id.as_bytes()))
}

fn read_operation(journal: &BoundDirectory, file: &str) -> Result<Option<Operation>> {
    journal
        .read_file(file, RECEIPT_LIMIT)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| VaultError::Unavailable))
        .transpose()
}

fn recover(vault: &BoundDirectory, journal: &BoundDirectory) -> Result<()> {
    let Some(pending) = read_operation(journal, "pending.json")? else {
        return Ok(());
    };
    if read_operation(journal, &pending.file())?.is_none() {
        let (directory, name, limit) = pending.target(vault)?;
        if revision(directory.read_file(&name, limit)?.as_deref()) == pending.revision {
            let bytes = serde_json::to_vec(&pending).map_err(|_| VaultError::Unavailable)?;
            journal.write_file(&pending.file(), &bytes, || Ok(()))?;
        }
    }
    journal.remove_file("pending.json")?;
    Ok(())
}
