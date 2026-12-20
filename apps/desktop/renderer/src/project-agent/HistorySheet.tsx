import { useEffect, useId, useState, type RefObject } from 'react';
import type { I18nRuntime, TranslationKey } from '@peer-agent/i18n';
import { Overlay } from '../app/components/Overlay';
import { clientApi } from '../clientApi';
import { Dropdown } from '../app/components/Dropdown';
import { MarkdownMessage } from '../chat/components/markdown/MarkdownMessage';
import { PeerIcon } from '../ui/icons';
import { formatDrawerStamp } from './state/drawerState';
import { historyTitle, type HistoryConversation } from './state/historyPresentation';
import { HistoryConversationList } from './HistoryConversationList';
import './styles/bot-history.css';
export type { HistoryConversation } from './state/historyPresentation';

export interface HistoryBotChoice {
  readonly workspaceId: string;
  readonly displayName: string;
}

interface HistoryLine {
  readonly id: string;
  readonly role: string;
  readonly text: string;
}

export const LEGACY_ARCHIVE_BADGE_ZH = '迁移自旧版 · 只读归档';
export const LEGACY_ARCHIVE_BADGE_EN = 'Migrated from legacy version · Read-only archive';
const PENDING_COMPOSER_PREFILL_KEY = 'peer:pending-bot-composer-prefill';

export function buildArchiveQuotePrompt(input: {
  readonly title: string;
  readonly lines: readonly { readonly role: string; readonly text: string }[];
  readonly isZh: boolean;
}): string {
  const cleanTitle = input.title.trim();
  const excerpt = input.lines
    .slice(-2)
    .map(line => line.text.trim().replace(/\s+/g, ' '))
    .filter(Boolean)
    .join(' / ')
    .slice(0, 260);
  if (input.isZh) {
    const header = cleanTitle ? `引用旧版只读归档「${cleanTitle}」继续：` : '引用旧版只读归档继续：';
    return excerpt ? `${header}\n> ${excerpt}\n\n` : header;
  }
  const header = cleanTitle ? `Continue from read-only legacy archive "${cleanTitle}": ` : 'Continue from read-only legacy archive: ';
  return excerpt ? `${header}\n> ${excerpt}\n\n` : header;
}

export function historyContinueErrorKey(code?: string): TranslationKey {
  switch (code) {
    case 'NOT_FOUND':
    case 'WORKSPACE_NOT_FOUND':
      return 'projectAgent.history.continueTargetUnavailable';
    case 'HOST_OFFLINE':
    case 'DAEMON_NOT_EXECUTION_HOST':
      return 'projectAgent.history.continueHostOffline';
    case 'BOT_TURN_IN_FLIGHT':
      return 'projectAgent.history.continueBusy';
    case 'CONVERSATION_LEGACY_READONLY':
    case 'CONVERSATION_HANDED_OFF_READONLY':
      return 'projectAgent.history.continueReadonly';
    default:
      return 'projectAgent.history.continueFailed';
  }
}

export function HistorySheet({
  open,
  unscoped = false,
  embedded = false,
  workspaceId = '',
  items,
  bots = [],
  i18n,
  onClose,
  restoreFocusRef,
  onContinued,
}: {
  readonly open: boolean;
  readonly unscoped?: boolean;
  readonly embedded?: boolean;
  readonly workspaceId?: string;
  readonly items?: readonly HistoryConversation[];
  readonly bots?: readonly HistoryBotChoice[];
  readonly i18n: I18nRuntime;
  readonly onClose?: () => void;
  readonly restoreFocusRef?: RefObject<HTMLElement | null>;
  readonly onContinued?: (workspaceId: string) => void;
}) {
  const titleId = useId();
  const [loaded, setLoaded] = useState<readonly HistoryConversation[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [lines, setLines] = useState<readonly HistoryLine[]>([]);
  const [botId, setBotId] = useState(workspaceId);
  const [busy, setBusy] = useState(false);
  const [needsConfirm, setNeedsConfirm] = useState(false);
  const [error, setError] = useState<TranslationKey | null>(null);
  const [readState, setReadState] = useState<'loading' | 'ready' | 'unavailable'>('loading');
  const [previewState, setPreviewState] = useState<'loading' | 'ready' | 'unavailable'>('loading');
  const [readEpoch, setReadEpoch] = useState(0);
  const [previewEpoch, setPreviewEpoch] = useState(0);
  const [continuedTo, setContinuedTo] = useState<string | null>(null);

  useEffect(() => {
    if (!open) {
      setSelectedId(null);
      setLines([]);
      setNeedsConfirm(false);
      setError(null);
      setBusy(false);
      setLoaded([]);
      setReadState('loading');
      setContinuedTo(null);
      return undefined;
    }
    setBotId(workspaceId);
    if (!unscoped) return undefined;
    let cancelled = false;
    setLoaded([]);
    setReadState('loading');
    void clientApi.projectAgentListHistory({ unscoped: true }).then((result) => {
      if (cancelled) return;
      setLoaded(Array.isArray(result?.history) ? result.history : []);
      setReadState(result?.ok ? 'ready' : 'unavailable');
    }).catch(() => {
      if (!cancelled) { setLoaded([]); setReadState('unavailable'); }
    });
    return () => {
      cancelled = true;
    };
  }, [open, unscoped, workspaceId, readEpoch]);

  useEffect(() => {
    if (!open || !selectedId) {
      setLines([]);
      setNeedsConfirm(false);
      return undefined;
    }
    let cancelled = false;
    setNeedsConfirm(false);
    setLines([]);
    setPreviewState('loading');
    void clientApi.conversationsGet({ id: selectedId }).then((result) => {
      if (cancelled) return;
      setLines(historyLines(result?.window));
      setPreviewState(result ? 'ready' : 'unavailable');
    }).catch(() => {
      if (!cancelled) { setLines([]); setPreviewState('unavailable'); }
    });
    return () => {
      cancelled = true;
    };
  }, [open, selectedId, previewEpoch]);

  if (!open) return null;
  const rows = items ?? loaded;
  const selected = rows.find((item) => item.id === selectedId) ?? null;
  const targetBot = unscoped ? botId : workspaceId;
  const isZh = i18n.locale.startsWith('zh');

  const quoteInMainChat = (requestClose?: () => void) => {
    if (!selected || !targetBot) return;
    const title = historyTitle(selected, i18n.t('projectAgent.history.untitled'));
    const text = buildArchiveQuotePrompt({ title, lines, isZh });
    if (typeof window !== 'undefined') {
      try {
        window.sessionStorage?.setItem(
          PENDING_COMPOSER_PREFILL_KEY,
          JSON.stringify({ workspaceId: targetBot, text }),
        );
      } catch {
        // Storage may be unavailable in restricted contexts; live event still delivers.
      }
      window.dispatchEvent(new CustomEvent('peer:prefill-bot-composer', {
        detail: { workspaceId: targetBot, text },
      }));
    }
    if (embedded) onContinued?.(targetBot);
    else {
      setContinuedTo(targetBot);
      requestClose?.();
    }
  };

  const content = (requestClose?: () => void) => <>
      {(!embedded || selected) && <div className="bot-sheet-head">
        <div><h2 id={titleId}>{selected ? historyTitle(selected, i18n.t('projectAgent.history.untitled')) : i18n.t('projectAgent.list.history')}</h2>
          {selected ? (
            <div className="bot-history-archive-meta">
              <span className="bot-history-archive-badge" data-archive-badge="legacy-readonly">
                <PeerIcon name="historyLog" size={12.5} />
                <span>{isZh ? LEGACY_ARCHIVE_BADGE_ZH : LEGACY_ARCHIVE_BADGE_EN}</span>
              </span>
              <time dateTime={selected.updatedAt}>{formatDrawerStamp(selected.updatedAt)}</time>
            </div>
          ) : (
            <p>{i18n.t('projectAgent.history.hint')}</p>
          )}
        </div>
        {!embedded && <button type="button" className="bot-sheet-close" aria-label={i18n.t('projectAgent.drawer.close')} onClick={requestClose}>
          <PeerIcon name="close" size={18} />
        </button>}
      </div>}
      {selected ? (
        <div className="bot-history-detail">
          <button type="button" className="bot-history-back" onClick={() => setSelectedId(null)}>
            <PeerIcon name="chevronLeft" size={15} />{i18n.t('projectAgent.history.back')}
          </button>
          <div className="bot-history-log" aria-busy={previewState === 'loading'}>
            {previewState !== 'ready' ? <p className="bot-history-empty" role="status">{i18n.t(previewState === 'loading'
              ? 'projectAgent.history.loadingPreview' : 'projectAgent.history.previewUnavailable')}
              {previewState === 'unavailable' ? <button type="button" onClick={() => setPreviewEpoch(value => value + 1)}>{i18n.t('projectAgent.history.retry')}</button> : null}
            </p> : !lines.length ? <p className="bot-history-empty">{i18n.t('projectAgent.history.noPreview')}</p> : null}
            {lines.map((line) => (
              <article key={line.id} className="bot-history-line" data-role={line.role}>
                <span>{i18n.t(line.role === 'user' ? 'projectAgent.history.user' : 'projectAgent.history.assistant')}</span>
                {line.role === 'assistant' ? <MarkdownMessage content={line.text} /> : <p>{line.text || i18n.t('projectAgent.history.attachmentOnly')}</p>}
              </article>
            ))}
          </div>
          <div className="bot-history-actions">
          {unscoped ? (
            <div className="bot-history-pick">
              <span>{i18n.t('projectAgent.drawer.historyPickBot')}</span>
              <Dropdown value={botId} options={bots.map(bot => ({ value: bot.workspaceId, label: bot.displayName }))}
                onChange={setBotId} disabled={busy || !bots.length} ariaLabel={i18n.t('projectAgent.drawer.historyPickBot')}
                placeholder={i18n.t('projectAgent.drawer.historyPickBot')} searchable menuPlacement="up" />
            </div>
          ) : null}
          {needsConfirm ? <p className="bot-history-confirm">{i18n.t('projectAgent.drawer.historyPartial')}</p> : null}
          {error ? <p className="bot-sheet-error" role="alert">{i18n.t(error)}</p> : null}
          <div className="bot-history-action-row">
            <button
              type="button"
              className="bot-sheet-submit bot-history-quote-continue"
              data-history-action="quote-in-main-chat"
              disabled={busy || !targetBot || previewState !== 'ready'}
              onClick={() => quoteInMainChat(requestClose)}
            >
              <PeerIcon name="arrowUpRight" size={14} />
              <span>{isZh ? '在主聊引用继续' : 'Continue in main chat'}</span>
            </button>
            <button
              type="button"
              className="bot-history-secondary"
              disabled={busy || !targetBot || previewState !== 'ready'}
              onClick={() => {
                void continueHistory(
                  targetBot,
                  selected.id,
                  needsConfirm,
                  setBusy,
                  setError,
                  setNeedsConfirm,
                  workspaceId => {
                    if (embedded) onContinued?.(workspaceId);
                    else { setContinuedTo(workspaceId); requestClose?.(); }
                  },
                );
              }}
            >
              {i18n.t(busy ? 'projectAgent.history.submitting' : needsConfirm
                ? 'projectAgent.drawer.historyPartialConfirm'
                : 'projectAgent.drawer.continueHistory')}
            </button>
          </div>
          </div>
        </div>
      ) : null}
      <HistoryConversationList items={rows} active={!selected} state={items || !unscoped ? 'ready' : readState}
        i18n={i18n} onRetry={() => setReadEpoch(value => value + 1)} onChoose={id => { setError(null); setLines([]); setPreviewState('loading'); setSelectedId(id); }} />
  </>;
  if (embedded) return <div className="bot-history-sheet settings-unassigned-history">{content()}</div>;
  return <Overlay
    ariaLabel={i18n.t('projectAgent.list.history')}
    panelClassName="bot-sheet bot-history-sheet"
    restoreFocusRef={restoreFocusRef}
    backdropClassName="bot-history-backdrop"
    onClose={() => { if (continuedTo && onContinued) onContinued(continuedTo); else onClose?.(); }}
  >
    {({ requestClose }) => content(requestClose)}
  </Overlay>;
}

function historyLines(messages: unknown): readonly HistoryLine[] {
  if (!Array.isArray(messages)) return [];
  return messages.map((message, index) => {
    const row = message && typeof message === 'object' ? message as Record<string, unknown> : {};
    const id = typeof row.id === 'string' && row.id ? row.id : String(index);
    const role = typeof row.role === 'string' ? row.role : '';
    return { id, role, text: textOf(row.content) };
  }).filter(line => line.role === 'user' || line.role === 'assistant');
}

function textOf(content: unknown): string {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content.map((part) => {
    if (typeof part === 'string') return part;
    if (part && typeof part === 'object' && typeof (part as { text?: unknown }).text === 'string') {
      return (part as { text: string }).text;
    }
    return '';
  }).filter(Boolean).join('\n');
}

async function continueHistory(
  workspaceId: string,
  conversationId: string,
  confirmMissing: boolean,
  setBusy: (busy: boolean) => void,
  setError: (error: TranslationKey | null) => void,
  setNeedsConfirm: (needed: boolean) => void,
  onContinued?: (workspaceId: string) => void,
) {
  if (!workspaceId || !conversationId) return;
  setBusy(true);
  setError(null);
  try {
    const result = await clientApi.projectAgentContinueHistory({
      workspaceId,
      conversationId,
      inputId: crypto.randomUUID(),
      ...(confirmMissing ? { confirmMissing: true } : {}),
    });
    if (result?.code === 'BACKGROUND_CONFIRMATION_REQUIRED') {
      setNeedsConfirm(true);
      return;
    }
    if (!result?.ok) {
      setError(historyContinueErrorKey(result?.code));
      return;
    }
    onContinued?.(workspaceId);
  } catch {
    setError(historyContinueErrorKey());
  } finally {
    setBusy(false);
  }
}
