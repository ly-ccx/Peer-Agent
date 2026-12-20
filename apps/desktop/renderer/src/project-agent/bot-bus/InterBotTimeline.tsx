import { useCallback, useEffect, useRef, useState } from 'react';
import type { I18nRuntime, TranslationKey } from '@peer-agent/i18n';
import type { BotBusDelivery, BotBusEvent, BotBusMessage } from '@peer-agent/protocol';
import { MotionDetails } from '../../app/components/MotionDetails';
import { botBusApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import { busRequest } from './botBusState';
import { botName, busError, type BotNames } from './presentation';
import { useBotBusState, useBusRefresh, useBusTraceSignal } from './useBotBusState';
import '../styles/bot-bus.css';

const FILTERS = ['all', 'leases', 'mail', 'rejected'] as const;
type Filter = (typeof FILTERS)[number];
const REJECTED = new Set(['BUS_LOOP_DETECTED', 'BUS_RATE_LIMITED', 'recipient_unavailable', 'dead_letter',
  'expired', 'mute_changed', 'drain_timed_out', 'reply_timeout']);

function eventFilter(kind: string): Filter {
  if (REJECTED.has(kind) || kind.startsWith('BUS_')) return 'rejected';
  if (kind.startsWith('lease_') || kind.startsWith('host.lease.')) return 'leases';
  return 'mail';
}

function translatedFact(i18n: I18nRuntime, key: string, value: string) {
  const translation = `projectAgent.bus.${key}.${value}` as TranslationKey;
  const label = i18n.t(translation);
  return label === translation ? value : label;
}

type Detail = { readonly message: BotBusMessage | null } | { readonly delivery: BotBusDelivery };
function EventDetail({ event, i18n, names }: { readonly event: BotBusEvent; readonly i18n: I18nRuntime; readonly names: BotNames }) {
  const [detail, setDetail] = useState<Detail>();
  const [failure, setFailure] = useState<string>();
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    let live = true;
    setFailure(undefined);
    const read = async () => {
      if (event.subjectType === 'message') {
        const result = await busRequest(() => botBusApi.message({ messageId: event.subject }));
        if (!live) return;
        if (result.ok) setDetail({ message: result.record }); else setFailure(result.code);
      } else {
        const result = await busRequest(() => botBusApi.delivery({ deliveryId: event.subject }));
        if (!live) return;
        if (result.ok) setDetail({ delivery: result }); else setFailure(result.code);
      }
    };
    void read();
    return () => { live = false; };
  }, [event, retry]);

  if (failure) return <p role="status" className="bot-bus-status">{busError(failure, i18n)}{' '}
    <button type="button" className="bot-bus-action" onClick={() => setRetry(retry + 1)}>{i18n.t('projectAgent.bus.retry')}</button>
  </p>;
  if (!detail) return <p role="status" className="bot-bus-meta">{i18n.t('projectAgent.bus.loading')}</p>;
  const delivery = 'delivery' in detail ? detail.delivery : undefined;
  const message = 'message' in detail ? detail.message : undefined;
  if (!delivery && !message) return <p className="bot-bus-meta">{i18n.t('projectAgent.bus.noDetail')}</p>;
  const content = delivery?.envelope ?? message?.request ?? message;
  const sender = delivery?.envelope.verifiedSender.botId ?? message?.issuerBotId ?? event.bot;
  const recipient = content?.recipientBotId;
  const correlation = delivery?.envelope.correlationId ?? message?.correlationId;
  return <div className="bot-bus-event-detail">
    {content?.title && <strong>{content.title}</strong>}
    {content?.summary && <p>{content.summary}</p>}
    <dl>
      <dt>{i18n.t('projectAgent.bus.sender')}</dt><dd>{names.get(sender) ?? delivery?.envelope.verifiedSender.displayName ?? botName(sender, names)}</dd>
      {recipient && <><dt>{i18n.t('projectAgent.bus.recipient')}</dt><dd>{botName(recipient, names)}</dd></>}
      {correlation && <><dt>{i18n.t('projectAgent.bus.correlation')}</dt><dd className="bot-bus-time">{correlation.slice(-8)}</dd></>}
      {delivery && <><dt>{i18n.t('projectAgent.bus.deliveryState')}</dt><dd>{translatedFact(i18n, 'delivery', delivery.state)}</dd></>}
      {delivery?.approvals?.length ? <>
        <dt>{i18n.t('projectAgent.bus.approvals')}</dt>
        <dd><ul>{delivery.approvals.map(item => <li key={item.approvalId}>
          {item.capabilityId} · {item.state} · {item.approvalId}
        </li>)}</ul></dd>
      </> : null}
    </dl>
    {delivery?.receipt?.summary && <p>{delivery.receipt.summary}</p>}
  </div>;
}

export function InterBotTimeline({ i18n, names, reveal, onRevealed, visible }: {
  readonly i18n: I18nRuntime;
  readonly names: BotNames;
  readonly reveal: number;
  readonly onRevealed?: () => void;
  readonly visible: boolean;
}) {
  const { snapshot, error: snapshotError, reload } = useBotBusState();
  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState<Filter>('all');
  const [rows, setRows] = useState<readonly BotBusEvent[]>([]);
  const [cursor, setCursor] = useState(0);
  const [hasMore, setHasMore] = useState(false);
  const [loading, setLoading] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const [detail, setDetail] = useState<number | null>(null);
  const summary = useRef<HTMLElement>(null);
  const disclosure = useRef<HTMLDetailsElement>(null);
  const requested = useRef(0);
  const cursorRef = useRef(0);
  const loadingRef = useRef(false);
  const queued = useRef(false);
  const change = useBusTraceSignal(open && visible);
  useEffect(() => {
    if (!visible || !reveal) return;
    if (disclosure.current) {
      disclosure.current.open = true;
      setOpen(true);
      summary.current?.focus();
      onRevealed?.();
    }
  }, [reveal, visible, onRevealed]);

  const load = useCallback(() => {
    if (document.visibilityState === 'hidden') return;
    if (loadingRef.current) { queued.current = true; return; }
    loadingRef.current = true;
    setLoading(true);
    setFailure(null);
    const request = ++requested.current;
    const after = cursorRef.current;
    void busRequest(() => botBusApi.trace({ after, limit: 30 })).then(result => {
      if (requested.current !== request) return;
      if (result.ok) {
        cursorRef.current = result.seq;
        setCursor(result.seq);
        setRows(current => [...current, ...result.events]);
        setHasMore(result.events.length === 30);
      } else {
        setFailure(result.code);
      }
      setLoading(false);
      loadingRef.current = false;
      if (queued.current) {
        queued.current = false;
        if (result.ok && result.events.length < 30) load();
      }
    });
  }, []);
  useEffect(() => {
    if (!open || !visible) {
      requested.current++;
      loadingRef.current = false;
      queued.current = false;
      setLoading(false);
      return;
    }
    load();
  }, [open, visible, load]);
  useEffect(() => {
    if (open && visible && change && !hasMore) load();
  }, [change, open, visible, hasMore, load]);
  useBusRefresh(open && visible, load);

  const filtered = rows.filter(row => filter === 'all' || eventFilter(row.kind) === filter
    || (filter === 'leases' && row.kind === 'drain_timed_out'));
  const error = failure ?? snapshotError;
  const time = new Intl.DateTimeFormat(i18n.locale, { hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' });
  return <MotionDetails ref={disclosure} className="bot-bus-timeline-disclosure"
    onToggle={event => { if (event.target === event.currentTarget) setOpen(event.currentTarget.open); }}>
    <summary ref={summary}>
      <strong>{i18n.t('projectAgent.bus.timeline')}</strong>
      <span className="bot-bus-meta">{snapshot?.mutes.includes('*') ? i18n.t('projectAgent.bus.muted') : rows.length || null}</span>
      <PeerIcon name="chevronDown" size={14} />
    </summary>
    <div className="bot-bus-timeline">
      <div className="bot-bus-trace-toolbar">
        <div className="bot-bus-filters" role="group" aria-label={i18n.t('projectAgent.bus.timeline')}>
          {FILTERS.map(value => <button type="button" key={value} className="bot-bus-filter" aria-pressed={value === filter}
            onClick={() => setFilter(value)}>{i18n.t(`projectAgent.bus.filter.${value}`)}</button>)}
        </div>
        <button type="button" className="bot-bus-action" disabled={loading}
          onClick={async () => { if (snapshotError) await reload(); load(); }}>
          {i18n.t(hasMore ? 'projectAgent.bus.more' : 'hostLease.refresh')}
        </button>
      </div>
      {error && <p className="bot-bus-status" role="status">{busError(error, i18n)}</p>}
      {!filtered.length && !loading && !error && <p className="bot-bus-status">{i18n.t('projectAgent.bus.empty')}</p>}
      {filtered.map(row => {
        const canInspect = Boolean(row.subjectType);
        const label = translatedFact(i18n, 'event', row.kind);
        const display = <div className="bot-bus-event-line">
          <span className="bot-bus-event-kind" data-danger={REJECTED.has(row.kind) || row.kind.startsWith('BUS_')}>
            {label}
          </span>
          <span>{row.bot === '*' ? i18n.t('projectAgent.bus.allBots') : botName(row.bot, names)}</span>
          <time className="bot-bus-time" dateTime={new Date(row.at).toISOString()}>{time.format(row.at)}</time>
        </div>;
        return <article className="bot-bus-trace-row" key={row.seq}>
          {canInspect ? <button type="button" className="bot-bus-event-trigger" aria-expanded={detail === row.seq}
            onClick={() => setDetail(detail === row.seq ? null : row.seq)}>
            {display}<span className="bot-bus-meta">{row.title ?? row.subject}</span>
          </button> : <>{display}<p className="bot-bus-meta">{row.title ?? row.subject}</p></>}
          {detail === row.seq && open && visible && <EventDetail event={row} i18n={i18n} names={names} />}
        </article>;
      })}
      {!error && <footer className="bot-bus-trace-footer">
        {loading ? <span role="status">{i18n.t('projectAgent.bus.loading')}</span>
          : hasMore ? <button type="button" className="bot-bus-action" onClick={load}>{i18n.t('projectAgent.bus.more')}</button>
            : <span>{i18n.t('projectAgent.bus.cursor', { seq: cursor })}</span>}
      </footer>}
    </div>
  </MotionDetails>;
}
