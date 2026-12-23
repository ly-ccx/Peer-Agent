use super::*;
use peer_protocol::subagent_roster::*;
use serde_json::json;
impl BotProfile {
    pub(super) fn disk_document(&self) -> Result<Value, ProjectError> {
        let mut doc =
            serde_json::to_value(self).map_err(|_| ProjectError::code("SERIALIZE_ERROR"))?;
        if !self.roster_operations.is_empty() {
            doc["rosterOperations"] = json!(self.roster_operations);
        }
        Ok(doc)
    }
    pub(crate) fn validate_roster(&self) -> Result<(), ProjectError> {
        let mut ids = HashSet::new();
        if self.subagent_roster.len() > 24
            || self
                .subagent_roster
                .iter()
                .any(|i| !i.valid() || !ids.insert(&i.id))
        {
            return Err(ProjectError::code("ROSTER_INVALID"));
        }
        Ok(())
    }
}
impl BotProfileStore {
    pub(crate) fn patch_roster(
        &self,
        ws: &str,
        patch: &RosterPatch,
        chat: Option<&str>,
        guard: impl Fn() -> Result<(), ProjectError>,
    ) -> Result<Value, ProjectError> {
        if !is_valid_workspace_id(ws) || !valid_text(&patch.operation_id, 128) {
            return Err(ProjectError::code("INVALID_INPUT"));
        }
        let fingerprint = crate::sha256_json(&json!([ws, chat, patch]));
        let load = || {
            self.read_strict(ws)?
                .filter(|p| {
                    p.is_active() && p.registration_id.as_ref() == Some(&patch.registration_id)
                })
                .ok_or(ProjectError::code("REGISTRATION_CONFLICT"))
        };
        let check = |p: &BotProfile| -> Result<Option<Value>, ProjectError> {
            guard()?;
            if chat.is_some()
                && (!p.allow_chat_roster_edit
                    || matches!(patch.edit, RosterEdit::SetEditAllowed { .. }))
            {
                return Err(ProjectError::new("PERMISSION_DENIED", EDIT_DISABLED));
            }
            if let Some(op) = p
                .roster_operations
                .iter()
                .find(|x| x["operationId"] == patch.operation_id)
            {
                if op["fingerprint"] != fingerprint {
                    return Err(ProjectError::code("OPERATION_CONFLICT"));
                }
                let mut result = op["receipt"].clone();
                result["replayed"] = json!(true);
                return Ok(Some(result));
            }
            if p.subagent_roster_revision != patch.expected_revision {
                return Err(ProjectError::code("ROSTER_REVISION_CONFLICT"));
            }
            Ok(None)
        };
        let initial = load()?;
        if let Some(result) = check(&initial)? {
            return Ok(result);
        }
        let home = self
            .projects_dir
            .parent()
            .ok_or(ProjectError::code("INVALID_PATH"))?;
        let verified = if let RosterEdit::Upsert { item } = &patch.edit {
            if !item.valid() {
                return Err(ProjectError::code("INVALID_INPUT"));
            }
            Some(crate::subagent_roster::inspect(home, &initial, item)?)
        } else {
            None
        };
        let lock = self.lock_profile(ws, true)?;
        let mut p = load()?;
        if let Some(result) = check(&p)? {
            return Ok(result);
        }
        if p.model_policy != initial.model_policy {
            return Err(ProjectError::code("ROSTER_REVISION_CONFLICT"));
        }
        let (action, item, changed) = match &patch.edit {
            RosterEdit::SetEditAllowed { allowed } => {
                let changed = p.allow_chat_roster_edit != *allowed;
                p.allow_chat_roster_edit = *allowed;
                ("setEditAllowed", None, changed)
            }
            RosterEdit::Remove { id } => {
                let pos = p
                    .subagent_roster
                    .iter()
                    .position(|i| i.id == *id)
                    .ok_or(ProjectError::code("NOT_FOUND"))?;
                ("remove", Some(p.subagent_roster.remove(pos)), true)
            }
            RosterEdit::Upsert { item } => {
                if let Some(row) = p.subagent_roster.iter_mut().find(|i| i.id == item.id) {
                    let changed = row != item;
                    *row = item.clone();
                    ("update", Some(item.clone()), changed)
                } else {
                    p.subagent_roster.push(item.clone());
                    ("add", Some(item.clone()), true)
                }
            }
        };
        p.validate_roster()?;
        if changed {
            p.subagent_roster_revision = p
                .subagent_roster_revision
                .checked_add(1)
                .ok_or(ProjectError::code("REVISION_EXHAUSTED"))?;
            p.updated_at = Some(now_iso());
        }
        let receipt = json!({"ok":true,"workspaceId":ws,"registrationId":patch.registration_id,"operationId":patch.operation_id,"rosterRevision":p.subagent_roster_revision,"action":action,"profileId":item.as_ref().map(|i|&i.id),"item":item,"changed":changed,"replayed":false,"allowChatRosterEdit":p.allow_chat_roster_edit,"state":verified.as_ref().map(|v|v.0)});
        if p.roster_operations.len() >= 32 {
            p.roster_operations.drain(..p.roster_operations.len() - 31);
        }
        p.roster_operations.push(
            json!({"operationId":patch.operation_id,"fingerprint":fingerprint,"receipt":receipt}),
        );
        let mut bytes = serde_json::to_vec_pretty(&p.disk_document()?)
            .map_err(|_| ProjectError::code("SERIALIZE_ERROR"))?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_PROFILE_BYTES {
            return Err(ProjectError::code("PROFILE_TOO_LARGE"));
        }
        let write = || {
            crate::atomic_write_guarded(&self.profile_file(ws), &bytes, || {
                guard()?;
                Ok(lock.check_owned()?)
            })
        };
        if let Some((_, revision)) = verified {
            peer_runtime::manifest::RuntimeInstanceStore::new(home)
                .with_revision(revision, write)
                .map_err(|e| ProjectError::code(e.code))??;
        } else {
            write()?;
        }
        Ok(receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roster_snapshot_cas_replay_and_private_operations() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let store = BotProfileStore::new(home);
        let ws = "roster-test";
        let input = CreateBotProfile {
            workspace_id: ws,
            display_name: "Studio",
            managed: false,
            agent_conversation_id: "root",
            avatar_salt: "",
        };
        let (stale, _) = store.create(&input).unwrap();
        let path = store.profile_file(ws);
        let bytes = fs::read(&path).unwrap();
        assert_eq!(store.read(ws).unwrap(), stale);
        assert_eq!(bytes, fs::read(&path).unwrap());
        assert!(!String::from_utf8(bytes).unwrap().contains("Roster"));
        let mut patch = RosterPatch {
            registration_id: stale.registration_id.clone().unwrap(),
            expected_revision: 0,
            operation_id: "disable".into(),
            edit: RosterEdit::SetEditAllowed { allowed: false },
        };
        let apply = |p: &RosterPatch| store.patch_roster(ws, p, None, || Ok(()));
        assert_eq!(apply(&patch).unwrap()["rosterRevision"], 1);
        store.save(stale).unwrap();
        let p = store.read(ws).unwrap();
        assert!(!p.allow_chat_roster_edit);
        assert!(json!(p).get("rosterOperations").is_none());
        assert_eq!(apply(&patch).unwrap()["replayed"], true);
        patch.edit = RosterEdit::SetEditAllowed { allowed: true };
        assert_eq!(apply(&patch).unwrap_err().code, "OPERATION_CONFLICT");
        patch.operation_id = "enable".into();
        assert_eq!(apply(&patch).unwrap_err().code, "ROSTER_REVISION_CONFLICT");
        patch.expected_revision = 1;
        assert_eq!(
            store
                .patch_roster(ws, &patch, Some("root"), || Ok(()))
                .unwrap_err()
                .code,
            "PERMISSION_DENIED"
        );
        assert_eq!(apply(&patch).unwrap()["rosterRevision"], 2);
        fs::write(home.join("llm-providers.json"),json!([{"id":"peer-main","groupId":"main","provider":"openai","model":"gpt-main","apiKeyConfigured":true,"isDefault":true,"supportsVision":true}]).to_string()).unwrap();
        patch.expected_revision = 2;
        patch.operation_id = "create".into();
        patch.edit = RosterEdit::Upsert {
            item: BotSubagentProfile {
                id: "art".into(),
                name: "Art".into(),
                description: "绘制角色".into(),
                runtime_instance_id: "peer-builtin".into(),
                model_id: "main::gpt-main".into(),
                reasoning_effort: None,
            },
        };
        assert_eq!(apply(&patch).unwrap()["action"], "add");
        let (spec, rev) = crate::subagent_roster::resolve(home, ws, "art").unwrap();
        assert_eq!(rev, 3);
        assert_eq!(spec.model.as_deref(), Some("main::gpt-main"));
        assert!(crate::subagent_roster::facts(home, ws).contains("绘制角色"));
        patch.expected_revision = 3;
        patch.operation_id = "delete".into();
        patch.edit = RosterEdit::Remove { id: "art".into() };
        assert_eq!(apply(&patch).unwrap()["action"], "remove");
        assert!(!crate::subagent_roster::facts(home, ws).contains("art"));
        assert_eq!(
            crate::subagent_roster::resolve(home, ws, "art")
                .unwrap_err()
                .code,
            "PROFILE_UNAVAILABLE"
        );
    }
}
