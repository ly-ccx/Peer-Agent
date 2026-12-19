import { subscribeVisibleClock } from '../../app/state/visibleClock';
import { CopyButton } from '../../ui/CopyButton';
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { ProjectAgentToolPreview } from '@peer-agent/protocol';
import { Overlay } from '../../app/components/Overlay';
import { ChoiceStrip } from '../../ui/forms/ChoiceStrip';
import { PeerIcon } from '../../ui/icons';
import { toolPreviewText } from '../drawer/agentProcess';
import type { ConversationDisplayRow } from '../state/botConversationState';
import { isActivityRunning } from '../state/botActivityState';
import { acpDenialPresentation } from '../state/recoveryPresentation';
import { replyActivityLabel } from '../state/replyActivityLabel';
import { stitchReplyTraces, type ReplyTraceMark } from '../state/continuousReplyTrace';
import { formatContextUsage, traceDuration, traceFilterState, traceHasOffsets, traceOffset, traceRows, visibleTraceSteps, type ReplyTrace, type TraceFilter, type TraceRow, type TraceStep } from '../state/replyTraceState';
import '../styles/bot-process.css';
import '../styles/bot-reply-trace.css';

export interface ProcessDisclosure {
  readonly open: Readonly<Record<string, boolean>>;
  readonly toggle: (key: string, open: boolean) => void;
}

const FILTER_LABEL_KEYS = {
  all: 'projectAgent.trace.all',
  failure: 'projectAgent.trace.failed',
  command: 'projectAgent.trace.commands',
  thought: 'projectAgent.trace.thoughts',
} as const;

export function useTraceClock(running: boolean) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!running) return;
    return subscribeVisibleClock(now => {
      setNow(now);
      return 1_000;
    });
  }, [running]);
  return now;
}

export function BotProcess({ row, segments, earlier = false, onLoadEarlier, botName, workspacePath, i18n, disclosure }: {
  readonly row: Exclude<ConversationDisplayRow, { type: 'separator' }>;
  readonly segments?: readonly Exclude<ConversationDisplayRow, { type: 'separator' }>[];
  readonly earlier?: boolean;
  readonly onLoadEarlier?: () => void;
  readonly botName: string;
  readonly workspacePath?: string;
  readonly i18n: I18nRuntime;
  readonly disclosure: ProcessDisclosure;
}) {
  const source = segments?.length ? segments : [row];
  const running = source.some(item => isActivityRunning(item.activity ?? null));
  const now = useTraceClock(running);
  const stitched = useMemo(() => stitchReplyTraces(source, now, workspacePath), [source, now, workspacePath]);
  const trace = stitched.trace;
  const hasProcess = running || trace.steps.length > 0 || Boolean(trace.phase) || trace.total !== undefined || Boolean(trace.contextUsage);
  const [wide, setWide] = useState(false);
  const [filter, setFilter] = useState<TraceFilter>('all');
  const [query, setQuery] = useState('');
  const trigger = useRef<HTMLButtonElement>(null);
  const status = running ? replyActivityLabel(row.activity, i18n) ?? i18n.t('projectAgent.trace.running')
    : trace.phase === 'stopped' ? i18n.t('projectAgent.process.stopped')
      : trace.phase === 'error' || trace.steps.some(step => step.failed) ? i18n.t('projectAgent.trace.issues')
        : i18n.t('projectAgent.process.done');
  const panel = { trace, marks: stitched.marks, earlier, onLoadEarlier, botName, running, status, i18n, disclosure, filter, setFilter, query, setQuery };
  if (!hasProcess) return <section className="bot-trace-card bot-trace-overview-card"><TraceHeader {...panel} /></section>;
  return <>
    <TracePanel {...panel} onExpand={() => setWide(true)} expandRef={trigger} />
    {wide ? <Overlay ariaLabel={i18n.t('projectAgent.trace.wideTitle')} panelClassName="bot-trace-dialog" backdropClassName="bot-trace-backdrop"
      restoreFocusRef={trigger} onClose={() => setWide(false)}>
      {({ requestClose }) => <TracePanel {...panel} wide onClose={requestClose} />}
    </Overlay> : null}
  </>;
}

interface TraceControls {
  readonly trace: ReplyTrace;
  readonly marks?: readonly ReplyTraceMark[];
  readonly earlier?: boolean;
  readonly onLoadEarlier?: () => void;
  readonly botName: string;
  readonly running: boolean;
  readonly status: string;
  readonly i18n: I18nRuntime;
  readonly disclosure: ProcessDisclosure;
  readonly filter: TraceFilter;
  readonly setFilter: (filter: TraceFilter) => void;
  readonly query: string;
  readonly setQuery: (query: string) => void;
  readonly wide?: boolean;
  readonly onExpand?: () => void;
  readonly expandRef?: RefObject<HTMLButtonElement | null>;
  readonly onClose?: () => void;
}

function TraceHeader({ trace, botName, running, status, i18n, wide, onExpand, expandRef, onClose }: TraceControls) {
  const contextLabel = trace.contextUsage
    ? i18n.t('projectAgent.trace.contextUsage', { usage: formatContextUsage(trace.contextUsage) })
    : '';
  const meta = [
    trace.toolCount ? i18n.t('projectAgent.trace.steps', { count: trace.toolCount }) : '',
    trace.total !== undefined ? traceDuration(trace.total) : '',
    contextLabel,
  ].filter(Boolean).join(' · ');
  const issue = trace.phase === 'error' || trace.phase === 'stopped' || trace.steps.some(step => step.failed);
  const Tag = wide ? 'header' : 'div';
  return <Tag className={wide ? 'bot-trace-header' : 'bot-trace-card-head'}>
    <div className="bot-trace-heading">
      <span className="bot-trace-status" data-state={issue ? 'issue' : running ? 'running' : 'done'} title={status}>
        <TracePulse active={running} /><span>{status}</span>
      </span>
      {wide ? <h2 title={botName}>{botName}</h2> : <strong title={botName}>{botName}</strong>}
      {meta ? <span className="bot-trace-heading-meta"> · {meta}</span> : null}
    </div>
    {onExpand ? <button ref={expandRef} type="button" className="bot-trace-expand" title={i18n.t('projectAgent.trace.expand')}
      aria-label={i18n.t('projectAgent.trace.expand')} aria-haspopup="dialog" onClick={onExpand}>
      <PeerIcon name="maximize" size={13} />{i18n.t('projectAgent.trace.wide')}
    </button> : null}
    {onClose ? <button type="button" className="bot-trace-close" aria-label={i18n.t('projectAgent.trace.closeWide')}
      onClick={onClose}><PeerIcon name="close" size={15} /></button> : null}
  </Tag>;
}

export function TracePulse({ active }: { readonly active: boolean }) {
  return <PeerIcon name="statusDot" size={8} className="bot-trace-dot" data-active={active} />;
}

function TracePartRule({ mark, i18n }: { readonly mark: ReplyTraceMark; readonly i18n: I18nRuntime }) {
  const key = mark.reason === 'yielded' ? 'projectAgent.trace.partYielded'
    : mark.reason === 'retry' ? 'projectAgent.trace.partRetry' : 'projectAgent.trace.partContinued';
  const meta = [mark.steps ? i18n.t('projectAgent.trace.steps', { count: mark.steps }) : '',
    mark.durationMs !== undefined ? traceDuration(mark.durationMs) : ''].filter(Boolean).join(' · ');
  return <div className="bot-trace-part" data-trace-part={mark.segment}>
    <span>{i18n.t(key, { n: mark.segment })}{meta ? <small>{meta}</small> : null}</span>
  </div>;
}

function tracePartMark(row: TraceRow, marks: readonly ReplyTraceMark[], shown: Set<number>, i18n: I18nRuntime): ReactNode {
  const segment = row.kind === 'burst' ? row.steps[0]?.segment : row.segment;
  if (segment === undefined) return null;
  const mark = marks.find(item => item.segment === segment + 1);
  if (!mark || shown.has(mark.segment)) return null;
  shown.add(mark.segment);
  return <TracePartRule key={`part:${mark.segment}`} mark={mark} i18n={i18n} />;
}

function TracePanel(props: TraceControls) {
  const { trace, marks = [], earlier, onLoadEarlier, i18n, filter, setFilter, query, setQuery, wide, disclosure } = props;
  const [full, setFull] = useState(Boolean(wide));
  const [selected, select] = useState<{ readonly id: string } | null>(null);
  const stream = useRef<HTMLDivElement>(null);
  const { total: totalVisibleSteps, options: filterOptions, effectiveFilter } = traceFilterState(trace.steps, filter);
  const visible = visibleTraceSteps(trace.steps, effectiveFilter, query, selected?.id ?? null);
  const rows = traceRows(visible, !full && effectiveFilter === 'all' && !query.trim());
  const selectStep = (id: string) => {
    setFilter('all');
    setQuery('');
    setFull(true);
    select({ id });
  };
  useLayoutEffect(() => {
    if (!selected) return;
    const step = stream.current?.querySelector<HTMLElement>(`[data-trace-key="${CSS.escape(selected.id)}"]`);
    step?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    step?.querySelector('summary')?.focus({ preventScroll: true });
  }, [selected]);
  const showWaterfall = trace.total !== undefined || trace.modelTime !== undefined || trace.toolTime !== undefined;
  const hasOffsets = traceHasOffsets(rows.flatMap(row => row.kind === 'burst' ? [...row.steps] : [row]), trace.started);
  const facts = filterOptions.length ? <div className="bot-trace-facts" role="group" aria-label={i18n.t('projectAgent.trace.facts')}>
    {filterOptions.map(option => <button type="button" key={option.filter}
      data-filter={option.filter} aria-pressed={option.filter === effectiveFilter}
      onClick={() => { select(null); setFilter(option.filter); }}>{i18n.t(FILTER_LABEL_KEYS[option.filter], { count: option.count })}</button>)}
  </div> : null;
  return <section className="bot-turn-process bot-trace-panel" aria-label={i18n.t('projectAgent.process.heading')}>
    {wide ? <TraceHeader {...props} /> : null}
    <div className="bot-trace-body" ref={stream}>
      {earlier && onLoadEarlier ? <button type="button" className="bot-trace-earlier" onClick={onLoadEarlier}>{i18n.t('projectAgent.trace.loadEarlier')}</button> : null}
      {!wide || showWaterfall || facts ? <section className="bot-trace-card bot-trace-overview-card">
        {wide ? null : <TraceHeader {...props} />}
        <TraceWaterfall trace={trace} i18n={i18n} selected={selected?.id} onSelect={selectStep} />
        {facts}
      </section> : null}
      <section className="bot-trace-card bot-trace-steps-card">
      {totalVisibleSteps >= 4 || query ? <div className="bot-trace-toolbar">
        <label className="bot-trace-search">
          <PeerIcon name="search" size={13} />
          <input type="search" value={query} aria-label={i18n.t('projectAgent.trace.search')} placeholder={i18n.t('projectAgent.trace.search')}
            onChange={event => { select(null); setQuery(event.target.value); }} />
        </label>
        <ChoiceStrip kind="radio" className="bot-trace-modes" itemClassName="bot-trace-mode" label={i18n.t('projectAgent.trace.view')}
          value={full ? 'full' : 'summary'} onChange={value => { if (value === 'summary') select(null); setFull(value === 'full'); }}
          options={[
            { value: 'summary', label: i18n.t('projectAgent.trace.summary') },
            { value: 'full', label: i18n.t('projectAgent.trace.full') },
          ]} />
      </div> : null}
      {rows.length ? <div className="bot-trace-stream" data-has-offsets={String(hasOffsets)}>{(() => {
        const shown = new Set<number>();
        const nodes = rows.flatMap(row => {
          const mark = tracePartMark(row, marks, shown, i18n);
          const body = row.kind === 'burst'
            ? <details key={row.id} className="bot-trace-burst" open={disclosure.open[row.id] ?? false}
              onToggle={event => { if (event.target === event.currentTarget) disclosure.toggle(row.id, event.currentTarget.open); }}>
              <summary className="bot-trace-row">
                {hasOffsets ? <span className="bot-trace-offset">{traceOffset(trace.started, row.steps[0].started)}</span> : null}
                <PeerIcon name="chevronDown" size={13} />
                <span className="bot-trace-burst-label">{i18n.t('projectAgent.trace.burst', { count: row.steps.length })}</span>
                <span className="bot-trace-duration">{row.steps.every(step => step.duration !== undefined)
                  ? traceDuration(row.steps.reduce((sum, step) => sum + (step.duration ?? 0), 0), true) : null}</span>
              </summary>
              {row.steps.map(step => <TraceRow key={step.id} step={step} trace={trace} disclosure={disclosure} i18n={i18n} hasOffsets={hasOffsets} />)}
            </details>
            : <TraceRow key={row.id} step={row} trace={trace} disclosure={disclosure} i18n={i18n} picked={row.id === selected?.id} hasOffsets={hasOffsets} />;
          return mark ? [mark, body] : [body];
        });
        const rest = marks.filter(mark => !shown.has(mark.segment)).map(mark => <TracePartRule key={`part:${mark.segment}`} mark={mark} i18n={i18n} />);
        return [...nodes, ...rest];
      })()}</div>
        : <p className="bot-trace-note">{i18n.t(effectiveFilter !== 'all' || query ? 'projectAgent.trace.empty'
          : props.running ? 'projectAgent.process.awaitingContent' : 'projectAgent.trace.noSteps')}</p>}
      </section>
    </div>
  </section>;
}

function TraceWaterfall({ trace, i18n, selected, onSelect }: { readonly trace: ReplyTrace; readonly i18n: I18nRuntime;
  readonly selected?: string; readonly onSelect: (id: string) => void }) {
  const total = trace.total;
  if (total === undefined && trace.modelTime === undefined && trace.toolTime === undefined) return null;
  const start = trace.started;
  const canPosition = start !== undefined && total !== undefined && total > 0;
  const lanes = [
    { kind: 'model', label: i18n.t('projectAgent.trace.model'), time: trace.modelTime, steps: trace.steps.filter(step => step.kind !== 'tool') },
    { kind: 'tool', label: i18n.t('projectAgent.trace.tool'), time: trace.toolTime, steps: trace.steps.filter(step => step.kind === 'tool') },
  ] as const;
  const unknown = i18n.t('projectAgent.trace.unmeasured');
  return <div className="bot-trace-waterfall" aria-label={i18n.t('projectAgent.trace.timing')}>
    {canPosition ? <div className="bot-trace-axis"><span>0s</span><span>{traceDuration(total / 2)}</span><span>{traceDuration(total)}</span></div> : null}
    {lanes.map(lane => <div className="bot-trace-lane" key={lane.kind}>
      <span className="bot-trace-lane-label">{lane.label}<span>{lane.time === undefined ? unknown : traceDuration(lane.time, true)}</span></span>
      <div className="bot-trace-track">{canPosition ? lane.steps.map((step, index) => {
        if (step.started === undefined || step.ended === undefined || step.ended < start || step.started > start + total) return null;
        const left = Math.max(0, (step.started - start) / total * 100);
        const right = Math.min(100, (step.ended - start) / total * 100);
        const caption = [step.kind === 'tool' ? step.name : lane.label, step.details?.errorCode ?? step.details?.commandPreview
          ?? step.details?.targetSummary ?? step.text, step.duration === undefined ? '' : traceDuration(step.duration, true)].filter(Boolean).join(' · ');
        return <button key={step.id} type="button" title={caption} aria-label={caption} aria-pressed={selected === step.id}
          data-lane={lane.kind} data-alternate={index % 2 === 1} data-failed={Boolean(step.failed)}
          data-in-progress={step.inProgress} data-timing-source={step.timingSource}
          className="bot-trace-segment" style={{
            left: step.timingSource === 'engine_events' ? `${left}%` : `min(${left}%, calc(100% - 4px))`,
            width: `${Math.max(0, right - left)}%`,
          }}
          onClick={() => onSelect(step.id)} />;
      }) : null}</div>
    </div>)}
    <p className="bot-trace-insight">{trace.hasEngineEventTiming ? i18n.t('projectAgent.trace.engineEventTiming')
      : total && trace.modelTime !== undefined && trace.modelTime <= total
      ? i18n.t('projectAgent.trace.insight', { percent: Math.round(trace.modelTime / total * 100),
        model: traceDuration(trace.modelTime, trace.modelTime < 1_000) })
      : i18n.t(canPosition ? 'projectAgent.trace.modelUnknown' : 'projectAgent.trace.partialTiming')}
      {trace.failures ? <> {trace.hasEngineEventTiming ? '· ' : ''}<span>{i18n.t('projectAgent.trace.failed', { count: trace.failures })}</span></> : null}
    </p>
  </div>;
}

function TraceRow({ step, trace, disclosure, i18n, picked, hasOffsets }: { readonly step: TraceStep; readonly trace: ReplyTrace;
  readonly disclosure: ProcessDisclosure; readonly i18n: I18nRuntime; readonly picked?: boolean; readonly hasOffsets: boolean }) {
  const tool = step.kind === 'tool';
  const display = step.details;
  const denial = step.denial ? acpDenialPresentation(step.denial, i18n) : undefined;
  const text = denial ? denial.target : display?.commandPreview || display?.targetSummary || step.text;
  const action = display?.verb === 'mcp' ? step.name.replace(/^mcp__/, '').replace('__', '/')
    : display?.verb === 'browser' ? step.name.replace(/^browser_/, '') : display?.verb === 'matter' ? step.name : '';
  const target = [action, text].filter(Boolean).join(' ');
  const failure = step.failed ? denial?.reason || display?.errorCode || display?.errorSummary || i18n.t(
    step.status ? `projectAgent.process.${step.status}` : 'projectAgent.process.failed') : undefined;
  const icon = step.failed ? 'warning' : !tool ? 'brain' : display?.verb === 'browser' ? 'globe'
    : ['read', 'write', 'edit', 'grep', 'glob'].includes(display?.verb ?? '') ? 'fileText' : 'terminal';
  const title = tool ? [step.name, text, failure].filter(Boolean).join(' · ') : text || i18n.t('projectAgent.trace.modelRequest');
  return <details className="bot-trace-step bot-tool-step" data-trace-key={step.id} data-kind={step.kind}
    data-highlighted={Boolean(picked)} data-failed={Boolean(step.failed)} data-denied={Boolean(denial)} open={disclosure.open[step.id] ?? false}
    onToggle={event => { if (event.target === event.currentTarget) disclosure.toggle(step.id, event.currentTarget.open); }}>
    <summary className="bot-trace-row" title={title}>
      {hasOffsets ? <span className="bot-trace-offset">{traceOffset(trace.started, step.started)}</span> : null}
      <span className="bot-trace-icon"><PeerIcon name={icon} size={13} /></span>
      <span className="bot-trace-line">
        {tool ? <>
          <code className="bot-trace-verb">{display?.verb ?? step.name}</code>
          {target ? <code className="bot-trace-target">{target}</code> : null}
        </> : <span className="bot-trace-thought">{title}</span>}
        {failure ? <code className="bot-trace-error" title={failure}>{failure}</code>
          : display?.matchCount !== undefined ? <span className="bot-trace-match">{i18n.t('projectAgent.trace.matches', { count: display.matchCount })}</span> : null}
      </span>
      <span className="bot-trace-duration">{step.duration === undefined ? null : traceDuration(step.duration, true)}</span>
    </summary>
    <div className="bot-trace-step-detail">
      {tool ? <>
        <code className="bot-trace-tool-name">{step.name}</code>
        {text ? <pre>{text}</pre> : null}
        {failure ? <TracePreview i18n={i18n} label={i18n.t('projectAgent.trace.error')}
          text={[display?.errorCode || failure, display?.errorSummary].filter((value, index, all) => value && all.indexOf(value) === index).join('\n')} error /> : null}
        <TracePreview i18n={i18n} label={i18n.t('projectAgent.process.parameters')} preview={step.input} />
        <TracePreview i18n={i18n} label={i18n.t('projectAgent.process.output')} preview={step.output} />
      </> : <pre>{title}</pre>}
    </div>
  </details>;
}

function TracePreview({ label, preview, text, i18n, error }: { readonly label: string; readonly preview?: ProjectAgentToolPreview;
  readonly text?: string; readonly i18n: I18nRuntime; readonly error?: boolean }) {
  const content = text ?? toolPreviewText(preview, {
    empty: i18n.t('projectAgent.process.noOutput'), limit: i18n.t('projectAgent.process.previewLimit'),
  });
  if (!content) return null;
  return <div className="bot-trace-preview" data-error={Boolean(error)}>
    <div>
      <span>{[label, preview?.redacted ? i18n.t('projectAgent.process.redacted') : '', preview?.truncated ? i18n.t('projectAgent.process.truncated') : ''].filter(Boolean).join(' · ')}</span>
      <CopyButton text={content} zh={i18n.locale.startsWith('zh')} label={i18n.t('projectAgent.chat.copyContent')} />
    </div>
    <pre tabIndex={0}>{content}</pre>
  </div>;
}
