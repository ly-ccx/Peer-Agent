import { useEffect, useId, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { clientApi } from '../../clientApi';
import { isImeKey } from '../../chat/state/compositionGuard';
import { ChoiceStrip } from '../../ui/forms/ChoiceStrip';
import {
  acceleratorFromInput, FIXED_SHORTCUTS, SEND_SHORTCUTS, WINDOW_SHORTCUTS,
  type SendMessageShortcut, type ShortcutSaveResult, type WindowShortcut,
} from '../../../../electron/shared/desktop-shortcuts.mjs';
import { displayShortcut, isMacShortcuts, readDesktopShortcuts, useDesktopShortcutSettings } from '../state/desktopShortcuts';

const windowActions = Object.keys(WINDOW_SHORTCUTS) as WindowShortcut[];
const inputActions = Object.keys(SEND_SHORTCUTS) as SendMessageShortcut[];
const navigation = [
  { label: 'shortcuts.switchBots', keys: [FIXED_SHORTCUTS.switchBot[0]!, FIXED_SHORTCUTS.switchBot[8]!] },
  { label: 'shortcuts.history', keys: [FIXED_SHORTCUTS.back, FIXED_SHORTCUTS.forward] },
  { label: 'shortcuts.openSettings', keys: [FIXED_SHORTCUTS.settings] },
  { label: 'shortcuts.closeLayer', keys: ['Escape'] },
] as const;

export function ShortcutsPanel({ i18n }: { readonly i18n: I18nRuntime }) {
  const id = useId();
  const snapshot = useDesktopShortcutSettings();
  const [recording, setRecording] = useState<WindowShortcut | null>(null);
  const [query, setQuery] = useState('');
  const [pending, setPending] = useState(false);
  const [readFailed, setReadFailed] = useState(false);
  const [conflict, setConflict] = useState<WindowShortcut | null>(null);
  const [feedback, setFeedback] = useState('');
  const nativeRecording = useRef(false);
  const request = useRef(0);
  const saving = useRef(false);
  const t = i18n.t;
  const search = query.trim().toLowerCase();
  const matches = (...values: string[]) => values.some(value => value.toLowerCase().includes(search));
  const send = snapshot?.sendMessage ?? 'enter';
  const inputHint = t('shortcuts.newline', { key: displayShortcut(send === 'enter' ? 'Shift+Enter' : 'Enter') });
  const allDefault = snapshot?.sendMessage === 'enter' && Object.values(snapshot.bindings).every(binding => binding.isDefault);

  function stopRecording() {
    request.current += 1;
    setRecording(null);
    if (nativeRecording.current) {
      nativeRecording.current = false;
      void clientApi.setShortcutRecording(false).catch(() => {});
    }
  }

  useEffect(() => {
    void readDesktopShortcuts().catch(() => setReadFailed(true));
    window.addEventListener('blur', stopRecording);
    return () => {
      window.removeEventListener('blur', stopRecording);
      request.current += 1;
      if (nativeRecording.current) void clientApi.setShortcutRecording(false).catch(() => {});
    };
  }, []);

  async function startRecording(action: WindowShortcut, button: HTMLButtonElement) {
    if (saving.current || recording === action) return;
    const identity = ++request.current;
    nativeRecording.current = true;
    setConflict(null);
    setFeedback('');
    try {
      const active = await clientApi.setShortcutRecording(true);
      if (identity !== request.current) return;
      if (active && document.activeElement === button) setRecording(action);
      else stopRecording();
    } catch {
      if (identity !== request.current) return;
      stopRecording();
      setFeedback(t('shortcuts.saveFailed'));
    }
  }

  async function save(run: () => Promise<ShortcutSaveResult>, action: WindowShortcut | null = null) {
    if (saving.current) return;
    saving.current = true;
    stopRecording();
    setPending(true);
    setConflict(null);
    setFeedback('');
    try {
      const result = await run();
      if (!result.success) {
        if (result.error === 'conflict') setConflict(action);
        setFeedback(t(result.error === 'conflict' ? 'shortcuts.conflictDetail'
          : result.error === 'system-reserved' ? 'shortcuts.reserved'
          : result.error === 'invalid' ? 'shortcuts.invalid' : 'shortcuts.saveFailed'));
      }
    } catch {
      setFeedback(t('shortcuts.saveFailed'));
    } finally {
      saving.current = false;
      setPending(false);
    }
  }

  const rows = windowActions.filter(action => matches(t(`shortcuts.${action}`), t(`shortcuts.${action}.description`),
    displayShortcut(snapshot?.bindings[action].accelerator ?? WINDOW_SHORTCUTS[action])));
  const showSend = matches(t('shortcuts.send'), inputHint, ...Object.values(SEND_SHORTCUTS).map(displayShortcut));
  const showStop = matches(t('shortcuts.stop'), 'Esc', displayShortcut(FIXED_SHORTCUTS.stop));
  const navRows = navigation.filter(row => matches(t(row.label), ...row.keys.map(displayShortcut)));
  const noMatches = !rows.length && !showSend && !showStop && !navRows.length;

  return <div className="general-panel shortcuts-panel">
    <header className="shortcuts-panel__header">
      <div><h2>{t('shortcuts.title')}</h2><p>{t('shortcuts.description')}</p></div>
      <div className="shortcut-header-actions">
        <input type="search" aria-label={t('shortcuts.filter')} placeholder={t('shortcuts.filter')}
          value={query} onChange={event => setQuery(event.currentTarget.value)} />
        <button type="button" className="settings-btn shortcut-reset-all" disabled={!snapshot || allDefault || pending}
          onClick={() => void save(() => clientApi.resetShortcut('all'))}>{t('shortcuts.resetAll')}</button>
      </div>
    </header>

    {rows.length ? <section className="shortcut-group" aria-labelledby={id + '-window'}>
      <h3 id={id + '-window'}>{t('shortcuts.windowGroup')}</h3>
      {rows.map(action => {
        const binding = snapshot?.bindings[action];
        const isRecording = action === recording;
        const hasConflict = action === conflict;
        const title = t(`shortcuts.${action}`);
        return <div className="shortcut-row" key={action}>
          <div className="shortcut-description">
            <strong>{title}</strong><span>{t(`shortcuts.${action}.description`)}</span>
          </div>
          <div className="shortcut-controls">
            <button type="button" className={`shortcut-recorder${isRecording ? ' is-recording' : ''}`} disabled={!binding}
              aria-label={t('shortcuts.record', { action: title })} aria-pressed={isRecording} data-action={action}
              onClick={event => void startRecording(action, event.currentTarget)}
              onBlur={() => { if (nativeRecording.current) stopRecording(); }}
              onKeyDown={event => {
                if (!isRecording || isImeKey(event.nativeEvent) || event.key === 'Tab' && !event.metaKey && !event.ctrlKey && !event.altKey) return;
                event.preventDefault();
                event.stopPropagation();
                if (event.key === 'Escape' && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) stopRecording();
                else if (!event.repeat) {
                  const accelerator = acceleratorFromInput(event.nativeEvent, isMacShortcuts);
                  if (accelerator) void save(() => clientApi.updateShortcut(action, accelerator), action);
                }
              }}>
              {isRecording ? <span>{t('shortcuts.recording')}</span> : <kbd>{displayShortcut(binding?.accelerator ?? WINDOW_SHORTCUTS[action])}</kbd>}
            </button>
            <span className={`shortcut-state${hasConflict ? ' is-error' : binding ? ' is-ok' : ''}`}>
              <span className="shortcut-state__dot" aria-hidden="true" />
              {t(hasConflict ? 'shortcuts.conflict' : binding ? 'shortcuts.available' : 'shortcuts.loading')}
            </span>
            <button type="button" className="shortcut-reset" disabled={!binding || binding.isDefault || pending}
              onClick={() => void save(() => clientApi.resetShortcut(action), action)}>{t('shortcuts.reset')}</button>
          </div>
        </div>;
      })}
    </section> : null}

    {showSend || showStop ? <section className="shortcut-group" aria-labelledby={id + '-input'}>
      <h3 id={id + '-input'}>{t('shortcuts.inputGroup')}</h3>
      {showSend ? <div className="shortcut-row">
        <div className="shortcut-description"><strong>{t('shortcuts.send')}</strong><span>{inputHint}</span></div>
        <ChoiceStrip kind="radio" className="shortcut-send-choice" label={t('shortcuts.send')} value={send}
          options={inputActions.map(value => ({ value, label: displayShortcut(SEND_SHORTCUTS[value]), disabled: !snapshot }))}
          onChange={value => { if (value !== send) void save(() => clientApi.updateShortcut('sendMessage', value)); }} />
      </div> : null}
      {showStop ? <div className="shortcut-row">
        <div className="shortcut-description"><strong>{t('shortcuts.stop')}</strong></div>
        <div className="shortcut-key-pair"><kbd>Esc</kbd><kbd>{displayShortcut(FIXED_SHORTCUTS.stop)}</kbd></div>
      </div> : null}
    </section> : null}

    {navRows.length ? <section className="shortcut-group" aria-labelledby={id + '-navigation'}>
      <h3 id={id + '-navigation'}>{t('shortcuts.navigationGroup')}</h3>
      <dl className="shortcut-reference">
        {navRows.map(row => <div key={row.label}>
          <dt>{t(row.label)}</dt>
          <dd className="shortcut-key-pair">{row.label === 'shortcuts.switchBots' ? <kbd>{row.keys.map(displayShortcut).join('–')}</kbd> : row.keys.map(key => <kbd key={key}>{displayShortcut(key)}</kbd>)}</dd>
        </div>)}
      </dl>
    </section> : null}

    {noMatches ? <p className="shortcut-feedback">{t('shortcuts.noMatches')}</p> : null}
    {readFailed && !snapshot ? <button type="button" className="shortcut-reset" onClick={() => {
      setReadFailed(false);
      void readDesktopShortcuts().catch(() => setReadFailed(true));
    }}>{t('shortcuts.retry')}</button> : null}
    <p className="shortcut-feedback" role="status">{feedback || (recording ? t('shortcuts.recordingHelp') : '')}</p>
  </div>;
}
