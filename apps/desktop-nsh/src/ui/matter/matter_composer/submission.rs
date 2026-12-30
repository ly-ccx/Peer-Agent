use super::*;

/// Both Worker controls use the same window Drafts entry for edits, the
/// synchronous press and the reply. No signal mirror to write back on remount.
#[derive(Clone)]
pub(super) struct WorkerEditor {
    mount_owner: Owner,
    drafts: Signal<BTreeMap<String, Draft>>,
    key: String,
    pub(super) instance: u64,
    fields: Option<crate::ui::runtime_fields::RuntimeFields>,
    #[cfg(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    ))]
    slot: Option<crate::ui::shell::TaskWorkspaceSlot>,
}

impl WorkerEditor {
    #[cfg(feature = "local-acceptance")]
    pub(super) fn observe(&self, target: &Target, bridge: &Arc<RuntimeBridge>) {
        let fields = self.fields;
        let target = target.clone();
        let bridge = bridge.clone();
        let initial = bridge.clone();
        // Only a change of receiver, connection, permissions or task version
        // warrants a new observation. Streaming text and typing do not.
        let selection = computed(move || match fields {
            Some(fields) => fields.live.with(|s| target.selection(s)),
            None => target.selection(&initial.snapshot()),
        });
        let owner = self.clone();
        let ticket = signal(0_u64);
        effect(move || {
            let selected = selection.get();
            let id = ticket.get_untracked().wrapping_add(1);
            ticket.set(id);
            owner.update(|row| row.observed = None);
            let Some(selected) = selected else { return };
            let editor = owner.clone();
            let bridge = bridge.clone();
            let _job = spawn(async move {
                let observed = selected.observe(&bridge).await;
                if ticket.try_get() == Some(id) && observed.is_some()
                    && selection.try_get().flatten().as_ref() == Some(&selected) {
                    editor.update(|row| row.observed = observed);
                }
            });
        });
    }

    pub(super) fn mount(
        drafts: Signal<BTreeMap<String, Draft>>,
        key: String,
        initial: Draft,
        zh: bool,
    ) -> Self {
        let mut instance = 0;
        drafts.update(|map| {
            let row = map.entry(key.clone()).or_insert(initial);
            instance = row.mount();
            // No callback from the retired widget may clear this new editor.
            // Keep its operation id and any originals, but allow a fresh edit.
            if row.pending {
                row.pending = false;
                row.status = crate::state::send_check::unknown(zh).into();
            }
        });
        Self {
            mount_owner: Owner::current(),
            drafts,
            key,
            instance,
            fields: use_context(),
            #[cfg(all(
                feature = "local-daily",
                target_os = "macos",
                not(feature = "local-acceptance")
            ))]
            slot: use_context(),
        }
    }

    pub(super) fn update(&self, change: impl FnOnce(&mut Draft)) {
        self.drafts.update(|map| {
            if let Some(row) = map.get_mut(&self.key)
                && row.instance == self.instance
            {
                change(row);
            }
        });
    }

    pub(super) fn edit(&self, value: &str) {
        self.update(|row| row.edit(value.to_owned()));
    }

    pub(super) fn composition(&self, c: &Composition) {
        if c.composing || !c.text.is_empty() {
            self.update(|row| {
                if row.mode != Mode::Worker {
                    return;
                }
                row.revision += 1;
                if row.pending {
                    row.pending = false;
                    row.status.clear();
                }
            });
        }
    }

    pub(super) fn submit(
        &self,
        target: &Target,
        bridge: &Arc<RuntimeBridge>,
        session: Option<Signal<Value>>,
        ime: Signal<ImeCompositionGuard>,
        zh: bool,
    ) {
        if !ime.with_untracked(|g| g.should_submit_on_enter(false, false, now_ms())) {
            return;
        }
        let projected = self
            .fields
            .map(|f| f.live.get_untracked())
            .unwrap_or_else(|| bridge.snapshot());
        let mut submission = None;
        self.update(|row| {
            if row.pending
                || !row.op.is_empty()
                || row.empty()
                || row.mode != Mode::Worker
            {
                return;
            }
            if target.ready(&projected, bridge)
                && session.is_none_or(|s| s.with_untracked(|v| target.session_matches(v)))
            {
                let prefix = if target.task.is_some() {
                    "wk-send"
                } else {
                    "sw-send"
                };
                submission = row.reserve_worker(
                    self.instance,
                    target,
                    &projected,
                    crate::ui::shell::next_op_id(prefix),
                    zh,
                );
            }
            if submission.is_none() {
                row.status = WorkerReply::Unsupported.label(zh);
            }
        });
        let Some(original) = submission else { return };
        let owner = self.clone();
        let b = bridge.clone();
        let target = target.clone();
        let submit = async move {
            let reply = b.worker_direct_submit(original.clone()).await;
            if ime.try_get().is_none_or(|g| g.is_composing()) || owner.drafts.try_get().is_none() {
                return;
            }
            #[cfg(all(
                feature = "local-daily",
                target_os = "macos",
                not(feature = "local-acceptance")
            ))]
            let mut cleared = None;
            owner.update(|row| {
                let current = original.current(&b)
                    && session
                        .is_none_or(|s| s.try_get().is_some_and(|v| target.session_matches(&v)));
                #[cfg(all(
                    feature = "local-daily",
                    target_os = "macos",
                    not(feature = "local-acceptance")
                ))]
                let current = current
                    || (matches!(reply, WorkerReply::Reserved(_))
                        && original.same_thread_source(&b)
                        && session.is_some_and(|s| {
                            s.try_get().is_some_and(|v| {
                                v["workspaceId"] == target.workspace
                                    && v["sessionId"] == target.session
                            })
                        }));
                let _consumed = row.worker_reply(
                    &original,
                    if current {
                        &reply
                    } else {
                        &WorkerReply::Unknown
                    },
                    zh,
                );
                #[cfg(all(
                    feature = "local-daily",
                    target_os = "macos",
                    not(feature = "local-acceptance")
                ))]
                if _consumed {
                    cleared = Some(row.revision);
                }
            });
            #[cfg(all(
                feature = "local-daily",
                target_os = "macos",
                not(feature = "local-acceptance")
            ))]
            if let (Some(revision), WorkerReply::Reserved(receipt)) = (cleared, reply) {
                owner.follow_confirmed(*receipt, revision, original, b, ime);
            }
        };
        // Reserving the draft rebuilds the task button. Both submit gestures
        // belong to this editor and must still be cancelled when it unmounts.
        let _job = self.mount_owner.run(|| spawn(submit));
    }
}

#[cfg(all(
    feature = "local-daily",
    target_os = "macos",
    not(feature = "local-acceptance")
))]
mod continuation;
