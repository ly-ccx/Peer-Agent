import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { clientApi } from '../../../clientApi';
import { isImeKey } from '../../../chat/state/compositionGuard';
import { FormFeedback } from '../../../ui/forms/FormFeedback';
import { useEditableResource } from '../../../ui/forms/useEditableResource';
import { useUnsavedChanges } from '../../../ui/forms/UnsavedChanges';

export function LegacyGlobalRules({ i18n, returnFocusId }: { i18n: I18nRuntime; returnFocusId: string }) {
  const fieldId = useId();
  const feedbackId = useId();
  const [editing, setEditing] = useState(false);
  const field = useRef<HTMLTextAreaElement>(null);
  const form = useEditableResource('settings.legacy-global-rules', { revision: '', content: '' }, {
    read: async () => {
      const result = await clientApi.projectAgentWorkspaceRequest('vault.global_rules.get', {});
      if (!result.ok) throw Error(result.code);
      return { revision: result.revision, content: result.content };
    },
    write: async (draft) => {
      const result = await clientApi.projectAgentWorkspaceRequest('vault.global_rules.set', {
        content: draft.content,
        expectedRevision: draft.revision,
        operationId: crypto.randomUUID(),
      });
      if (!result.ok) throw Error(result.code);
      return { revision: result.revision, content: result.content };
    },
  });
  useEffect(() => clientApi.onProjectAgentVaultChanged(() => { void form.reload(); }), [form.reload]);
  useUnsavedChanges({ dirty: form.dirty, busy: form.saving, save: form.save, discard: form.reset });

  const visible = Boolean(form.saved.content.trim() || form.dirty || form.readError);
  useLayoutEffect(() => {
    if (!editing) return;
    if (visible) {
      field.current?.focus({ preventScroll: true });
    } else {
      setEditing(false);
      document.getElementById(returnFocusId)?.focus({ preventScroll: true });
    }
  }, [editing, visible, returnFocusId]);

  if (!visible) return null;
  const text = i18n.t('settings.legacyRules.title');
  return (
    <section className="settings-flat-callout personalization-legacy-rules" aria-label={text}>
      <div className="personalization-legacy-copy">
        <h3>{text}</h3>
        <p>{i18n.t('settings.legacyRules.description')}</p>
        {!editing && form.saved.content.trim() && <p className="personalization-legacy-preview">{form.saved.content}</p>}
      </div>
      {!editing && form.loaded && <button type="button" className="ui-button"
        aria-controls={fieldId} aria-expanded={false} onClick={() => setEditing(true)}>
        {i18n.t('settings.legacyRules.edit')}
      </button>}
      {editing && <>
        <textarea ref={field} id={fieldId} className="personalization-textarea" rows={4} value={form.draft.content}
          disabled={form.saving} aria-label={text} aria-describedby={feedbackId}
          onChange={event => form.edit({ ...form.draft, content: event.currentTarget.value })}
          onKeyDown={event => {
            if (event.key.toLowerCase() === 's' && (event.metaKey || event.ctrlKey) && !isImeKey(event)) {
              event.preventDefault();
              if (!form.stale) void form.save();
            }
          }} />
        <div className="settings-flat-actions">
          <button type="button" className="ui-button" disabled={form.saving || !form.draft.content}
            onClick={() => form.edit({ ...form.draft, content: '' })}>{i18n.t('settings.legacyRules.clear')}</button>
          <button type="button" className="ui-button" disabled={form.saving || !form.dirty}
            onClick={form.reset}>{i18n.t('forms.reset')}</button>
          <button type="button" className="ui-button is-primary" disabled={form.saving || !form.dirty || form.stale}
            onClick={() => { void form.save(); }}>{i18n.t(form.saving ? 'forms.saving' : 'forms.save')}</button>
        </div>
      </>}
      <FormFeedback id={feedbackId} i18n={i18n} {...form} onReload={form.reload}
        onRetry={form.saveError ? form.reload : undefined} />
    </section>
  );
}
