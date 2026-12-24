use super::*;

impl NativeProjectHost {
    /// Find canonical `agent_reply` answering `input_id` in `workspace_id`'s bot conversation.
    pub fn find_reply_for_input(
        &self,
        workspace_id: &str,
        input_id: &str,
    ) -> Result<Option<Value>, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let fg = foreground::Foreground::open(self, &profile)?;
        Ok(fg
            .kernel
            .foreground_answer_message(workspace_id, &fg.bot, &fg.logical, input_id)
            .map_err(foreground::error)?
            .and_then(|row| crate::vnext::conversation::message(workspace_id, row)))
    }

    /// Trigger the first-open project familiarization workflow (`familiarize-template.mjs`):
    /// empty/dotfile-only directories ask the responsibility question directly in conversation;
    /// non-empty directories spawn one idempotent read-only `research` session.
    pub fn start_familiarize(
        &self,
        workspace_id: &str,
        worker_model_selection: Value,
    ) -> Result<StartFamiliarizeResult, ProjectError> {
        let mut profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;

        if profile.is_global() {
            return Ok(StartFamiliarizeResult {
                kind: FamiliarizeKind::Skipped,
                reused: true,
            });
        }

        if let Some(existing) = profile.familiarize.as_ref()
            && existing["plan"].is_object()
            && (existing["kind"] == "blank" || existing["dispatched"] == true)
        {
            let kind = if existing["kind"] == "blank" {
                FamiliarizeKind::Blank
            } else {
                FamiliarizeKind::Research {
                    session_id: existing["sessionId"].as_str().map(str::to_owned),
                }
            };
            return Ok(StartFamiliarizeResult { kind, reused: true });
        }

        let ws_entry = self
            .registry
            .get(workspace_id)?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let ws_path = PathBuf::from(&ws_entry.path);
        let dir_entries =
            fs::read_dir(&ws_path).map_err(|_| ProjectError::code("WORKSPACE_UNREADABLE"))?;
        let mut names = Vec::new();
        for entry in dir_entries {
            let entry = entry.map_err(|_| ProjectError::code("WORKSPACE_UNREADABLE"))?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        let is_blank = names
            .iter()
            .all(|n| n.trim().is_empty() || n.trim().starts_with('.'));

        let conv_id = self.logical_main(&profile)?;
        let at = now_iso();

        if is_blank {
            self.lifecycle_anchor(
                &profile,
                peer_store::matter::v10::LifecycleAnchor::Welcome,
                RESPONSIBILITY_QUESTION,
            )?;
            profile.familiarize = Some(json!({
                "kind": "blank",
                "plan": {
                    "kind": "blank",
                    "question": RESPONSIBILITY_QUESTION,
                    "task": Value::Null,
                },
                "dispatched": false,
                "startedAt": at,
            }));
            self.profiles.save(profile)?;
            return Ok(StartFamiliarizeResult {
                kind: FamiliarizeKind::Blank,
                reused: false,
            });
        }

        match self.ensure_lease(workspace_id)? {
            LeaseStatus::Acquired { .. } => {}
            LeaseStatus::HeldByOther(_) => {
                return Err(ProjectError::code("desktop_approval_required"));
            }
        }

        let display_name = if profile.display_name.trim().is_empty() {
            "这个项目"
        } else {
            profile.display_name.trim()
        };
        let git_head = read_git_head_snapshot(&ws_path);
        let mut lines = vec![
            format!("只读熟悉「{display_name}」。"),
            "查看目录、AGENTS.md、脚本和最近提交。".to_owned(),
            "优先使用 git_query（snapshot/status/log/rev_parse/cat_file/ls_tree/show/diff/grep/worktree_list）、只读文件工具与受控只读沙箱 readonly_exec 完成排查；禁止写入、修改或执行会改变工作区的操作。".to_owned(),
            "用 git_query 核对当前仓库身份、工作树、历史提交与同仓兄弟 worktree；非 Git 目录如实记录，不用旧分支/提交快照代替当前检查。".to_owned(),
            peer_policy::READONLY_GIT_HISTORY_AND_WORKTREE_RULE.to_owned(),
            peer_policy::ANTI_LAZY_ESCALATION_RULE.to_owned(),
            "交付带证据引用的阅读结果；记忆是否写入由宿主按用户设置决定。无法核实的内容标为未知，并说明原因。".to_owned(),
            "本次目标是了解项目。发现缺陷或缺失文件也应先完成阅读报告，不要为新增修复、扩大检查或写入记忆要求用户选择。只有完成本次读取所必需且无法自行查明的决定才向用户提问。".to_owned(),
        ];
        if let Some((ref branch, ref commit)) = git_head {
            lines.push(format!("建立任务时的分支快照（需重新核对）：{branch}"));
            if let Some(sha) = commit {
                lines.push(format!("建立任务时的提交快照（需重新核对）：{sha}"));
            }
        } else {
            lines.push("没有可读的 git 分支。".to_owned());
        }
        let brief = lines.join("\n");
        let caps: Vec<String> = FAMILIARIZE_READ_CAPABILITIES
            .iter()
            .map(|c| (*c).to_owned())
            .collect();
        let criteria = vec![
            SpawnCriterion {
                id: Some("c1".to_owned()),
                kind: "model_review".to_owned(),
                description: "用文件读取工具看过项目结构".to_owned(),
                command: None,
                path: None,
                expect: None,
            },
            SpawnCriterion {
                id: Some("c2".to_owned()),
                kind: "model_review".to_owned(),
                description: "确认过的事实带有证据引用".to_owned(),
                command: None,
                path: None,
                expect: None,
            },
            SpawnCriterion {
                id: Some("c3".to_owned()),
                kind: "model_review".to_owned(),
                description: "以当前 Git 读取事实核对仓库身份、工作树与最近提交；非仓库如实记录"
                    .to_owned(),
                command: None,
                path: None,
                expect: None,
            },
        ];

        let summary = self.supervisor.spawn_session(
            SpawnSessionRequest {
                workspace_id: workspace_id.to_owned(),
                workspace_path: ws_path,
                parent_conversation_id: conv_id,
                anchor_message_ids: vec![format!("lifecycle-familiarize-{workspace_id}")],
                input_id: format!("familiarize-{workspace_id}"),
                surface: "tui".to_owned(),
                title: "熟悉项目".to_owned(),
                brief: brief.clone(),
                kind: "research".to_owned(),
                read_only: true,
                resource_tags: Vec::new(),
                required_capabilities: caps.clone(),
                success_criteria: criteria,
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

        let git_json = match git_head {
            Some((branch, commit)) => json!({ "branch": branch, "commit": commit }),
            None => Value::Null,
        };
        profile.familiarize = Some(json!({
            "kind": "research",
            "plan": {
                "kind": "research",
                "question": Value::Null,
                "task": {
                    "kind": "research",
                    "readOnly": true,
                    "title": "熟悉项目",
                    "brief": brief,
                    "requiredCapabilities": caps,
                    "allowedCapabilities": caps,
                    "git": git_json,
                }
            },
            "dispatched": true,
            "sessionId": summary.session_id,
            "startedAt": at,
        }));
        self.profiles.save(profile)?;

        Ok(StartFamiliarizeResult {
            kind: FamiliarizeKind::Research {
                session_id: Some(summary.session_id),
            },
            reused: false,
        })
    }

    /// Flush due digest items for `workspace_id` at `at_iso` against `digest_time` (`HH:MM` UTC).
    pub fn flush_due_digest(
        &self,
        workspace_id: &str,
        at_iso: &str,
        digest_time: &str,
    ) -> Result<Option<Value>, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let mut fg = foreground::Foreground::open(self, &profile)?;
        let conv_id = fg.logical.clone();
        if !self.holds_lease(workspace_id) {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => return Ok(None),
            }
        }
        let Some(due) = self.digests.consider(workspace_id, at_iso, digest_time)? else {
            return Ok(None);
        };
        let mut msg = due.message.clone();
        let created_at = if parse_iso_ms(at_iso).is_some() {
            at_iso.to_owned()
        } else {
            now_iso()
        };
        if let Some(obj) = msg.as_object_mut() {
            obj.entry("createdAt").or_insert_with(|| json!(created_at));
        }
        let fence = fg.fence(self, workspace_id)?;
        let msg = fg
            .kernel
            .enqueue_digest(fence, &fg.bot, &conv_id, &msg)
            .map_err(foreground::error)?;
        for _ in 0..64 {
            if fg
                .kernel
                .commit_next_timeline_item(fence, &conv_id)
                .map_err(foreground::error)?
                .is_none()
            {
                break;
            }
        }
        self.reconcile_deliveries(
            workspace_id,
            &conv_id,
            parse_iso_ms(&created_at).unwrap_or(0),
            true,
            &[],
        )?;
        self.digests.acknowledge(workspace_id, &due.date)?;
        Ok(Some(msg))
    }
}
