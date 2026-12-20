import { displayShortcut, useDesktopShortcuts } from '../../app/state/desktopShortcuts';
import { PeerIcon } from '../../ui/icons';
import { isImeKey } from '../state/compositionGuard';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { Overlay } from '../../app/components/Overlay';
import { clientApi } from '../../clientApi';

export interface ProjectSearchHit {
  readonly id: string;
  readonly kind: 'bot' | 'message' | 'task' | 'memory';
  readonly workspaceId: string;
  readonly title: string;
  readonly text: string;
  readonly messageId?: string;
  readonly sessionId?: string;
  readonly memoryId?: string;
  readonly updatedAt?: string;
}

interface ConversationSearchPaletteProps {
  readonly open: boolean;
  readonly i18n: I18nRuntime;
  readonly onClose: () => void;
  readonly onSelectHit: (hit: ProjectSearchHit) => void;
}

function highlightTitle(title: string, query: string): ReactNode {
  const q = query.trim();
  if (!q) return title;
  const lowerTitle = title.toLowerCase();
  const lowerQuery = q.toLowerCase();
  const index = lowerTitle.indexOf(lowerQuery);
  if (index < 0) return title;
  const before = title.slice(0, index);
  const match = title.slice(index, index + q.length);
  const after = title.slice(index + q.length);
  return (
    <>
      {before}
      <mark className="conversation-search-mark">{match}</mark>
      {after}
    </>
  );
}

const SEARCH_KIND_LABEL = {
  bot: 'projectAgent.search.section.bots',
  message: 'projectAgent.search.section.messages',
  task: 'projectAgent.search.section.tasks',
  memory: 'projectAgent.search.section.memory',
} as const;

function BotSearchSections({
  hits,
  loading,
  failed,
  query,
  activeIndex,
  i18n,
  onHover,
  onSelect,
}: {
  readonly hits: readonly ProjectSearchHit[];
  readonly loading: boolean;
  readonly failed: boolean;
  readonly query: string;
  readonly activeIndex: number;
  readonly i18n: I18nRuntime;
  readonly onHover: (index: number) => void;
  readonly onSelect: (hit: ProjectSearchHit) => void;
}) {
  const kinds = ['bot', 'message', 'task', 'memory'] as const;
  return (
    <>
      {hits.length === 0 && !loading && !failed ? (
        <div className="conversation-search-empty">{i18n.t('projectAgent.search.empty')}</div>
      ) : null}
      {kinds.map((kind) => {
        const rows = hits
          .map((hit, index) => ({ hit, index }))
          .filter((row) => row.hit.kind === kind);
        if (rows.length === 0) return null;
        return (
          <section key={kind} className="conversation-search-workspace-group">
            <div className="conversation-search-section-label">{i18n.t(SEARCH_KIND_LABEL[kind])}</div>
            {rows.map(({ hit, index }) => (
              <button
                key={hit.id}
                type="button"
                className={`conversation-search-item${activeIndex === index ? ' is-active' : ''}`}
                data-search-index={index}
                onMouseEnter={() => onHover(index)}
                onClick={() => onSelect(hit)}
              >
                <div className="conversation-search-item-main">
                  <div className="conversation-search-item-title">{highlightTitle(hit.title || hit.text, query)}</div>
                </div>
                {index < 9 ? <kbd className="conversation-search-item-shortcut">⌘{index + 1}</kbd> : null}
              </button>
            ))}
          </section>
        );
      })}
    </>
  );
}

export function ConversationSearchPalette({
  open,
  i18n,
  onClose,
  onSelectHit,
}: ConversationSearchPaletteProps) {
  const { bindings } = useDesktopShortcuts();
  const [query, setQuery] = useState('');
  const [botHits, setBotHits] = useState<readonly ProjectSearchHit[]>([]);
  const [loading, setLoading] = useState(false);
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const loadSeq = useRef(0);
  const [searchRevision, setSearchRevision] = useState(0);
  const [searchFailed, setSearchFailed] = useState(false);

  useEffect(() => {
    if (!open) return undefined;
    setBotHits([]);
    setSearchFailed(false);
    setQuery('');
    setActiveIndex(0);
    const focusTimer = window.setTimeout(() => inputRef.current?.focus(), 0);
    return () => window.clearTimeout(focusTimer);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    return clientApi.onProjectAgentChanged(event => {
      if (!event.memoryPolicyChanged) return;
      loadSeq.current++;
      setBotHits(hits => hits.filter(hit => hit.kind !== 'memory'));
      setSearchRevision(revision => revision + 1);
    });
  }, [open]);

  useEffect(() => {
    if (!open) return undefined;
    setLoading(true);
    setSearchFailed(false);
    const seq = ++loadSeq.current;
    const handle = window.setTimeout(() => {
      void clientApi.projectAgentSearch({ query }).then((result) => {
        if (seq !== loadSeq.current) return;
        if (!result?.ok || !Array.isArray(result.hits)) throw new Error('Search unavailable');
        const hits = result.hits;
        setBotHits(hits.filter((hit): hit is ProjectSearchHit => (
          Boolean(hit)
          && (hit.kind === 'bot' || hit.kind === 'message' || hit.kind === 'task' || hit.kind === 'memory')
          && typeof hit.workspaceId === 'string'
        )));
        setLoading(false);
      }).catch(() => {
        if (seq !== loadSeq.current) return;
        setSearchFailed(true);
        setLoading(false);
      });
    }, 80);
    return () => { window.clearTimeout(handle); loadSeq.current++; };
  }, [open, query, searchRevision]);

  useEffect(() => {
    setActiveIndex(0);
  }, [query]);

  useEffect(() => {
    if (activeIndex >= botHits.length) setActiveIndex(Math.max(0, botHits.length - 1));
  }, [activeIndex, botHits.length]);

  useEffect(() => {
    if (!open) return;
    const node = listRef.current?.querySelector<HTMLElement>(`[data-search-index="${activeIndex}"]`);
    node?.scrollIntoView({ block: 'nearest' });
  }, [activeIndex, open, botHits.length]);

  if (!open) return null;

  return (
    <Overlay
      onClose={onClose}
      ariaLabel={i18n.t('searchChats.open')}
      panelClassName="conversation-search-panel"
    >
      {({ requestClose }) => (
        <div
          className="conversation-search"
          onKeyDown={(event) => {
            if (event.defaultPrevented || isImeKey(event.nativeEvent)) return;
            if (event.key === 'Escape') {
              event.preventDefault();
              event.stopPropagation();
              requestClose();
              return;
            }
            if (event.key === 'ArrowDown') {
              event.preventDefault();
              const last = Math.max(0, botHits.length - 1);
              setActiveIndex((index) => Math.min(last, index + 1));
              return;
            }
            if (event.key === 'ArrowUp') {
              event.preventDefault();
              setActiveIndex((index) => Math.max(0, index - 1));
              return;
            }
            if (event.key === 'Enter') {
              event.preventDefault();
              const hit = botHits[activeIndex];
              if (hit) {
                requestClose();
                onSelectHit(hit);
              }
              return;
            }
            if ((event.metaKey || event.ctrlKey) && /^[1-9]$/.test(event.key)) {
              const hit = botHits[Number(event.key) - 1];
              if (hit) {
                event.preventDefault();
                requestClose();
                onSelectHit(hit);
              }
            }
          }}
        >
          <div className="conversation-search-input-row">
            <PeerIcon name="search" size={16} className="conversation-search-icon" />
            <input
              ref={inputRef}
              className="conversation-search-input"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={i18n.t('projectAgent.search.placeholder')}
              aria-label={i18n.t('projectAgent.search.placeholder')}
              autoComplete="off"
              spellCheck={false}
            />
            <kbd className="conversation-search-kbd">{displayShortcut(bindings.globalSearch.accelerator)}</kbd>
          </div>

          <div className="conversation-search-body" ref={listRef}>
            {searchFailed ? <div className="conversation-search-empty" role="status">
              {i18n.locale.startsWith('zh') ? '搜索暂不可用' : 'Search is temporarily unavailable'} ·{' '}
              <button type="button" className="ui-button is-compact" onClick={() => setSearchRevision(revision => revision + 1)}>
                {i18n.locale.startsWith('zh') ? '重试' : 'Retry'}
              </button>
            </div> : null}
            <BotSearchSections
              hits={botHits}
              loading={loading}
              failed={searchFailed}
              query={query}
              activeIndex={activeIndex}
              i18n={i18n}
              onHover={setActiveIndex}
              onSelect={(hit) => {
                onSelectHit(hit);
                requestClose();
              }}
            />
          </div>
        </div>
      )}
    </Overlay>
  );
}
