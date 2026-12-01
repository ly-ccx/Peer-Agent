import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { CoordinationExchangeItem, CoordinationLogQuery } from '@peer-agent/protocol';
import { MotionDetails } from '../../app/components/MotionDetails';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import { coordinationDisposition, coordinationText } from './coordinationI18n';
import { mergeCoordinationItems, validCoordinationPage } from './coordinationLogPages';
import { CoordinationReference } from './CoordinationReference';
import './coordination.css';

type LogTarget = CoordinationLogQuery & { readonly limit?: never; readonly beforeCursor?: never };
type CoordinationLogProps = LogTarget & { readonly i18n: I18nRuntime };

interface Timeline {
  readonly items: readonly CoordinationExchangeItem[];
  readonly nextCursor?: string;
  readonly highWatermark: string;
  readonly scopeCursor?: string;
}

const readErrorLabels = {
  coordination_cursor_invalid: 'projectAgent.coordination.cursorInvalid',
  coordination_read_recovering: 'projectAgent.coordination.recovering',
  out_of_scope: 'projectAgent.coordination.outOfScope',
} as const;

export function CoordinationLog(props: CoordinationLogProps) {
  const { workspaceId, sessionId, matterId, followUpEpoch, i18n } = props;
  const target = useMemo<CoordinationLogQuery>(() => sessionId !== undefined
    ? { workspaceId, sessionId, ...(followUpEpoch !== undefined ? { followUpEpoch } : {}) }
    : { workspaceId, matterId: matterId! }, [workspaceId, sessionId, matterId, followUpEpoch]);
  return <ScopedCoordinationLog key={JSON.stringify([workspaceId, sessionId, matterId, followUpEpoch])} target={target} i18n={i18n} />;
}

function ScopedCoordinationLog({ target, i18n }: { readonly target: CoordinationLogQuery; readonly i18n: I18nRuntime }) {
  const contentId = useId();
  const disclosure = useRef<HTMLDetailsElement>(null);
  const trigger = useRef<HTMLElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const entries = useRef<HTMLOListElement>(null);
  const focusWasInside = useRef(false);
  const anchor = useRef<{ row: Element; top: number } | null>(null);
  const requests = useRef({ token: 0, busy: false, refreshQueued: false, timeline: null as Timeline | null });
  const [open, setOpen] = useState(false);
  const [timeline, setTimeline] = useState<Timeline | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [newer, setNewer] = useState(false);
  const { workspaceId } = target;

  function showTimeline(next: Timeline | null) {
    requests.current.timeline = next;
    setTimeline(next);
  }

  function cancelReads() {
    ++requests.current.token;
    requests.current.busy = false;
    requests.current.refreshQueued = false;
    anchor.current = null;
  }

  async function readPage(beforeCursor?: string, limit = 20) {
    const response = await clientApi.projectAgentReadCoordinationLog({
      ...target, limit, ...(beforeCursor !== undefined ? { beforeCursor } : {}),
    }).catch(() => ({ ok: false, code: 'coordination_unavailable' }) as const);
    if ('code' in response) return response;
    return validCoordinationPage(response) ? response : { ok: false, code: 'coordination_unavailable' } as const;
  }

  async function load(mode: 'latest' | 'earlier' | 'reload') {
    const state = requests.current;
    if (!disclosure.current?.open) return;
    if (state.busy) {
      if (mode === 'latest') state.refreshQueued = true;
      return;
    }
    const previous = mode === 'reload' ? null : state.timeline;
    const cursor = mode === 'earlier' ? previous?.nextCursor : undefined;
    if (mode === 'earlier' && !cursor) return;
    const token = ++state.token;
    state.busy = true;
    setBusy(true);
    setError(undefined);
    let result = await readPage(cursor);
    if (token !== state.token) return;
    // Revalidate older cached pages against the Core cursor's visibility and erasure scope.
    if (mode === 'latest' && previous?.scopeCursor && !('code' in result)) {
      const verified = await readPage(previous.scopeCursor, 1);
      if (token !== state.token) return;
      if ('code' in verified) result = verified;
    }
    if ('code' in result) {
      if (Object.hasOwn(readErrorLabels, result.code)) {
        showTimeline(null);
        setNewer(false);
      }
      setError(result.code);
    } else if (previous && mode === 'latest') {
      const first = result.items.at(0), latest = previous.items.at(-1);
      if (result.nextCursor && first && latest && BigInt(first.seq) > BigInt(previous.highWatermark)) {
        setNewer(true);
      } else {
        setNewer(false);
        showTimeline({ ...previous, scopeCursor: previous.scopeCursor ?? result.nextCursor, items: mergeCoordinationItems(previous.items, result.items), highWatermark: result.highWatermark });
      }
    } else {
      const row = mode === 'earlier' ? entries.current?.firstElementChild : null;
      if (row && entries.current) anchor.current = {
        row, top: row.getBoundingClientRect().top - entries.current.getBoundingClientRect().top,
      };
      showTimeline({
        items: mergeCoordinationItems(previous?.items ?? [], result.items),
        nextCursor: result.nextCursor,
        highWatermark: mode === 'earlier' && previous ? previous.highWatermark : result.highWatermark,
        scopeCursor: previous?.scopeCursor ?? result.nextCursor,
      });
      if (mode !== 'earlier') setNewer(false);
    }
    setBusy(false);
    state.busy = false;
    if (state.refreshQueued) {
      state.refreshQueued = false;
      void load('latest');
    }
  }

  useLayoutEffect(() => {
    if (anchor.current && entries.current && anchor.current.row.isConnected) {
      const relativeTop = anchor.current.row.getBoundingClientRect().top - entries.current.getBoundingClientRect().top;
      entries.current.scrollTop += relativeTop - anchor.current.top;
    }
    anchor.current = null;
  }, [timeline]);

  useEffect(() => {
    if (!open) return;
    void load('latest');
    const off = clientApi.onProjectAgentChanged(event => {
      if (event.workspaceIds?.length && !event.workspaceIds.includes(workspaceId)) return;
      if (event.memoryPolicyChanged) {
        cancelReads();
        showTimeline(null);
        setNewer(false);
      }
      void load('latest');
    });
    return () => { off(); cancelReads(); };
  }, [open, target]);

  function returnFocus() {
    if (content.current?.contains(document.activeElement) || (focusWasInside.current && document.activeElement === document.body)) {
      trigger.current?.focus({ preventScroll: true });
    }
    focusWasInside.current = false;
  }

  const firstLoad = !timeline && busy;
  return <MotionDetails ref={disclosure} className="bot-coordination-log" onToggle={event => {
    const expanded = event.currentTarget.open;
    if (!expanded) {
      returnFocus();
      cancelReads();
      showTimeline(null);
      setError(undefined);
      setBusy(false);
      setNewer(false);
    }
    setOpen(expanded);
  }}>
    <summary ref={trigger} aria-controls={contentId}>
      <PeerIcon name="chevronRight" size={12} />
      <span>{coordinationText(i18n, 'projectAgent.coordination.log')}</span>
    </summary>
    <div className="bot-coordination-log-content" ref={content} id={contentId}
      onFocusCapture={() => { focusWasInside.current = true; }}
      onBlurCapture={event => { if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) focusWasInside.current = false; }}
      onKeyDown={event => {
        if (event.key === 'Escape' && !event.nativeEvent.isComposing && disclosure.current?.open) {
          event.stopPropagation();
          returnFocus();
          disclosure.current.open = false;
        }
      }}>
      {firstLoad && <p role="status">{coordinationText(i18n, 'projectAgent.coordination.loading')}</p>}
      {error && <div className="bot-coordination-error" role="alert">
        {coordinationText(i18n, readErrorLabels[error as keyof typeof readErrorLabels] ?? 'projectAgent.coordination.readFailed')}
        <button type="button" className="ui-button" onClick={() => void load('reload')}>
          {coordinationText(i18n, error === 'coordination_cursor_invalid' ? 'projectAgent.coordination.reload' : 'projectAgent.coordination.retry')}
        </button>
      </div>}
      {timeline && timeline.items.length === 0 && <p role="status">{coordinationText(i18n, 'projectAgent.coordination.empty')}</p>}
      {timeline && timeline.items.length > 0 && <>
        {timeline.scopeCursor && <div className="bot-coordination-log-controls">
          <button type="button" className="ui-button" aria-disabled={busy || !timeline.nextCursor}
            onClick={() => void load('earlier')}>
            <PeerIcon name="chevronUp" size={13} />{coordinationText(i18n, timeline.nextCursor
              ? 'projectAgent.coordination.loadEarlier' : 'projectAgent.coordination.startOfLog')}
          </button>
        </div>}
        <ol className="bot-coordination-entries" ref={entries} tabIndex={0} aria-busy={busy}
          aria-label={coordinationText(i18n, 'projectAgent.coordination.log')}>
          {timeline.items.map(item => <LogEntry key={item.seq} item={item} workspaceId={workspaceId} i18n={i18n} />)}
        </ol>
        {newer && <div className="bot-coordination-log-controls">
          <button type="button" className="ui-button" aria-disabled={busy}
            onClick={() => void load('reload')}>{coordinationText(i18n, 'projectAgent.coordination.showLatest')}</button>
        </div>}
      </>}
    </div>
  </MotionDetails>;
}

function LogEntry({ item, workspaceId, i18n }: { readonly item: CoordinationExchangeItem; readonly workspaceId: string; readonly i18n: I18nRuntime }) {
  const time = Date.parse(item.occurredAt);
  const erased = item.erased || item.summary === '[Content erased]';
  const unavailable = item.summary === '[Content unavailable]';
  const visible = !erased && !unavailable;
  const body = erased ? coordinationText(i18n, 'projectAgent.coordination.contentErased')
    : unavailable ? coordinationText(i18n, 'projectAgent.coordination.contentUnavailable') : item.summary;
  return <li data-seq={item.seq} data-kind={item.kind}>
    <div className="bot-coordination-entry-meta">
      <time dateTime={item.occurredAt}>{Number.isFinite(time) ? new Date(time).toLocaleString(i18n.locale, {
        month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit',
      }) : item.occurredAt}</time>
      <span>{coordinationText(i18n, `projectAgent.coordination.${item.actorRole}`)}</span>
      <span className="bot-coordination-badge">{coordinationText(i18n, `projectAgent.coordination.${item.kind}`)}</span>
      {item.disposition && <span className="bot-coordination-disposition">{coordinationDisposition(i18n, item.disposition)}</span>}
    </div>
    <p className="bot-coordination-summary">{body}</p>
    {visible && item.detail && <p className="bot-coordination-detail">{item.detail}</p>}
    {visible && Boolean(item.options?.length) && <ul>
      {item.options?.map(option => <li key={option.id}><strong>{option.label}</strong>{option.summary ? ` · ${option.summary}` : ''}</li>)}
    </ul>}
    {visible && item.artifactRefs?.map(ref => <CoordinationReference key={JSON.stringify(ref)}
      workspaceId={workspaceId} sessionId={item.sessionId} reference={ref} i18n={i18n} />)}
  </li>;
}
