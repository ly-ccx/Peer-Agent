use super::*;

impl NativeProjectHost {
    pub(super) fn require_held_or_acquire_lease(
        &self,
        workspace_id: &str,
    ) -> Result<(), ProjectError> {
        if self.holds_lease(workspace_id) {
            return Ok(());
        }
        match self.ensure_lease(workspace_id)? {
            LeaseStatus::Acquired { .. } => Ok(()),
            LeaseStatus::HeldByOther(_) => Err(ProjectError::code("LEASE_HELD_BY_OTHER")),
        }
    }

    pub fn lifecycle_anchor(
        &self,
        profile: &BotProfile,
        anchor: peer_store::matter::v10::LifecycleAnchor,
        text: &str,
    ) -> Result<String, ProjectError> {
        let mut fg = foreground::Foreground::open(self, profile)?;
        let f = fg.fence(self, &profile.workspace_id)?;
        let id = fg
            .kernel
            .lifecycle_anchor(f, &fg.bot, &fg.logical, anchor, text)
            .map_err(foreground::error)?;
        for _ in 0..64 {
            let Some(next) = fg
                .kernel
                .commit_next_timeline_item(f, &fg.logical)
                .map_err(foreground::error)?
            else {
                break;
            };
            if next == id {
                break;
            }
        }
        Ok(id)
    }

    /// Ensure an active Bot profile & `project_agent` conversation exist for an already registered workspace.
    pub fn ensure_bot(
        &self,
        workspace_id: &str,
        managed: bool,
        display_name: Option<&str>,
    ) -> Result<(BotProfile, bool), ProjectError> {
        let _lock = self.registry.lock()?;
        let entry = self
            .registry
            .get(workspace_id)?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        self.registry.check_project_path(Path::new(&entry.path))?;
        self.ensure_registered_bot(&entry, managed, display_name)
    }

    pub(crate) fn bind_logical_bot(&self, profile: BotProfile) -> Result<BotProfile, ProjectError> {
        use peer_store::matter::v10::{Error, MatterKernelV10};
        let mut k = MatterKernelV10::open_live(&self.data_home).map_err(|err| match err {
            Error::Version(0..=9) => ProjectError::code("offline_cutover_required"),
            #[cfg(test)]
            other => ProjectError::new("MATTER_STORE_UNAVAILABLE", format!("{other:?}")),
            #[cfg(not(test))]
            _ => ProjectError::code("MATTER_STORE_UNAVAILABLE"),
        })?;
        let w = &profile.workspace_id;
        if let Some(bot) = &profile.registration_id {
            k.register_bot(w, bot)
                .map_err(|_| ProjectError::code("REGISTRATION_CONFLICT"))?;
            Ok(profile)
        } else {
            self.profiles.bind_installed_registration(w, &k)
        }
    }

    pub(crate) fn ensure_registered_bot(
        &self,
        entry: &ProjectRegistryEntry,
        managed: bool,
        display_name: Option<&str>,
    ) -> Result<(BotProfile, bool), ProjectError> {
        let workspace_id = &entry.workspace_id;
        if let Some(existing) = self.profiles.read(workspace_id) {
            if !existing.is_active() {
                return Err(ProjectError::code("ARCHIVED"));
            }
            return Ok((self.bind_logical_bot(existing)?, false));
        }
        let default_name = Path::new(&entry.path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Project");
        let name = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_name);
        let locator = uuid::Uuid::new_v4().to_string();
        let (profile, created) = self.profiles.create(&CreateBotProfile {
            workspace_id,
            display_name: name,
            managed,
            agent_conversation_id: &locator,
            avatar_salt: "",
        })?;
        let _ = PolicyStore::new(&self.data_home);
        Ok((self.bind_logical_bot(profile)?, created))
    }

    /// Accept a Bot's offered README generation task (`bot-lifecycle.mjs#acceptReadme`).
    pub fn accept_readme(
        &self,
        workspace_id: &str,
        worker_model_selection: Value,
    ) -> Result<Value, ProjectError> {
        let mut profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        if profile.is_global() {
            return Ok(json!({ "ok": false, "code": "OFFER_MISSING" }));
        }
        let Some(offer) = profile.readme_offer.as_ref() else {
            return Ok(json!({ "ok": false, "code": "OFFER_MISSING" }));
        };
        if offer["offered"] != true {
            return Ok(json!({ "ok": false, "code": "OFFER_MISSING" }));
        }
        if offer["accepted"] == true {
            return Ok(json!({ "ok": true, "reused": true, "profile": profile }));
        }
        let conv_id = self.logical_main(&profile)?;
        let ws_entry = self
            .registry
            .get(workspace_id)?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let ws_path = PathBuf::from(&ws_entry.path);
        match self.ensure_lease(workspace_id)? {
            LeaseStatus::Acquired { .. } => {}
            LeaseStatus::HeldByOther(_) => {
                return Err(ProjectError::code("desktop_approval_required"));
            }
        }
        let responsibility = self
            .memory
            .visible_search_items(Some(workspace_id))
            .into_iter()
            .find(|m| m.scope == "project" && m.kind == "responsibility" && m.pinned)
            .map(|m| m.text.trim().to_owned())
            .unwrap_or_default();
        let display_name = if profile.display_name.trim().is_empty() {
            "这个项目"
        } else {
            profile.display_name.trim()
        };
        let brief = [
            format!("在「{display_name}」的文件夹里写一份 README，记录这个机器人的职责。"),
            if responsibility.is_empty() {
                "职责以用户刚刚说的为准。".to_owned()
            } else {
                format!("职责：{responsibility}")
            },
        ]
        .join("\n");
        let anchor_id = self.lifecycle_anchor(
            &profile,
            peer_store::matter::v10::LifecycleAnchor::Readme,
            &brief,
        )?;
        let summary = self.supervisor.spawn_session(
            SpawnSessionRequest {
                workspace_id: workspace_id.to_owned(),
                workspace_path: ws_path,
                parent_conversation_id: conv_id,
                anchor_message_ids: vec![anchor_id],
                input_id: format!("readme-{workspace_id}"),
                surface: match self.host_identity.surface() {
                    HostSurface::Desktop => "desktop".to_owned(),
                    HostSurface::Tui => "tui".to_owned(),
                },
                title: "写 README".to_owned(),
                brief: brief.clone(),
                kind: "docs".to_owned(),
                read_only: false,
                resource_tags: Vec::new(),
                required_capabilities: vec![
                    "local.file.write".to_owned(),
                    "local.file.read".to_owned(),
                ],
                success_criteria: vec![SpawnCriterion {
                    id: Some("c1".to_owned()),
                    kind: "model_review".to_owned(),
                    description: "README 写明这个机器人主要负责什么".to_owned(),
                    command: None,
                    path: None,
                    expect: None,
                }],
                priority: "normal".to_owned(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "none".to_owned(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection,
            },
            true,
        )?;
        profile.readme_offer = Some(json!({
            "offered": true,
            "accepted": true,
            "sessionId": summary.session_id,
        }));
        let saved = self.profiles.save(profile)?;
        Ok(json!({
            "ok": true,
            "sessionId": summary.session_id,
            "profile": saved,
            "session": summary,
        }))
    }

    /// Phase 1 of Bot deletion: validate managed confirmation, archive profile, and record
    /// pending disk cleanup metadata so the shell can trash/unregister the folder safely.
    pub fn delete_bot_prepare(
        &self,
        workspace_id: &str,
        confirm_managed: bool,
    ) -> Result<Value, ProjectError> {
        if !crate::is_valid_workspace_id(workspace_id) {
            return Ok(json!({ "ok": false, "code": "INVALID_WORKSPACE" }));
        }
        let Some(mut profile) = self.profiles.read(workspace_id) else {
            return Ok(json!({ "ok": false, "code": "NOT_FOUND" }));
        };
        if profile.is_global()
            || crate::global_bot::bootstrap_incomplete(&self.data_home, workspace_id)
        {
            return Ok(json!({ "ok": false, "code": crate::BUILTIN_GLOBAL_BOT_PROTECTED }));
        }
        if profile.status == "archived" && profile.deletion_cleanup.is_none() {
            return Ok(json!({ "ok": true, "profile": profile, "reused": true }));
        }
        if profile.managed && !confirm_managed {
            return Ok(json!({ "ok": false, "code": "CONFIRM_REQUIRED" }));
        }
        let existing_folder = profile
            .deletion_cleanup
            .as_ref()
            .and_then(|c| c["folder"].as_str())
            .map(str::to_owned);
        let folder = existing_folder
            .or_else(|| {
                self.registry
                    .get(workspace_id)
                    .ok()
                    .flatten()
                    .map(|e| e.path)
            })
            .unwrap_or_default();
        if profile.managed && folder.is_empty() {
            return Ok(json!({ "ok": false, "code": "NOT_FOUND" }));
        }
        if profile.status != "archived" {
            let mut extra = profile.extra.clone();
            extra.insert("archivedAt".to_owned(), json!(now_iso()));
            profile.status = "archived".to_owned();
            profile.extra = extra;
            profile.deletion_cleanup = Some(json!({
                "folder": folder,
                "trashPending": profile.managed,
                "removePending": !folder.is_empty(),
            }));
            profile = self.profiles.save(profile)?;
        }
        Ok(json!({
            "ok": true,
            "archived": true,
            "managed": profile.managed,
            "path": folder,
            "profile": profile,
        }))
    }

    /// Phase 2 of Bot deletion: clear or record error on `deletionCleanup` after shell trash/remove.
    pub fn delete_bot_finalize_cleanup(
        &self,
        workspace_id: &str,
        folder_removed: bool,
        cleanup_error: Option<&str>,
    ) -> Result<Value, ProjectError> {
        if !crate::is_valid_workspace_id(workspace_id) {
            return Ok(json!({ "ok": false, "code": "INVALID_WORKSPACE" }));
        }
        let Some(mut profile) = self.profiles.read(workspace_id) else {
            return Ok(json!({ "ok": false, "code": "NOT_FOUND" }));
        };
        if profile.is_global()
            || crate::global_bot::bootstrap_incomplete(&self.data_home, workspace_id)
        {
            return Ok(json!({ "ok": false, "code": crate::BUILTIN_GLOBAL_BOT_PROTECTED }));
        }
        let folder = profile
            .deletion_cleanup
            .as_ref()
            .and_then(|c| c["folder"].as_str())
            .map(str::to_owned)
            .unwrap_or_default();
        if folder_removed {
            profile.deletion_cleanup = None;
            let saved = self.profiles.save(profile)?;
            Ok(json!({
                "ok": true,
                "archived": true,
                "profile": saved,
                "removedPath": if folder.is_empty() { Value::Null } else { json!(folder) },
                "trashed": if saved.managed && !folder.is_empty() { json!(folder) } else { Value::Null },
            }))
        } else {
            let mut cleanup = profile
                .deletion_cleanup
                .take()
                .unwrap_or_else(|| json!({ "folder": folder }));
            if let Some(obj) = cleanup.as_object_mut() {
                if let Some(err) = cleanup_error {
                    obj.insert("error".to_owned(), json!(err));
                }
                obj.insert("failedAt".to_owned(), json!(now_iso()));
            }
            profile.deletion_cleanup = Some(cleanup);
            let saved = self.profiles.save(profile)?;
            Ok(json!({
                "ok": false,
                "archived": true,
                "cleanupPending": true,
                "code": cleanup_error.unwrap_or("CLEANUP_FAILED"),
                "profile": saved,
            }))
        }
    }
}
