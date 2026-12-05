//! Shared Page application service. Model callers carry an immutable Bot actor.
use crate::{
    BotProfileStore, ProjectRegistry,
    matter::MatterService,
    now_iso,
    workspace_index::{IndexPage, window},
};
use peer_protocol::pages::{
    ArchivePage, CreatePage, MatterRef, PageKind, PageOrigin, PageRecord, PageUpdateReason,
    PageUpdated, PinPage, UpdatePage,
};
use peer_store::pages::{DocumentPages, PageCommit, PageError};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};

pub(crate) mod tools;

#[derive(Debug)]
pub enum PageRejection {
    Store(PageError),
    Domain(&'static str),
    UseMatter(MatterRef),
}

impl From<PageError> for PageRejection {
    fn from(error: PageError) -> Self {
        Self::Store(error)
    }
}

impl PageRejection {
    pub fn value(&self) -> Value {
        match self {
            Self::Store(PageError::RevisionConflict(revision)) => {
                json!({"ok":false,"code":"REVISION_CONFLICT","revision":revision})
            }
            Self::Store(error) => json!({"ok":false,"code":error.code()}),
            Self::Domain(code) => json!({"ok":false,"code":code}),
            Self::UseMatter(reference) => {
                json!({"ok":false,"code":"USE_MATTER_RPC","matterRef":reference})
            }
        }
    }
}

type Result<T> = std::result::Result<T, PageRejection>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListPages {
    kind: Option<PageKind>,
    bot_id: Option<String>,
    group_chat_id: Option<String>,
    pinned: Option<bool>,
    query: Option<String>,
    #[serde(flatten)]
    page: IndexPage,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GetPage {
    page_id: String,
    revision: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageRevisions {
    page_id: String,
    #[serde(flatten)]
    page: IndexPage,
}

pub struct PageService<'a> {
    home: &'a Path,
    actor: Option<&'a str>,
    documents: DocumentPages<'a>,
}

impl<'a> PageService<'a> {
    pub fn new(home: &'a Path, actor: Option<&'a str>) -> Self {
        Self {
            home,
            actor,
            documents: DocumentPages::new(home),
        }
    }

    fn admitted_owners(&self, requested: Option<&str>) -> Result<HashSet<String>> {
        let profiles = BotProfileStore::new(self.home);
        let projects = ProjectRegistry::new(self.home)
            .list()
            .map_err(|_| PageRejection::Domain("NOT_FOUND"))?;
        Ok(projects
            .into_iter()
            .filter_map(|entry| {
                (self.actor.is_none_or(|actor| actor == entry.workspace_id)
                    && requested.is_none_or(|id| id == entry.workspace_id)
                    && profiles
                        .read(&entry.workspace_id)
                        .is_some_and(|profile| profile.is_active()))
                .then_some(entry.workspace_id)
            })
            .collect())
    }

    fn owner(&self, bot: &str) -> Result<()> {
        if self.actor.is_some_and(|actor| actor != bot)
            || ProjectRegistry::new(self.home)
                .get(bot)
                .ok()
                .flatten()
                .is_none()
            || !BotProfileStore::new(self.home)
                .read(bot)
                .is_some_and(|profile| profile.is_active())
        {
            return Err(PageError::NotFound.into());
        }
        Ok(())
    }

    fn matter(&self, reference: &MatterRef) -> Result<PageRecord> {
        self.owner(&reference.workspace_id)?;
        MatterService::new(self.home)
            .page_dossiers(&reference.workspace_id, Some(&reference.matter_id))
            .ok()
            .and_then(|mut records| records.pop())
            .ok_or(PageError::NotFound.into())
    }

    fn document(&self, id: &str) -> Result<PageRecord> {
        let record = self.documents.record(id)?;
        self.owner(&record.owner_bot_id)?;
        if record.group_chat_id.is_some() {
            return Err(PageError::NotFound.into());
        }
        Ok(record)
    }

    fn apply_pin(
        record: &mut PageRecord,
        pins: &std::collections::BTreeMap<String, peer_store::pages::PagePin>,
    ) {
        if let Some(pin) = pins.get(&record.id) {
            record.pin_revision = pin.revision;
            record.pinned = pin.pinned;
        }
    }

    pub(crate) fn document_revision(&self, id: &str) -> Result<u64> {
        let doc = self.document(id)?;
        if doc.archived {
            return Err(PageError::Archived.into());
        }
        Ok(doc.revision)
    }

    pub fn check_update_scope(&self, id: &str, expected: u64) -> Result<()> {
        let revision = self.document_revision(id)?;
        if revision != expected {
            return Err(PageError::RevisionConflict(revision).into());
        }
        Ok(())
    }

    pub fn request(&self, method: &str, params: Value) -> Result<(Value, Option<PageUpdated>)> {
        match method {
            "list" => Ok((self.list(parse(params)?)?, None)),
            "get" => Ok((self.get(parse(params)?)?, None)),
            "revisions" => {
                let PageRevisions { page_id, page } = parse(params)?;
                self.reject_matter_write(&page_id)?;
                self.document(&page_id)?;
                let (revision, versions) = self.documents.revisions(&page_id)?;
                Ok((
                    window_reply(versions, &(self.actor, &page_id, revision), &page)?,
                    None,
                ))
            }
            "create" => {
                let request: CreatePage = parse(params)?;
                let owner = request
                    .owner_bot_id
                    .as_deref()
                    .or(self.actor)
                    .ok_or(PageRejection::Domain("OWNER_BOT_REQUIRED"))?
                    .to_owned();
                self.owner(&owner)?;
                if request.group_chat_id.is_some() {
                    return Err(PageRejection::Domain("GROUP_SCOPE_UNAVAILABLE"));
                }
                if let Some(PageOrigin::Matter {
                    workspace_id,
                    matter_id,
                }) = &request.origin_ref
                {
                    self.matter(&MatterRef {
                        workspace_id: workspace_id.clone(),
                        matter_id: matter_id.clone(),
                    })?;
                }
                self.commit_document(PageUpdateReason::Created, || {
                    self.documents.create(request, owner, now_iso())
                })
            }
            "update" => {
                let request: UpdatePage = parse(params)?;
                self.reject_matter_write(&request.page_id)?;
                self.document(&request.page_id)?;
                let reason = if request.restore_revision.is_some() {
                    PageUpdateReason::Restored
                } else {
                    PageUpdateReason::Updated
                };
                self.commit_document(reason, || self.documents.update(request, now_iso()))
            }
            "archive" if self.actor.is_none() => {
                let request: ArchivePage = parse(params)?;
                self.reject_matter_write(&request.page_id)?;
                self.document(&request.page_id)?;
                self.commit_document(PageUpdateReason::Archived, || {
                    self.documents.archive(request, now_iso())
                })
            }
            "pin" if self.actor.is_none() => {
                let request: PinPage = parse(params)?;
                if request.group_chat_id.is_some() {
                    return Err(PageRejection::Domain("GROUP_SCOPE_UNAVAILABLE"));
                }
                let id = request.page_id.clone();
                if let Some(reference) = matter_ref(&id) {
                    self.matter(&reference)?;
                } else {
                    self.document(&id)?;
                }
                let (pin, changed) = self.documents.pin(request)?;
                let event = changed.then_some(PageUpdated {
                    page_id: id,
                    revision: pin.revision,
                    reason: PageUpdateReason::Pinned,
                });
                Ok((json!({"ok":true,"pin":pin}), event))
            }
            _ => Err(PageRejection::Domain("INVALID_INPUT")),
        }
    }

    fn commit_document(
        &self,
        reason: PageUpdateReason,
        publish: impl FnOnce() -> std::result::Result<PageCommit, PageError>,
    ) -> Result<(Value, Option<PageUpdated>)> {
        // A failing personal overlay must not interrupt notification after a HEAD commit.
        let pins = self
            .actor
            .is_none()
            .then(|| self.documents.pins())
            .transpose()?;
        let commit = publish()?;
        let mut record = commit.record;
        if let Some(pins) = &pins {
            Self::apply_pin(&mut record, pins);
        }
        // An operation replay may be the first notification a subscriber receives.
        let event = Some(PageUpdated {
            page_id: record.id.clone(),
            revision: record.revision,
            reason,
        });
        Ok((
            json!({"ok":true,"record":record,"hash":commit.sha256}),
            event,
        ))
    }

    fn reject_matter_write(&self, id: &str) -> Result<()> {
        if let Some(reference) = matter_ref(id) {
            self.matter(&reference)?;
            return Err(PageRejection::UseMatter(reference));
        }
        Ok(())
    }

    fn get(&self, params: GetPage) -> Result<Value> {
        let pins = if self.actor.is_none() {
            self.documents.pins()?
        } else {
            Default::default()
        };
        if let Some(reference) = matter_ref(&params.page_id) {
            let mut record = self.matter(&reference)?;
            if params
                .revision
                .is_some_and(|revision| revision != record.revision)
            {
                return Err(PageError::RevisionUnavailable.into());
            }
            Self::apply_pin(&mut record, &pins);
            return Ok(json!({"ok":true,"record":record,"matterRef":reference}));
        }
        self.document(&params.page_id)?;
        let (mut record, version, content) =
            self.documents.get(&params.page_id, params.revision)?;
        Self::apply_pin(&mut record, &pins);
        Ok(json!({"ok":true,"record":record,"version":version,"content":content}))
    }

    fn list(&self, params: ListPages) -> Result<Value> {
        let mut owners = self.admitted_owners(params.bot_id.as_deref())?;
        if params
            .query
            .as_ref()
            .is_some_and(|query| query.chars().count() > 160)
        {
            return Err(PageError::Invalid.into());
        }
        let query = params
            .query
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let pins = if self.actor.is_none() {
            self.documents.pins()?
        } else {
            Default::default()
        };
        let mut items = Vec::new();
        let group = params
            .group_chat_id
            .as_ref()
            .map(|id| {
                crate::group_chat::GroupChatOrchestrator::new(self.home)
                    .get(id)
                    .map_err(|_| PageRejection::Domain("NOT_FOUND"))
            })
            .transpose()?;
        if let Some(group) = &group {
            owners.retain(|owner| {
                group
                    .effective_members
                    .iter()
                    .any(|member| &member.bot_id == owner)
            });
            for id in &group.meta.pinned_page_ids {
                let Ok(page) = self.get(GetPage {
                    page_id: id.clone(),
                    revision: None,
                }) else {
                    continue;
                };
                let Ok(mut record) = serde_json::from_value::<PageRecord>(page["record"].clone())
                else {
                    continue;
                };
                if owners.contains(&record.owner_bot_id)
                    && params.kind.is_none_or(|kind| kind == record.kind)
                {
                    record.group_chat_id = Some(group.meta.id.clone());
                    record.pinned = true;
                    record.pin_revision = group.meta.revision;
                    items.push(record);
                }
            }
        }
        if params.group_chat_id.is_none() {
            if params.kind != Some(PageKind::MatterDossier) {
                items.extend(self.documents.records()?.into_iter().filter(|record| {
                    owners.contains(&record.owner_bot_id) && record.group_chat_id.is_none()
                }));
            }
            if params.kind != Some(PageKind::Document) {
                let mut service = MatterService::new(self.home);
                if owners.len() > 1 {
                    service
                        .begin_page_read()
                        .map_err(|_| PageRejection::Domain("MATTER_UNAVAILABLE"))?;
                }
                for owner in &owners {
                    let records = service
                        .page_dossiers(owner, None)
                        .map_err(|_| PageRejection::Domain("MATTER_UNAVAILABLE"))?;
                    items.extend(records);
                }
            }
        }
        items.retain_mut(|record| {
            if group.is_none() {
                Self::apply_pin(record, &pins);
            }
            params.pinned.is_none_or(|pinned| record.pinned == pinned)
                && record.title.to_lowercase().contains(&query)
        });
        items.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        window_reply(
            items,
            &(
                self.actor,
                params.kind,
                params.bot_id,
                params.group_chat_id,
                params.pinned,
                query,
            ),
            &params.page,
        )
    }
}

fn window_reply<T: serde::Serialize>(
    items: Vec<T>,
    scope: &impl serde::Serialize,
    page: &IndexPage,
) -> Result<Value> {
    let result = window(items, scope, page).map_err(|error| PageRejection::Domain(error.code))?;
    Ok(
        json!({"ok":true,"items":result.items,"nextCursor":result.next_cursor,"snapshotRevision":result.snapshot_revision}),
    )
}

fn parse<T: DeserializeOwned>(params: Value) -> Result<T> {
    serde_json::from_value(params).map_err(|_| PageError::Invalid.into())
}

fn matter_ref(id: &str) -> Option<MatterRef> {
    let (workspace_id, matter_id) = id.strip_prefix("matter:")?.rsplit_once(':')?;
    Some(MatterRef {
        workspace_id: workspace_id.to_owned(),
        matter_id: matter_id.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_filter_respects_actor_active_profiles_and_resends_the_original_revision() {
        let home = tempfile::tempdir().unwrap();
        let reg = ProjectRegistry::new(home.path());
        let profiles = BotProfileStore::new(home.path());
        let mut ids = Vec::new();
        let work = tempfile::tempdir().unwrap();
        for name in ["one", "two", "broken", "archived"] {
            let path = work.path().join(name);
            std::fs::create_dir(&path).unwrap();
            let id = reg
                .register(path.to_str().unwrap(), None)
                .unwrap()
                .workspace_id;
            profiles
                .create(&crate::profile::CreateBotProfile {
                    workspace_id: &id,
                    display_name: name,
                    managed: false,
                    agent_conversation_id: name,
                    avatar_salt: name,
                })
                .unwrap();
            ids.push(id);
        }
        profiles.archive(&ids[3]).unwrap();
        std::fs::write(profiles.profile_file(&ids[2]), b"{").unwrap();
        let service = PageService::new(home.path(), None);
        for (id, matched) in [
            (&ids[0], true),
            (&ids[1], true),
            (&ids[2], false),
            (&ids[3], false),
        ] {
            assert_eq!(
                service.admitted_owners(Some(id)).unwrap().contains(id),
                matched
            );
        }
        assert_eq!(service.admitted_owners(None).unwrap().len(), 2);
        assert!(service.admitted_owners(Some("absent")).unwrap().is_empty());
        assert!(
            PageService::new(home.path(), Some(&ids[0]))
                .admitted_owners(Some(&ids[1]))
                .unwrap()
                .is_empty()
        );
        let create = json!({"operationId":"create","ownerBotId":ids[0],"title":"Page","format":"markdown","content":"one"});
        let (first, notice) = service.request("create", create.clone()).unwrap();
        let id = first["record"]["id"].as_str().unwrap();
        let update = json!({"operationId":"change","pageId":id,"expectedRevision":1,"patch":{"content":"two"}});
        let (_, new_notice) = service.request("update", update.clone()).unwrap();
        let (_, replay) = service.request("update", update).unwrap();
        assert_eq!(json!(new_notice.unwrap()), json!(replay.unwrap()));
        let (_, old_notice) = service.request("create", create).unwrap();
        assert_eq!(json!(old_notice.unwrap()), json!(notice.unwrap()));
        assert_eq!(service.documents.record(id).unwrap().revision, 2);
    }
}
