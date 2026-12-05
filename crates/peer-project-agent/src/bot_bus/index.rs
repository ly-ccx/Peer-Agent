use super::*;
use crate::{BotProfileStore, ProjectRegistry};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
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
            .map(|worker| worker.snapshot(now))
            .map(|w| wire::ActiveWorkerSnapshot {
                run_id: w.run_id.to_owned(),
                task_title: w.task_title.to_owned(),
                elapsed_sec: w.elapsed_sec,
                resource_tags: w.resource_tags.to_vec(),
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
    catalog_files: [(PathBuf, FileRevision); 2],
    profiles: Vec<(PathBuf, FileRevision)>,
}
impl ActiveRuntimeIndex {
    pub(super) fn changed(&self) -> bool {
        self.catalog_files
            .iter()
            .any(|(path, revision)| *revision != file_revision(path))
    }
    pub(super) fn profiles_changed(&self, scan: &mut ProfileScan) -> bool {
        const PERIOD: Duration = Duration::from_secs(1);
        let now = Instant::now();
        let count = self.profiles.len();
        // Spread profile stats across frequent accesses. The first access after
        // an idle interval still observes all profile changes made while idle.
        let idle = now.duration_since(scan.last_access) >= PERIOD;
        let elapsed = now.duration_since(scan.started).min(PERIOD);
        let until = if idle {
            count
        } else {
            (count as u128 * elapsed.as_nanos() / PERIOD.as_nanos()) as usize
        };
        let from = if idle { 0 } else { scan.checked };
        let changed = self.profiles[from..until]
            .iter()
            .any(|(path, revision)| *revision != file_revision(path));
        if until == count {
            *scan = ProfileScan::new(now);
        } else if !changed {
            scan.checked = until;
            scan.last_access = now;
        }
        changed
    }
    pub fn refresh(&mut self, home: &Path) -> Result<()> {
        let registry = ProjectRegistry::new(home);
        let catalog_files = [
            registry.file_path().to_path_buf(),
            home.join(crate::global_preferences::SETTINGS),
        ]
        .map(|path| {
            let revision = file_revision(&path);
            (path, revision)
        });
        let global_visible = crate::global_bot_preferences(home)?.visible;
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
        self.catalog_files = catalog_files;
        self.profiles = profile_revisions;
        Ok(())
    }
}

pub(super) struct ProfileScan {
    started: Instant,
    last_access: Instant,
    checked: usize,
}

impl ProfileScan {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            started: now,
            last_access: now,
            checked: 0,
        }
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

    pub(super) fn active(&self) -> impl Iterator<Item = (&str, &[WorkerRegistration])> {
        self.0
            .iter()
            .map(|(bot, workers)| (bot.as_str(), workers.as_slice()))
    }
}

pub(super) struct RoutingSnapshot {
    pub(super) workers: WorkersByBot,
    pub(super) mutes: HashSet<String>,
}

#[derive(Default)]
pub(super) struct RoutingCache {
    snapshot: Option<((u64, u64), Arc<RoutingSnapshot>)>,
}

impl RoutingCache {
    pub(super) fn read(&mut self, tx: &BusTransaction<'_>) -> store::Result<Arc<RoutingSnapshot>> {
        let revision = tx.routing_revision()?;
        if let Some((current, snapshot)) = &self.snapshot
            && *current == revision
        {
            return Ok(Arc::clone(snapshot));
        }
        let snapshot = Arc::new(RoutingSnapshot {
            workers: WorkersByBot::read(tx)?,
            mutes: tx.mutes()?,
        });
        self.snapshot = Some((revision, Arc::clone(&snapshot)));
        Ok(snapshot)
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
