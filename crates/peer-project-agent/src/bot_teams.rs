use crate::{NativeProjectHost, ProjectError, global_preferences};
use peer_protocol::workspace::{BotTeam, BotTeams, UpdateBotTeams};
use peer_store::DirectoryLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{collections::HashSet, fs, time::Duration};

#[derive(Deserialize, Serialize)]
struct TeamOperation {
    fingerprint: String,
    receipt: BotTeams,
}

fn snapshot(settings: &Map<String, Value>) -> Result<BotTeams, ProjectError> {
    let Some(value) = settings.get("botTeams") else {
        return Ok(BotTeams::default());
    };
    let teams: BotTeams = serde_json::from_value(value.clone())
        .map_err(|_| ProjectError::code("INVALID_SETTINGS"))?;
    validate_groups(&teams.groups)?;
    Ok(teams)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

fn validate_groups(groups: &[BotTeam]) -> Result<(), ProjectError> {
    let mut group_ids = HashSet::new();
    let mut members = HashSet::new();
    for group in groups {
        if !valid_id(&group.id) || !group_ids.insert(&group.id) {
            return Err(ProjectError::code("INVALID_BOT_TEAM_ID"));
        }
        let title = &group.title;
        if title.is_empty()
            || title.trim() != title
            || title.chars().count() > 80
            || title.chars().any(char::is_control)
        {
            return Err(ProjectError::code("INVALID_BOT_TEAM_TITLE"));
        }
        for bot_id in &group.member_bot_ids {
            if !crate::is_uuid_v4(bot_id) {
                return Err(ProjectError::code("INVALID_BOT_TEAM_MEMBER"));
            }
            if !members.insert(bot_id) {
                return Err(ProjectError::code("DUPLICATE_BOT_TEAM_MEMBER"));
            }
        }
    }
    Ok(())
}

pub(crate) fn read_teams(home: &std::path::Path) -> Result<BotTeams, ProjectError> {
    let (settings, _) = global_preferences::settings(&home.join(global_preferences::SETTINGS))?;
    snapshot(&settings)
}

impl NativeProjectHost {
    pub fn bot_teams(&self) -> Result<BotTeams, ProjectError> {
        read_teams(self.data_home())
    }

    pub fn update_bot_teams(
        &self,
        update: UpdateBotTeams,
    ) -> Result<(BotTeams, bool), ProjectError> {
        if !valid_id(&update.operation_id) {
            return Err(ProjectError::code("INVALID_OPERATION_ID"));
        }
        let home = self.data_home();
        fs::create_dir_all(home).map_err(|_| ProjectError::code("IO_ERROR"))?;
        let path = home.join(global_preferences::SETTINGS);
        let lock = DirectoryLock::acquire_settings(home, Duration::from_millis(750))?;
        let (mut settings, file_revision) = global_preferences::settings(&path)?;
        let current = snapshot(&settings)?;
        let fingerprint = crate::sha256_json(&serde_json::json!(update));
        let operations = settings
            .entry("botTeamOperations")
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or_else(|| ProjectError::code("INVALID_SETTINGS"))?;
        if let Some(value) = operations.get(&update.operation_id) {
            let prior: TeamOperation = serde_json::from_value(value.clone())
                .map_err(|_| ProjectError::code("INVALID_SETTINGS"))?;
            if prior.fingerprint != fingerprint {
                return Err(ProjectError::code("OPERATION_ID_CONFLICT"));
            }
            return Ok((prior.receipt, false));
        }
        if current.revision != update.expected_revision {
            return Err(ProjectError::new(
                "REVISION_CONFLICT",
                current.revision.to_string(),
            ));
        }
        validate_groups(&update.groups)?;
        for id in update.groups.iter().flat_map(|group| &group.member_bot_ids) {
            let was_member = current
                .groups
                .iter()
                .any(|group| group.member_bot_ids.contains(id));
            if !was_member
                && self
                    .profiles()
                    .read(id)
                    .is_none_or(|profile| profile.status == "archived")
            {
                return Err(ProjectError::code("INVALID_BOT_TEAM_MEMBER"));
            }
        }
        let changed = current.groups != update.groups;
        let teams = if changed {
            BotTeams {
                revision: current
                    .revision
                    .checked_add(1)
                    .ok_or_else(|| ProjectError::code("INVALID_SETTINGS"))?,
                groups: update.groups,
            }
        } else {
            current
        };
        operations.insert(
            update.operation_id,
            serde_json::json!(TeamOperation {
                fingerprint,
                receipt: teams.clone(),
            }),
        );
        settings.insert("botTeams".into(), serde_json::json!(teams));
        global_preferences::publish_settings(
            &path,
            &lock,
            &settings,
            &file_revision,
            "REVISION_CONFLICT",
        )?;
        Ok((teams, changed))
    }
}
