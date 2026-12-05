use super::*;
use crate::{BotProfileStore, ProjectRegistry};
use std::collections::{HashMap, HashSet};
use wire::{BotActivityPredicate as Activity, BroadcastTopic as Topic};

#[derive(Clone)]
pub struct BotRuntime {
    pub sender: wire::VerifiedSender,
    pub team: Option<String>,
    pub repos: Vec<String>,
}
pub(super) fn worker_snapshot(
    workers: &[WorkerRegistration],
    now: i64,
) -> wire::RecipientLocalSnapshot {
    wire::RecipientLocalSnapshot {
        active_workers: workers
            .iter()
            .map(|w| wire::ActiveWorkerSnapshot {
                run_id: w.session.clone(),
                task_title: w.title.clone(),
                elapsed_sec: now.saturating_sub(w.started).max(0) as u64 / 1000,
                resource_tags: w.resource_tags.clone(),
            })
            .collect(),
    }
}

fn heavy(workers: &[WorkerRegistration]) -> bool {
    workers
        .iter()
        .any(|w| w.conflicts(wire::HostResourceKind::HeavyBuildSlots))
}

impl BotRuntime {
    pub fn matches(
        &self,
        workers: &[WorkerRegistration],
        issuer: &Self,
        r: &wire::BroadcastPublishRequest,
        mutes: &HashSet<String>,
        lease: Option<&StoredLease>,
    ) -> bool {
        let f = &r.target_filter;
        let id = &self.sender.bot_id;
        if id == &issuer.sender.bot_id
            || mutes.contains("*")
            || mutes.contains(id)
            || mutes.contains(&issuer.sender.bot_id)
            || f.exclude_bot_ids.contains(id)
            || (!f.include_bot_ids.is_empty() && !f.include_bot_ids.contains(id))
            || (self.sender.bot_kind == wire::SenderBotKind::Global
                && !f.include_global_bot
                && !f.include_bot_ids.contains(id)
                && r.severity != wire::BroadcastSeverity::Urgent)
        {
            return false;
        }
        let topic = match r.topic {
            Topic::GpuExclusive => workers
                .iter()
                .any(|w| w.conflicts(wire::HostResourceKind::GpuExclusive)),
            Topic::HeavyBuild => heavy(workers),
            Topic::AudioExclusive => workers
                .iter()
                .any(|w| w.conflicts(wire::HostResourceKind::AudioRealtime)),
            Topic::PortConflict => {
                let port = lease.map(|l| l.resource).or_else(|| {
                    r.structured_payload
                        .as_ref()?
                        .get("port")?
                        .as_u64()
                        .and_then(|n| u16::try_from(n).ok())
                        .map(wire::HostResourceKind::LocalPort)
                });
                matches!(port, Some(wire::HostResourceKind::LocalPort(_)))
                    && port.is_some_and(|kind| workers.iter().any(|w| w.conflicts(kind)))
            }
            Topic::EnvChanged => true,
            Topic::SharedRepo => self.repos.iter().any(|p| issuer.repos.contains(p)),
            Topic::ReleaseTrain => self.team.is_some() && self.team == issuer.team,
            Topic::LeaseReleased => false,
        };
        topic
            && (f.team_ids.is_empty()
                || self.team.as_ref().is_some_and(|id| f.team_ids.contains(id)))
            && (f.resource_tags_any.is_empty()
                || workers.iter().any(|w| {
                    w.resource_tags
                        .iter()
                        .any(|t| f.resource_tags_any.contains(t))
                }))
            && (f.activity_states.is_empty()
                || f.activity_states.iter().any(|a| match a {
                    Activity::Idle => workers.is_empty(),
                    Activity::RunningAnyWorker => !workers.is_empty(),
                    Activity::RunningHeavyWorker => heavy(workers),
                }))
    }
}
type FileRevision = Option<(u64, std::time::SystemTime)>;

fn file_revision(path: &Path) -> FileRevision {
    let meta = std::fs::symlink_metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

#[derive(Default)]
pub struct ActiveRuntimeIndex {
    pub(super) bots: HashMap<String, BotRuntime>,
    revision: [FileRevision; 2],
    profiles: Vec<(PathBuf, FileRevision)>,
}
impl ActiveRuntimeIndex {
    fn revision(home: &Path) -> [FileRevision; 2] {
        let registry = ProjectRegistry::new(home);
        [
            registry.file_path(),
            &home.join(crate::global_preferences::SETTINGS),
        ]
        .map(file_revision)
    }
    pub(super) fn changed(&self, home: &Path) -> bool {
        self.revision != Self::revision(home)
    }
    pub(super) fn profiles_changed(&self) -> bool {
        self.profiles
            .iter()
            .any(|(path, revision)| *revision != file_revision(path))
    }
    pub fn refresh(&mut self, home: &Path) -> Result<()> {
        let revision = Self::revision(home);
        let global_visible = crate::global_bot_preferences(home)?.visible;
        let registry = ProjectRegistry::new(home);
        let profiles = BotProfileStore::new(home);
        let teams = crate::bot_teams::read_teams(home)?;
        let members: HashMap<_, _> = teams
            .groups
            .iter()
            .flat_map(|g| g.member_bot_ids.iter().map(move |id| (id.as_str(), g)))
            .collect();
        let mut bots = HashMap::new();
        let mut profile_revisions = Vec::new();
        for project in registry.list()? {
            let id = project.workspace_id;
            let path = profiles.profile_file(&id);
            let stamp = file_revision(&path);
            profile_revisions.push((path, stamp));
            let Some(p) = profiles.read_strict(&id)?.filter(|p| p.is_active()) else {
                continue;
            };
            if p.is_global() && !global_visible {
                continue;
            }
            let team = members.get(id.as_str());
            let mut repos: Vec<_> = project.remote_alias.into_iter().collect();
            repos.push(project.real_path);
            let sender = wire::VerifiedSender {
                bot_id: id.clone(),
                display_name: p.display_name.clone(),
                bot_kind: if p.is_global() {
                    wire::SenderBotKind::Global
                } else {
                    wire::SenderBotKind::Project
                },
                team_name: team.map(|t| t.title.clone()),
                run_id: None,
                trust_tier: wire::SenderTrustTier::SameOwnerLocalBot,
            };
            bots.insert(
                id,
                BotRuntime {
                    sender,
                    team: team.map(|t| t.id.clone()),
                    repos,
                },
            );
        }
        self.bots = bots;
        self.revision = revision;
        self.profiles = profile_revisions;
        Ok(())
    }
}

pub(super) struct WorkersByBot(HashMap<String, Vec<WorkerRegistration>>);

impl WorkersByBot {
    pub(super) fn read(tx: &BusTransaction<'_>) -> store::Result<Self> {
        let mut workers = HashMap::<_, Vec<_>>::new();
        for worker in tx.workers()? {
            workers.entry(worker.bot.clone()).or_default().push(worker);
        }
        Ok(Self(workers))
    }

    pub(super) fn get(&self, bot: &str) -> &[WorkerRegistration] {
        self.0.get(bot).map(Vec::as_slice).unwrap_or_default()
    }
}

#[derive(Clone, Default)]
pub struct ActiveLeaseTable(Arc<RwLock<HashMap<wire::HostResourceKind, String>>>);
impl ActiveLeaseTable {
    pub fn conflicts(&self, bot: &str, kind: wire::HostResourceKind) -> bool {
        self.0
            .read()
            .map_or(true, |m| m.get(&kind).is_some_and(|holder| holder != bot))
    }
    pub(super) fn replace(&self, leases: &[StoredLease]) {
        let mut map = self.0.write().unwrap_or_else(|e| e.into_inner());
        map.clear();
        map.extend(leases.iter().map(|l| (l.resource, l.holder.clone())));
    }
}
