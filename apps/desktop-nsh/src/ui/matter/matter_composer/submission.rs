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
}

impl WorkerEditor {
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
        }
    }

    fn update(&self, change: impl FnOnce(&mut Draft)) {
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
                || row.text.trim().is_empty()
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
            owner.update(|row| {
                let current = original.current(&b)
                    && session
                        .is_none_or(|s| s.try_get().is_some_and(|v| target.session_matches(&v)));
                row.worker_reply(
                    &original,
                    if current {
                        &reply
                    } else {
                        &WorkerReply::Unknown
                    },
                    zh,
                );
            });
        };
        // Reserving the draft rebuilds the task button. Both submit gestures
        // belong to this editor and must still be cancelled when it unmounts.
        let _job = self.mount_owner.run(|| spawn(submit));
    }
}
