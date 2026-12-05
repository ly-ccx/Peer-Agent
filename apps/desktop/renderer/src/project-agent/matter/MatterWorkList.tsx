import { useEffect, useId, useState, type RefObject } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { BotWorkSessionRow } from '../conversation/BotWorkSessionRow';
import { Overlay } from '../../app/components/Overlay';
import { PeerIcon } from '../../ui/icons';
import { workPanelPreviewLimit, type WorkPanelLane, type WorkPanelRow } from '../state/botWorkPanelState';

const lanes = ['needsYou', 'doing', 'closed'] as const;
type WorkListProps = {
  groups: Record<WorkPanelLane, readonly WorkPanelRow[]>;
  loading: boolean;
  active: boolean;
  selectedId: string | null;
  unread: ReadonlySet<string>;
  i18n: I18nRuntime;
  more: Partial<Record<WorkPanelLane, () => void>>;
  onOpen: (row: WorkPanelRow) => void;
};

export function MatterWorkList({ groups, loading, active, selectedId, unread, i18n, more, onOpen }: WorkListProps) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, [active]);
  return <div className="bot-work-panel-matters">{lanes.map(lane => groups[lane].length > 0
    ? <WorkGroup key={lane} lane={lane} rows={groups[lane]} {...{ selectedId, unread, i18n, now, loading, onOpen }} onMore={more[lane]} />
    : null)}</div>;
}

function WorkGroup({ lane, rows, selectedId, unread, i18n, now, loading, onMore, onOpen }: {
  lane: WorkPanelLane;
  rows: readonly WorkPanelRow[];
  now: number;
  onMore?: () => void;
} & Pick<WorkListProps, 'selectedId' | 'unread' | 'i18n' | 'loading' | 'onOpen'>) {
  const [open, setOpen] = useState(true);
  const [expanded, setExpanded] = useState(false);
  const listId = useId();
  const preview = workPanelPreviewLimit(lane);
  const remaining = rows.length - preview;
  const visible = expanded ? rows : rows.slice(0, preview);
  return <section className="bot-work-panel-section" data-group={lane}>
    <button className="bot-work-panel-group-heading" type="button" aria-expanded={open} aria-controls={listId}
      onClick={() => setOpen(value => !value)}>
      <PeerIcon name="chevronDown" size={12} />{i18n.t(`projectAgent.workPanel.${lane}`)}
      <span className="bot-work-panel-group-count">{onMore ? `${rows.length}+` : rows.length}</span>
    </button>
    <div id={listId} hidden={!open} className="bot-work-panel-rows">
      {visible.map(row => <BotWorkSessionRow key={row.id} row={row} now={now} i18n={i18n}
        selected={row.id === selectedId} unread={unread.has(row.id)} onOpen={onOpen} />)}
      {remaining > 0 ? <button className="bot-work-panel-more" type="button" aria-expanded={expanded}
        onClick={() => setExpanded(value => !value)}>
        {i18n.t(expanded ? 'projectAgent.workPanel.showLess' : 'projectAgent.workPanel.deliveryMore', { count: remaining })}
      </button> : null}
      {onMore && (expanded || remaining <= 0) ? <button className="bot-work-panel-more" type="button" disabled={loading}
        onClick={() => { setExpanded(true); onMore(); }}>{i18n.t('projectAgent.workPanel.loadMore')}</button> : null}
    </div>
  </section>;
}


export function WorkHistory({ i18n, rows, loading, unavailable, restoreFocusRef, onMore, onChoose, onClose }: {
  i18n: I18nRuntime;
  rows: readonly WorkPanelRow[];
  loading: boolean;
  unavailable: boolean;
  restoreFocusRef: RefObject<HTMLButtonElement | null>;
  onMore?: () => void;
  onChoose: (row: WorkPanelRow) => void;
  onClose: () => void;
}) {
  const [query, setQuery] = useState('');
  const normalized = query.trim().toLocaleLowerCase();
  const matches = rows.filter(row => row.title.toLocaleLowerCase().includes(normalized)
    || (row.target.kind === 'matter' && `#${row.target.matter.number}` === normalized));
  const history = i18n.t('projectAgent.workPanel.history');
  const search = i18n.t('projectAgent.workPanel.historySearch');
  return <Overlay ariaLabel={history} panelClassName="bot-sheet bot-work-history" {...{ onClose, restoreFocusRef }}>
    {({ requestClose }) => <>
      <div className="bot-sheet-head"><h2>{history}</h2>
        <button type="button" className="pa-overlay-close" aria-label={i18n.t('projectAgent.drawer.close')} onClick={requestClose}>
          <PeerIcon name="close" size={16} />
        </button>
      </div>
      <input className="ui-input" type="search" aria-label={search} placeholder={search} value={query} onChange={event => setQuery(event.target.value)} />
      <div className="bot-work-panel-rows">
        {matches.map(row => <BotWorkSessionRow key={row.id} row={row} now={Date.now()} i18n={i18n}
          onOpen={() => { onChoose(row); requestClose(); }} />)}
        {loading ? <p className="bot-work-panel-note" role="status">{i18n.t('resources.loading')}</p> : null}
        {unavailable ? <p className="bot-work-panel-note" role="status">{i18n.t('projectAgent.workPanel.unavailable')}</p> : null}
        {!matches.length && !loading && !unavailable ? <p className="bot-work-panel-note">{i18n.t('projectAgent.workPanel.empty')}</p> : null}
        {onMore ? <button type="button" className="bot-work-panel-more" disabled={loading} onClick={onMore}>
          {i18n.t('projectAgent.workPanel.loadMore')}</button> : null}
      </div>
    </>}
  </Overlay>;
}
