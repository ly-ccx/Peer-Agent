//! Window-owned provider inputs. Controls observe only their own form. A
//! result addresses that same form even when another channel is on screen.
use super::*;
use crate::rpc::directory::Catalog;
type Origin = Option<std::sync::Arc<Catalog>>;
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
    shown: Signal<LlmProviderRecord>,
    pub original: Signal<Option<ProviderBaseline>>,
    creation: Option<Signal<ProviderBaseline>>,
    pub editing_name: Signal<String>,
    pub editing_url: Signal<String>,
    pub editing_key: Signal<String>,
    pub new_model_draft: Signal<String>,
    pub budget_draft: Signal<String>,
    budget_origin: Signal<String>,
    pub dirty: Signal<bool>,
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
            let (source, revoked) = live.with(|s| {
                (
                    s.edits.source,
                    s.providers.is_empty() && s.settings_domain_errors.contains_key("providers"),
                )
            });
            if revoked
                || this
                    .selected
                    .get_untracked()
                    .is_some_and(|(old, _)| old != source)
            {
                this.forms.with_untracked(|all| {
                    for (_, _, f) in all {
                        f.editing_key.set(String::new())
                    }
                });
                if revoked {
                    this.forms.set(vec![]);
                }
                this.selected.set(None);
                this.adding.set(None);
                this.pending.set(None);
            }
            let Some(sent) = this.pending.get() else {
                this.observe_clean_form(source);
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
                Outcome::ModelAdded(next) => {
                    if form.new_model_draft.get_untracked() == sent.model {
                        form.new_model_draft.set(String::new());
                    }
                    *next
                }
                Outcome::Budget(revision) => {
                    if let Some(mut old) = form.original.get_untracked() {
                        old.budget = revision;
                        form.original.set(Some(old));
                        form.budget_origin.set(sent.budget);
                    }
                    return;
                }
                Outcome::Unknown | Outcome::Rejected | Outcome::Removed => return,
            };
            let previous = form.original.get_untracked();
            if let Some(old) = &previous {
                baseline.budget.clone_from(&old.budget)
            }
            if previous.is_none_or(|old| old.id != baseline.id || old.model != baseline.model) {
                let Some(row) = live.with_untracked(|s| {
                    s.providers
                        .iter()
                        .find(|p| p.id == baseline.id && p.group_id == baseline.group)
                        .cloned()
                }) else {
                    return;
                };
                let key = identity(&row);
                form.shown.set(row);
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
            // No directory action confirms a credential. Keep unrelated
            // input local to this form until revocation or detachment.
            form.dirty.set(
                form.editing_name.get_untracked() != baseline.name
                    || form.editing_url.get_untracked() != baseline.url
                    || !form.editing_key.get_untracked().is_empty(),
            );
            form.original.set(Some(baseline));
        });
        this
    }

    /// Selecting a default or saving a budget invalidates directory references.
    /// Only an idle, unchanged form can accept the visible catalog for its next
    /// gesture. Never renew the origin of a draft, queued action or rejection.
    fn observe_clean_form(self, source: Source) {
        let Some((shown, key)) = self.selected.get() else {
            return;
        };
        if shown != source || self.adding.get_untracked().is_some() {
            return;
        }
        let Some(form) = self.lookup(source, &key) else {
            return;
        };
        if form.dirty.get_untracked()
            || form.budget_changed()
            || !form.new_model_draft.get_untracked().is_empty()
            || !form.editing_key.get_untracked().is_empty()
        {
            return;
        }
        let Some(mut old) = form.original.get_untracked() else {
            return;
        };
        let visible = self.live.with_untracked(|s| {
            if !s.connected
                || s.edits.uncertain
                || s.edits.providers.blocked(&key.id)
                || matches!(
                    s.edits.providers.results.get(&key.id),
                    Some((_, Outcome::Rejected))
                )
            {
                return None;
            }
            let row = s.providers.iter().find(|p| identity(p) == key)?;
            let catalog = s.edits.catalog.as_ref()?;
            if row.name != old.name
                || row.base_url != old.url
                || catalog.unverified.contains(&old.group)
            {
                return None;
            }
            let after = catalog.group(&old.group)?;
            let members = after.rows.iter().map(|r| (&r.id, &r.model));
            let unchanged =
                if let Some(prior) = old.catalog.as_ref() {
                    catalog.scope == prior.scope
                        && catalog != prior
                        && prior
                            .group(&old.group)?
                            .rows
                            .iter()
                            .map(|r| (&r.id, &r.model))
                            .eq(members)
                } else {
                    // Bootstrap may have shown the channel before its first verified
                    // conditions arrived. Match every displayed sibling here too.
                    form.shown.with_untracked(|before| {
                        before.model_entries.len() == after.rows.len()
                            && before.model_entries.iter().zip(&after.rows).all(
                                |(shown, current)| {
                                    shown.id == current.id && shown.model == current.model
                                },
                            )
                    })
                };
            unchanged.then(|| catalog.clone())
        });
        if let Some(catalog) = visible {
            old.catalog = Some(catalog);
            form.original.set(Some(old));
        }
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
    pub fn retained(self) -> Option<LlmProviderRecord> {
        let (source, key) = self.selected.get()?;
        if source != self.source() {
            return None;
        }
        let form = self.lookup(source, &key)?;
        let removed = self.live.with_untracked(|s| {
            matches!(
                s.edits.providers.results.get(&key.id),
                Some((_, Outcome::Removed))
            )
        });
        (!removed || form.dirty.get_untracked()).then(|| form.shown.get_untracked())
    }
    pub fn choose(self, shown: Source, row: &LlmProviderRecord, new: bool, catalog: Origin) {
        // Never pair an old row callback with a newer object's conditions.
        if self
            .live
            .with_untracked(|s| s.edits.source != shown || (!new && !s.providers.contains(row)))
        {
            return;
        }
        let source = shown;
        if self.live.with_untracked(|s| s.edits.catalog != catalog) {
            return;
        }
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
        // Clicking the already selected item never re-signs its draft,
        // including after an identical fresh read or a rejected operation.
        if self.selected.get_untracked().as_ref() == Some(&(source, key.clone())) {
            return;
        }
        if let Some(form) = self.lookup(source, &key) {
            // After a conflict, selecting another row and then returning is
            // explicit. Compare the fields and keep all edited values.
            if self.pending.get_untracked().is_none()
                && !new
                && let Some(old) = form.original.get_untracked()
                && old.catalog != catalog
                && self.live.with_untracked(|s| {
                    !s.edits.uncertain
                        && matches!(
                            s.edits.providers.results.get(&key.id),
                            Some((_, Outcome::Rejected))
                        )
                })
            {
                if form.editing_name.get_untracked() == old.name {
                    form.editing_name.set(row.name.clone())
                }
                if form.editing_url.get_untracked() == old.url {
                    form.editing_url.set(row.base_url.clone())
                }
                form.shown.set(row.clone());
                form.original
                    .set(Some(ProviderBaseline::capture(row, catalog, false)));
            }
        } else {
            let form = self.owner.run(|| Form {
                shown: signal(row.clone()),
                original: signal(
                    (!new).then(|| ProviderBaseline::capture(row, catalog.clone(), false)),
                ),
                creation: new.then(|| signal(ProviderBaseline::capture(row, catalog, true))),
                editing_name: signal(row.name.clone()),
                editing_url: signal(row.base_url.clone()),
                editing_key: signal(String::new()),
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
    pub fn removal(source: Source, row: &LlmProviderRecord, catalog: Origin) -> ProviderSave {
        ProviderSave {
            source,
            operation: crate::ui::shell::next_op_id("remove"),
            original: Some(ProviderBaseline::capture(row, catalog, false)),
        }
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
            model: form.new_model_draft.get_untracked(),
            budget: form.budget_draft.get_untracked(),
            first_model: original
                .is_none()
                .then(|| form.new_model_draft.get_untracked()),
        }));
        Some(ProviderSave {
            source,
            operation,
            original: original.or_else(|| form.creation.map(|v| v.get_untracked())),
        })
    }
}
