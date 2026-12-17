import { useEffect, useState, type Ref, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { BotWorkSessionRow, workPanelStatusKey } from '../conversation/BotWorkSessionRow';
import { PeerIcon } from '../../ui/icons';
import { workArchiveCount, workHistoryChains, type WorkPanelRow } from '../state/botWorkPanelState';
import { useProjection } from '../state/useBotProjection';

export function MatterWorkList({ matters, count, current, loading, available, active, selectedId, unread, i18n, more, onOpen, onQuickCancel }: {
  matters: readonly WorkPanelRow[];
  count: number;
  current: readonly WorkPanelRow[];
  loading: boolean;
  available: boolean;
  active: boolean;
  selectedId: string | null;
  unread: ReadonlySet<string>;
  i18n: I18nRuntime;
  more?: () => void;
  onOpen: (row: WorkPanelRow) => void;
  onQuickCancel?: (row: WorkPanelRow) => Promise<boolean>;
}) {
  const projection = useProjection();
  const hasRunning = matters.some(item => {
    const pres = item.matterId
      ? projection?.snapshot?.items.find(m => m.matterId === item.matterId)?.presentation
      : undefined;
    if (pres) return pres.phase === 'running' || pres.phase === 'settling';
    return item.status === 'running' || item.status === 'review';
  }) || current.some(item => item.status === 'running' || item.status === 'review');
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), hasRunning ? 1_000 : 30_000);
    return () => window.clearInterval(timer);
  }, [active, hasRunning]);
  const row = (item: WorkPanelRow, quick = false) => {
    const projected = item.matterId
      ? projection?.snapshot?.items.find(m => m.matterId === item.matterId)?.presentation
      : undefined;
    return <BotWorkSessionRow key={item.id} row={item} now={now} i18n={i18n}
      presentation={projected}
      selected={item.id === selectedId} unread={unread.has(item.id)} onOpen={onOpen} onQuickCancel={quick ? onQuickCancel : undefined} />;
  };
  const emptyLead = i18n.t('projectAgent.workPanel.noActiveMatters');
  const emptyJoiner = i18n.locale.startsWith('zh') && !/[。！？；]$/.test(emptyLead) ? '；' : ' ';
  return <>
    <section className="bot-work-panel-section" data-work-matters>
      <header className="bot-work-panel-section-head"><h3>{i18n.t('projectAgent.workPanel.matters')}</h3>
        {available && <span>{i18n.t('projectAgent.workPanel.activeMatters', { count })}</span>}
      </header>
      <div className="bot-work-panel-rows">{matters.map(item => row(item, true))}</div>
      {available && !matters.length && <p className="bot-work-panel-empty">
        <span>{emptyLead}</span>{emptyJoiner}{i18n.t('projectAgent.workPanel.matterHint')}
      </p>}
      {more && <button type="button" className="bot-work-panel-more" disabled={loading} onClick={more}>{i18n.t('projectAgent.workPanel.loadMore')}</button>}
    </section>
    {(['needsYou', 'doing'] as const).map(lane => {
      const visible = current.filter(item => item.lane === lane);
      return visible.length > 0 && <section className="bot-work-panel-section" key={lane} data-group={lane}>
        <header className="bot-work-panel-section-head"><h3>{i18n.t(`projectAgent.workPanel.${lane}`)}</h3></header>
        <div className="bot-work-panel-rows">{visible.map(item => row(item))}</div>
      </section>;
    })}
  </>;
}

export function WorkHistory({ i18n, rows, knownTotal = 0, loading, open, headingRef, searchRef, unavailable, onMore, onToggle, onChoose, renderActions, renderClassic }: {
  i18n: I18nRuntime;
  rows: readonly WorkPanelRow[];
  knownTotal?: number;
  loading: boolean;
  open: boolean;
  headingRef: Ref<HTMLElement>;
  searchRef: Ref<HTMLInputElement>;
  unavailable: boolean;
  onMore?: () => void;
  onToggle: (open: boolean) => void;
  onChoose: (row: WorkPanelRow) => void;
  renderActions: (row: WorkPanelRow) => ReactNode;
  renderClassic: (query: string) => ReactNode;
}) {
  const projection = useProjection();
  const [query, setQuery] = useState('');
  const normalized = query.trim().toLocaleLowerCase();
  const chains = workHistoryChains(rows);
  const matches = chains.filter(({ attempts }) => attempts.some(row =>
    row.title.toLocaleLowerCase().includes(normalized) || (row.matterNumber !== undefined && `#${row.matterNumber}` === normalized)));
  const search = i18n.t('projectAgent.workPanel.historySearch');
  const renderAttempt = (row: WorkPanelRow) => {
    const projected = row.matterId
      ? projection?.snapshot?.items.find(m => m.matterId === row.matterId)?.presentation
      : undefined;
    return <div className="bot-work-history-attempt" key={row.id}>
      <BotWorkSessionRow row={row} now={Date.now()} i18n={i18n} presentation={projected} onOpen={onChoose} absoluteTime />
      {renderActions(row)}
    </div>;
  };
  return <details className="bot-work-panel-archive" open={open}
    onToggle={event => { if (event.target === event.currentTarget) onToggle(event.currentTarget.open); }}>
    <summary ref={headingRef} className="bot-work-panel-group-heading">
      <PeerIcon className="bot-work-archive-chevron" name="chevronRight" size={13} />
      <span className="bot-work-panel-archive-title">{i18n.t('projectAgent.workPanel.archive')}</span>
      <span className="bot-work-panel-archive-state">{i18n.t(open ? 'projectAgent.workPanel.archiveExpanded' : 'projectAgent.workPanel.archiveCollapsed')}</span>
      <span className="bot-work-panel-group-count">{workArchiveCount(rows.length, knownTotal, Boolean(onMore))}</span>
    </summary>
    {open && <div className="bot-work-panel-rows">
      <input ref={searchRef} className="ui-input" type="search" aria-label={search} placeholder={search} value={query}
        onChange={event => setQuery(event.target.value)} />
      {matches.map(({ row, attempts }) => attempts.length === 1 ? renderAttempt(row) : (
        <details className="bot-work-history-chain" key={row.id}>
          <summary data-work-row={`chain:${row.id}`}>
            <span className="bot-work-history-chain-title">{row.title}</span>
            <span className="bot-work-history-chain-meta">
              <span className="bot-work-status-dot" data-status={row.status} aria-hidden="true" />
              {i18n.t(workPanelStatusKey(row))} · {i18n.t('projectAgent.workPanel.attempts', { count: attempts.length })}
              <PeerIcon name="chevronDown" size={12} />
            </span>
          </summary>
          {attempts.map(renderAttempt)}
        </details>
      ))}
      {loading && <p className="bot-work-panel-note" role="status">{i18n.t('resources.loading')}</p>}
      {unavailable && <p className="bot-work-panel-note" role="status">{i18n.t('projectAgent.workPanel.unavailable')}</p>}
      {!matches.length && !loading && !unavailable && <p className="bot-work-panel-note">{i18n.t('projectAgent.workPanel.noHistory')}</p>}
      {onMore && <button type="button" className="bot-work-panel-more" disabled={loading} onClick={onMore}>
        {i18n.t('projectAgent.workPanel.viewAllHistory')}<PeerIcon name="chevronRight" size={12} />
      </button>}
      {renderClassic(normalized)}
    </div>}
  </details>;
}
