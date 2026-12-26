//! Window-owned provider inputs. Controls observe only their own form. A
//! result addresses that same form even when another channel is on screen.
use super::*;
use crate::state_wave4::{
    edits::{ProviderBaseline, Source},
    provider_save::{Outcome, ProviderSave},
};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Identity {
    id: String,
    group: String,
    channel: String,
    model: Option<String>,
    auth: String,
}
pub(super) fn identity(p: &LlmProviderRecord) -> Identity {
    Identity {
        id: p.id.clone(),
        group: p.group_id.clone(),
        channel: p.channel_id.clone(),
        model: p.model_entries.first().map(|e| e.model.clone()),
        auth: p.auth_method.clone(),
    }
}
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Form {
    pub original: Signal<Option<ProviderBaseline>>,
    pub editing_name: Signal<String>,
    pub editing_url: Signal<String>,
    pub editing_key: Signal<String>,
    pub new_model_draft: Signal<String>,
    pub budget_draft: Signal<String>,
    budget_origin: Signal<String>,
    pub dirty: Signal<bool>,
    pub key_version: Signal<u64>,
}
impl Form {
    pub fn budget_changed(self) -> bool {
        let amount = self.budget_draft.get_untracked();
        let old = self.budget_origin.get_untracked();
        amount != old
            && (crate::state_wave4::usd_limit(&amount, "USD").is_none()
                || crate::state_wave4::usd_limit(&amount, "USD")
                    != crate::state_wave4::usd_limit(&old, "USD"))
    }
}
#[derive(Clone, PartialEq)]
struct Pending {
    source: Source,
    id: String,
    operation: String,
    form: Form,
    key_version: u64,
    first_model: Option<String>,
    model: String,
    budget: String,
}
#[derive(Clone, Copy)]
pub(super) struct ChannelDraft {
    owner: Owner,
    live: Signal<RuntimeSnapshot>,
    forms: Signal<Vec<(Source, Identity, Form)>>,
    pub selected: Signal<Option<(Source, Identity)>>,
    pub adding: Signal<Option<LlmProviderRecord>>,
    pending: Signal<Option<Pending>>,
}

impl ChannelDraft {
    pub fn new(live: Signal<RuntimeSnapshot>) -> Self {
        let this = Self {
            owner: Owner::current(),
            live,
            forms: signal(vec![]),
            selected: signal(None),
            adding: signal(None),
            pending: signal(None),
        };
        effect(move || {
            let source = live.with(|s| s.edits.source);
            if this
                .selected
                .get_untracked()
                .is_some_and(|(old, _)| old != source)
            {
                this.selected.set(None);
                this.adding.set(None);
                this.pending.set(None);
            }
            let Some(sent) = this.pending.get() else {
                return;
            };
            if source != sent.source {
                return;
            }
            let Some((op, result)) =
                live.with_untracked(|s| s.edits.providers.results.get(&sent.id).cloned())
            else {
                return;
            };
            if op != sent.operation {
                return;
            }
            this.pending.set(None);
            let form = sent.form;
            let mut baseline = match result {
                Outcome::Confirmed(baseline) => *baseline,
                Outcome::ModelAdded => {
                    if form.new_model_draft.get_untracked() == sent.model {
                        form.new_model_draft.set(String::new());
                    }
                    return;
                }
                Outcome::Budget(revision) => {
                    if let Some(mut old) = form.original.get_untracked() {
                        old.budget = revision;
                        form.original.set(Some(old));
                        form.budget_origin.set(sent.budget);
                    }
                    return;
                }
                Outcome::Unknown | Outcome::Rejected => return,
            };
            if let Some(old) = form.original.get_untracked() {
                baseline.budget = old.budget;
            } else {
                let Some(row) = live.with_untracked(|s| {
                    s.providers
                        .iter()
                        .find(|p| p.id == baseline.id && p.group_id == baseline.group)
                        .cloned()
                }) else {
                    return;
                };
                let key = identity(&row);
                this.forms.update(|all| {
                    all.retain(|(_, _, f)| *f != form);
                    all.push((source, key.clone(), form));
                });
                if this
                    .selected
                    .get_untracked()
                    .is_some_and(|(_, k)| k.id == sent.id)
                {
                    this.selected.set(Some((source, key)));
                    this.adding.set(None);
                }
                if sent.first_model.as_ref() == Some(&form.new_model_draft.get_untracked()) {
                    form.new_model_draft.set(String::new());
                }
            }
            if form.key_version.get_untracked() == sent.key_version
                && !form.editing_key.get_untracked().is_empty()
            {
                form.editing_key.set(String::new());
            }
            form.dirty.set(
                form.editing_name.get_untracked() != baseline.name
                    || form.editing_url.get_untracked() != baseline.url
                    || !form.editing_key.get_untracked().is_empty(),
            );
            form.original.set(Some(baseline));
        });
        this
    }

    pub fn dirty(self) -> bool {
        self.selected
            .get()
            .and_then(|(source, key)| self.lookup(source, &key))
            .is_some_and(|f| f.dirty.get())
    }
    pub fn source(self) -> Source {
        self.live.with_untracked(|s| s.edits.source)
    }
    pub fn choose(self, shown: Source, row: &LlmProviderRecord, new: bool) {
        // Never pair an old row callback with a newer object's conditions.
        if self
            .live
            .with_untracked(|s| s.edits.source != shown || (!new && !s.providers.contains(row)))
        {
            return;
        }
        let (source, conditions) = self
            .live
            .with_untracked(|s| (s.edits.source, s.edits.conditions.get(&row.id).cloned()));
        if new
            && let Some((_, key, _)) = self.forms.with_untracked(|all| {
                all.iter()
                    .find(|(s, k, f)| {
                        *s == source
                            && k.id.starts_with("prov-custom-")
                            && f.original.get_untracked().is_none()
                    })
                    .cloned()
            })
        {
            let mut draft = row.clone();
            draft.id.clone_from(&key.id);
            draft.group_id.clone_from(&key.group);
            self.adding.set(Some(draft));
            self.selected.set(Some((source, key)));
            return;
        }
        let key = identity(row);
        if self.selected.get_untracked().as_ref() == Some(&(source, key.clone())) {
            return;
        }
        if self.lookup(source, &key).is_none() {
            let form = self.owner.run(|| Form {
                original: signal((!new).then(|| ProviderBaseline::from(row, conditions))),
                editing_name: signal(row.name.clone()),
                editing_url: signal(row.base_url.clone()),
                editing_key: signal(String::new()),
                key_version: signal(0),
                new_model_draft: signal(String::new()),
                budget_draft: signal(row.monthly_budget_limit.clone().unwrap_or_default()),
                budget_origin: signal(row.monthly_budget_limit.clone().unwrap_or_default()),
                dirty: signal(new),
            });
            self.forms
                .update(|all| all.push((source, key.clone(), form)));
        }
        self.adding.set(new.then(|| row.clone()));
        self.selected.set(Some((source, key)));
    }

    fn lookup(self, src: Source, key: &Identity) -> Option<Form> {
        self.forms.with_untracked(|all| {
            all.iter()
                .find(|(s, k, _)| *s == src && k == key)
                .map(|(_, _, f)| *f)
        })
    }
    pub fn active(self, p: &LlmProviderRecord) -> Option<Form> {
        let (source, key) = self.selected.get()?;
        if key != identity(p) {
            return None;
        }
        self.lookup(source, &key)
    }
    pub fn begin(self, form: Form, row: &LlmProviderRecord) -> Option<ProviderSave> {
        let original = form.original.get_untracked();
        if original.as_ref().is_some_and(|old| {
            old.name == row.name && old.url == row.base_url && row.api_key_masked.is_empty()
        }) {
            if self.pending.get_untracked().is_none() {
                form.dirty.set(false);
            }
            return None;
        }
        self.start(form, row, original)
    }
    pub fn related(self, form: Form, row: &LlmProviderRecord) -> Option<ProviderSave> {
        self.start(form, row, Some(form.original.get_untracked()?))
    }
    fn start(
        self,
        form: Form,
        row: &LlmProviderRecord,
        original: Option<ProviderBaseline>,
    ) -> Option<ProviderSave> {
        if self.pending.get_untracked().is_some()
            || nsh_core::element::untracked(|| self.active(row)) != Some(form)
        {
            return None;
        }
        let (source, _) = self.selected.get_untracked()?;
        if self.live.with_untracked(|s| {
            !s.connected || s.edits.source != source || s.edits.providers.blocked(&row.id)
        }) {
            return None;
        }
        let operation = crate::ui::shell::next_op_id("channel");
        self.pending.set(Some(Pending {
            source,
            operation: operation.clone(),
            id: row.id.clone(),
            form,
            key_version: form.key_version.get_untracked(),
            model: form.new_model_draft.get_untracked(),
            budget: form.budget_draft.get_untracked(),
            first_model: original
                .is_none()
                .then(|| form.new_model_draft.get_untracked()),
        }));
        Some(ProviderSave {
            source,
            operation,
            original,
        })
    }
}
