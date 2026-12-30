//! Selecting a visible message edits the local draft. It never dispatches.
//! Only a fully verified ClickSource may pass Book::reserve.
use super::*;

pub(in crate::state::drafts) enum QuoteSelection {
    Bound(ClickSource),
    Waiting(QuoteTarget, u64),
}

#[derive(PartialEq, Eq)]
pub(in crate::state::drafts) struct QuoteTarget {
    registration: String,
    bot: String,
    logical: String,
    generation: u64,
    mount: crate::state_wave4::edits::Source,
}

impl QuoteTarget {
    fn capture(s: &RuntimeSnapshot, ws: &str) -> Option<Self> {
        let (bot, registration) = send_check::Origin::registered(s, ws)?;
        Some(Self {
            registration: registration.clone(),
            bot: bot.effective_bot_id().to_owned(),
            logical: ClickSource::logical_target(s, ws)?,
            generation: s.generation,
            mount: s.edits.source,
        })
    }
}

impl Book {
    fn record_quote(&mut self, key: &Key, quote: &QuoteReference, proof: QuoteSelection) {
        let mut row = self.read(key).unwrap_or_default();
        if row.quote.as_ref() == Some(quote) {
            self.edited(key);
        } else {
            row.quote = Some(quote.clone());
            self.save(key.clone(), row);
        }
        self.quotes.insert(key.clone(), proof);
    }

    // A missing field may be supplied once. Any intervening change to the
    // identity, a known policy or its revision makes this selection stale.
    // A bound quote is never rebound, even if a prior policy returns (ABA).
    pub(in crate::state) fn resolve_quotes(
        &mut self,
        before: &RuntimeSnapshot,
        now: &RuntimeSnapshot,
    ) {
        for (key, proof) in &mut self.quotes {
            let (Key::Bot(ws, _), QuoteSelection::Waiting(waiting, epoch)) = (key, &mut *proof)
            else {
                continue;
            };
            if before.input_origins.get(ws) == now.input_origins.get(ws)
                || before.input_origins.get(ws).copied().unwrap_or_default() != *epoch
                || QuoteTarget::capture(before, ws).as_ref() != Some(waiting)
                || QuoteTarget::capture(now, ws).as_ref() != Some(waiting)
                || before
                    .access_policies
                    .get(ws)
                    .is_some_and(|old| now.access_policies.get(ws) != Some(old))
                || before
                    .access_revisions
                    .get(ws)
                    .is_some_and(|old| now.access_revisions.get(ws) != Some(old))
            {
                continue;
            }
            if let Some(source) = now.capture_input_source(ws) {
                *proof = QuoteSelection::Bound(source);
            } else {
                *epoch = now.input_origins.get(ws).copied().unwrap_or_default();
            }
        }
    }
}

impl RuntimeBridge {
    pub(crate) fn select_quote(&self, point: EditPoint, quote: &QuoteReference) -> bool {
        let Ok(s) = self.snapshot.lock() else {
            return false;
        };
        let Ok(mut book) = self.drafts.lock() else {
            return false;
        };
        let key = &point.editor.key;
        if !point.source.matches(&s, &point.source.origin.workspace)
            || !book.owns(&point.editor)
            || book.revisions.get(key) != Some(&point.revision)
            || quote.message_id.trim().is_empty()
        {
            return false;
        }
        book.record_quote(key, quote, QuoteSelection::Bound(point.source));
        true
    }

    pub(crate) fn selected_quote(&self, point: &EditPoint, quote: &QuoteReference) -> bool {
        let Ok(s) = self.snapshot.lock() else {
            return false;
        };
        let key = &point.editor.key;
        point.source.matches(&s, &point.source.origin.workspace)
            && self.drafts.lock().is_ok_and(|book| {
                book.owns(&point.editor)
                    && matches!(book.quotes.get(key), Some(QuoteSelection::Bound(s)) if s == &point.source)
                    && book.rows.get(key).and_then(|row| row.quote.as_ref()) == Some(quote)
            })
    }

    /// Stage only while access metadata is incomplete in the same projected
    /// and authoritative conversation. Do not expose a previously held draft.
    fn with_pending_quote(
        &self,
        editor: &Editor,
        view: &RuntimeSnapshot,
        quote: &QuoteReference,
        visit: impl FnOnce(&mut Book, QuoteTarget, u64) -> bool,
    ) -> bool {
        let Key::Bot(ws, _) = &editor.key else {
            return false;
        };
        if quote.message_id.trim().is_empty() || view.capture_input_source(ws).is_some() {
            return false;
        }
        let Some(target) = QuoteTarget::capture(view, ws) else {
            return false;
        };
        let Ok(current) = self.snapshot.lock() else {
            return false;
        };
        if current.input_origins.get(ws) != view.input_origins.get(ws)
            || QuoteTarget::capture(&current, ws).as_ref() != Some(&target)
            || current.capture_input_source(ws).is_some()
        {
            return false;
        }
        let Ok(mut book) = self.drafts.lock() else {
            return false;
        };
        if !book.owns(editor) {
            return false;
        }
        let epoch = current.input_origins.get(ws).copied().unwrap_or_default();
        visit(&mut book, target, epoch)
    }

    pub(crate) fn stage_quote(
        &self,
        editor: &Editor,
        view: &RuntimeSnapshot,
        quote: &QuoteReference,
    ) -> bool {
        let Key::Bot(ws, _) = &editor.key else {
            return false;
        };
        self.with_pending_quote(editor, view, quote, |book, target, epoch| {
            if book.bot(ws, &target.registration, Some(target.logical.clone())) != editor.key {
                return false;
            }
            book.record_quote(&editor.key, quote, QuoteSelection::Waiting(target, epoch));
            true
        })
    }

    pub(crate) fn pending_quote(
        &self,
        editor: &Editor,
        view: &RuntimeSnapshot,
        quote: &QuoteReference,
    ) -> bool {
        self.with_pending_quote(editor, view, quote, |book, target, epoch| {
            matches!(book.quotes.get(&editor.key), Some(QuoteSelection::Waiting(t, e)) if *t == target && *e == epoch)
                && book.rows.get(&editor.key).and_then(|r| r.quote.as_ref()) == Some(quote)
        })
    }
}
