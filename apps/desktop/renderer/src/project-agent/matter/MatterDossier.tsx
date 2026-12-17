import { useEffect, useMemo, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { Matter, MatterActivity, MatterCollaborationEvent, MatterRun } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { MarkdownDocument } from '../../workbench/file-preview/MarkdownDocument';
import { PeerIcon } from '../../ui/icons';
import { isMatterLifecycleState } from '../state/matterDisplayState';
import { MatterEvidence, MatterSettledEvidence, matterEvidenceTask, type OpenMatterEvidence } from './MatterEvidence';
import { MatterTime } from './MatterPrimitives';
import {
  artifactEmptyCopy,
  artifactFailureCopy,
  buildLiveRunProgress,
  diffArtifactPath,
  diffLinePrefix,
  diffLines,
  foldMatterTimelineMilestones,
  foldedStatusUpdatesLabel,
  formatBytes,
  matterDossierVisible,
  matterRevisionVisible,
  mergeMatterEvents,
  openTimelineArtifact,
  parseDiffDocument,
  readMatterArtifact,
  reportReadTarget,
  resolveDossierTab,
  revisionOperationId,
  submitMatterRevision,
  type ArtifactText,
  type DiffFileView,
  type DossierTab,
  type FoldedTimelineEntry,
  type LiveRunProgress,
  type TimelineMessageHint,
} from './collaboration';

function settledTraceRun(found: MatterRun | undefined, target: Record<string, unknown>): MatterRun | undefined {
  if (found?.sessionId) return found;
  if (typeof target.sessionId !== 'string' || !target.sessionId) return undefined;
  return {
    sessionId: target.sessionId,
    followUpEpoch: typeof target.followUpEpoch === 'number' ? target.followUpEpoch : 0,
    role: typeof target.role === 'string' ? target.role : 'worker',
    state: typeof target.state === 'string' ? target.state : 'settled',
    ...(typeof target.planId === 'string' ? { planId: target.planId } : {}),
  };
}

export function MatterDossier({
  workspaceId,
  matter,
  isZh,
  i18n,
  botName,
  dossier,
  diffPath,
  onRefresh,
  hideRevision = false,
  activities = [],
  runs = [],
  messages, replyTarget,
  onRun,
  onEvidence,
  onQuote,
  hasMoreActivities = false,
  onLoadMoreActivities,
  threadError,
  hasPendingMessage = false,
}: {
  workspaceId: string;
  matter: Matter;
  isZh: boolean;
  i18n?: I18nRuntime;
  botName?: string;
  dossier?: DossierTab;
  diffPath?: string;
  onRefresh: () => void;
  hideRevision?: boolean;
  activities?: readonly MatterActivity[];
  runs?: readonly MatterRun[];
  replyTarget?: { id: string };
  messages?: ReadonlyMap<string, TimelineMessageHint>;
  onRun?: (run: MatterRun) => void;
  onEvidence?: OpenMatterEvidence;
  onQuote?: (activity: MatterActivity) => void;
  hasMoreActivities?: boolean;
  onLoadMoreActivities?: () => void;
  threadError?: string | null;
  hasPendingMessage?: boolean;
}) {
  const hasDossier = matterDossierVisible(matter);
  const diffCount = matter.diffSummary?.filesChanged ?? 0;
  const hasSpec = Boolean(matter.specArtifact?.relativePath);
  const hasReport = Boolean(matter.latestReportArtifact?.relativePath);
  const isInPlace = matter.workspaceBinding === 'in_place';
  const isLegacyNoSpec = Boolean(matter.legacyCompat && !hasSpec);
  const showReportTab = !(isLegacyNoSpec && !hasReport);
  const showSpecTab = !isLegacyNoSpec;
  const showDiffTab = !isInPlace && !(isLegacyNoSpec && diffCount === 0 && !matter.latestDiffArtifact);
  const defaultTab: DossierTab = dossier
    ? resolveDossierTab(dossier)
    : isLegacyNoSpec
      ? 'timeline'
      : resolveDossierTab(undefined);
  const [tab, setTab] = useState<DossierTab>(defaultTab);
  const [filePath, setFilePath] = useState(diffPath && !diffPath.endsWith('diff.json') ? diffPath : '');
  const [diffDocument, setDiffDocument] = useState(diffPath?.endsWith('diff.json') ? diffPath : '');
  const [reportPath, setReportPath] = useState<string | undefined>();
  const [events, setEvents] = useState<readonly MatterCollaborationEvent[]>([]);
  const [eventsError, setEventsError] = useState('');
  const seen = useRef(0);
  const matterKey = useRef(matter.matterId);

  useEffect(() => {
    if (diffPath?.endsWith('diff.json')) setDiffDocument(diffPath);
    else if (diffPath) setFilePath(diffPath);
  }, [diffPath]);

  useEffect(() => {
    if (!dossier) return;
    setTab(resolveDossierTab(dossier));
    if (dossier === 'report' || dossier === 'spec') setReportPath(undefined);
  }, [dossier]);

  useEffect(() => {
    if (matterKey.current !== matter.matterId) {
      matterKey.current = matter.matterId;
      seen.current = 0;
      setEvents([]);
      setEventsError('');
      setReportPath(undefined);
      if (!dossier) setTab(defaultTab);
    }
    if (!hasDossier) return;
    let live = true;
    const after = seen.current;
    void clientApi.projectMatter({ method: 'events', workspaceId, matterId: matter.matterId, afterSeq: after, limit: 200 })
      .then(result => {
        if (!live) return;
        if (!result.ok) { setEventsError(result.code); return; }
        setEvents(current => mergeMatterEvents(after === 0 ? [] : current, result.events));
        seen.current = result.latestSeq;
        setEventsError('');
      })
      .catch(() => { if (live) setEventsError('MATTER_UNAVAILABLE'); });
    return () => { live = false; };
  }, [workspaceId, matter.matterId, matter.latestSeq, matter.revision, hasDossier]);

  const activeRunId = 'activeRunId' in matter && typeof matter.activeRunId === 'string' ? matter.activeRunId : undefined;
  const timelineItems = useMemo(
    () => foldMatterTimelineMilestones({
      activeRunId,
      activities,
      events: hasDossier ? events : [],
      isZh,
      botName,
      messages,
    }),
    [activeRunId, activities, events, hasDossier, isZh, botName, messages],
  );

  const lifecycle = isMatterLifecycleState(matter.lifecycleState) ? matter.lifecycleState : undefined;
  const terminal = lifecycle === 'done' || lifecycle === 'cancelled' || matter.status === 'delivered' || matter.status === 'cancelled';

  useEffect(() => {
    if (tab === 'diff' && !showDiffTab) setTab(isLegacyNoSpec || !showReportTab ? 'timeline' : 'report');
    else if (tab === 'spec' && !showSpecTab) setTab('timeline');
    else if (tab === 'report' && !showReportTab) setTab('timeline');
  }, [tab, showDiffTab, showSpecTab, showReportTab, isLegacyNoSpec]);

  const dossierRoot = useRef<HTMLElement>(null);
  const focusedReply = useRef<typeof replyTarget>(undefined);
  const requestedPage = useRef<number | undefined>(undefined);
  useEffect(() => {
    if (!replyTarget || focusedReply.current === replyTarget) return;
    if (hasDossier && tab !== 'timeline') { setTab('timeline'); return; }
    const item = dossierRoot.current?.querySelector<HTMLElement>(`[data-matter-reply="${CSS.escape(replyTarget.id)}"]`);
    if (item) {
      focusedReply.current = replyTarget;
      item.focus({ preventScroll: true });
      item.scrollIntoView({ block: 'center' });
    } else if (hasMoreActivities && requestedPage.current !== activities.length) {
      requestedPage.current = activities.length;
      onLoadMoreActivities?.();
    }
  }, [replyTarget, tab, hasDossier, timelineItems, hasMoreActivities, activities.length, onLoadMoreActivities]);

  function handleOpenArtifact(path: string) {
    const opened = openTimelineArtifact(path);
    setTab(opened.tab);
    setReportPath(opened.reportPath);
    if (opened.diffPath) setDiffDocument(opened.diffPath);
  }

  if (!hasDossier) {
    return <section ref={dossierRoot} className="matter-frost-card matter-dossier matter-dossier-legacy" aria-label={isZh ? '动态' : 'Activity'}>
      <div className="matter-dossier-legacy-head">
        <h3>{isZh ? '动态' : 'Activity'}</h3>
        <span className="matter-fold-summary">{timelineItems.length}</span>
      </div>
      <TimelinePane
        workspaceId={workspaceId}
        matterId={matter.matterId}
        isZh={isZh}
        i18n={i18n}
        entries={timelineItems}
        runs={runs}
        error={eventsError}
        onOpenArtifact={handleOpenArtifact}
        onRun={onRun}
        onEvidence={onEvidence}
        onQuote={onQuote}
        hasMoreActivities={hasMoreActivities}
        onLoadMoreActivities={onLoadMoreActivities}
        threadError={threadError}
        hasPendingMessage={hasPendingMessage}
      />
    </section>;
  }

  return <section ref={dossierRoot} className="matter-frost-card matter-dossier" aria-label={isZh ? '交付材料' : 'Delivery'}>
    <div className="matter-dossier-tabs" role="tablist" aria-label={isZh ? '任务材料' : 'Matter materials'}>
      {showReportTab ? <button type="button" role="tab" aria-selected={tab === 'report'} data-dossier-tab="report"
        onClick={() => { setTab('report'); setReportPath(undefined); }}>
        <span>{isZh ? '报告' : 'Report'}</span>
      </button> : null}
      {showSpecTab ? <button type="button" role="tab" aria-selected={tab === 'spec'} data-dossier-tab="spec"
        onClick={() => { setTab('spec'); setReportPath(undefined); }}>
        <span>{isZh ? '规格' : 'Spec'}</span>
      </button> : null}
      {showDiffTab ? <button type="button" role="tab" aria-selected={tab === 'diff'} data-dossier-tab="diff"
        onClick={() => setTab('diff')}>
        <span>{isZh ? '改动' : 'Changes'}</span>
        <span className="matter-seg-count">{diffCount}</span>
      </button> : null}
      <button type="button" role="tab" aria-selected={tab === 'timeline'} data-dossier-tab="timeline"
        onClick={() => setTab('timeline')}>
        <span>{isZh ? '动态' : 'Activity'}</span>
        <span className="matter-seg-count">{timelineItems.length}</span>
      </button>
    </div>
    {tab === 'report' || tab === 'spec' ? <DocumentPane
      workspaceId={workspaceId}
      matter={matter}
      isZh={isZh}
      kind={tab}
      reportPath={tab === 'report' ? reportPath : undefined}
      hasSpec={hasSpec}
      onOpenSpec={() => { setTab('spec'); setReportPath(undefined); }}
    /> : null}
    {tab === 'diff' ? <DiffPane workspaceId={workspaceId} matter={matter} isZh={isZh} documentPath={diffDocument} selected={filePath} onSelect={setFilePath} /> : null}
    {tab === 'timeline' ? <TimelinePane
      workspaceId={workspaceId}
      matterId={matter.matterId}
      isZh={isZh}
      i18n={i18n}
      entries={timelineItems}
      runs={runs}
      error={eventsError}
      onOpenArtifact={handleOpenArtifact}
      onRun={onRun}
      onEvidence={onEvidence}
      onQuote={onQuote}
      hasMoreActivities={hasMoreActivities}
      onLoadMoreActivities={onLoadMoreActivities}
      threadError={threadError}
      hasPendingMessage={hasPendingMessage}
    /> : null}
    {matterRevisionVisible(matter) && !hideRevision ? <MatterRevisionForm workspaceId={workspaceId} matterId={matter.matterId} revision={matter.revision}
      active={!terminal} isZh={isZh} onAccepted={onRefresh} /> : null}
  </section>;
}

function DocumentPane({ workspaceId, matter, isZh, kind, reportPath, hasSpec, onOpenSpec }: {
  workspaceId: string;
  matter: Matter;
  isZh: boolean;
  kind: 'report' | 'spec';
  reportPath?: string;
  hasSpec: boolean;
  onOpenSpec: () => void;
}) {
  const target = reportReadTarget({
    source: kind,
    reportPath,
    specArtifact: matter.specArtifact,
    latestReportArtifact: matter.latestReportArtifact,
  });
  const path = 'read' in target ? target.read : '';
  const loaded = useArtifact(workspaceId, matter.matterId, path, matter.latestSeq, path.length > 0);
  const notFound = loaded?.error ? artifactFailureCopy(loaded.error, kind, isZh) : null;
  const empty = !path || Boolean(notFound);
  const displayName = path ? (path.split('/').at(-1) || path) : (kind === 'spec' ? 'spec.md' : 'report.md');

  if (empty) {
    return <div className="matter-dossier-pane">
      <div className="matter-doc-empty" role="status">
        <div className="matter-doc-empty-badge" aria-hidden="true">
          <PeerIcon name="fileText" size={15} />
        </div>
        <p className="matter-doc-empty-title">
          {kind === 'report'
            ? (isZh ? '尚未生成交付报告' : 'No delivery report yet')
            : (isZh ? '暂无派单规格' : 'No specification yet')}
        </p>
        <p className="matter-doc-empty-sub">
          {kind === 'report'
            ? (isZh
              ? <>执行完成后将自动呈现 <code>report.md</code> 结论{hasSpec ? '，当前可先查看派单规格。' : '。'}</>
              : <>Once execution finishes, <code>report.md</code> will appear here{hasSpec ? '. You can inspect the spec meanwhile.' : '.'}</>)
            : artifactEmptyCopy('spec', isZh)}
        </p>
        {kind === 'report' && hasSpec ? (
          <button type="button" className="matter-doc-empty-cta" onClick={onOpenSpec}>
            <span>{isZh ? '查看任务规格' : 'View task spec'}</span>
            <PeerIcon name="chevronRight" size={11} />
          </button>
        ) : null}
      </div>
    </div>;
  }

  return <div className="matter-dossier-pane">
    <div className="matter-doc-head">
      <code>{displayName}</code>
      {loaded?.totalBytes ? <span>{formatBytes(loaded.totalBytes)}</span> : null}
    </div>
    <div className="matter-report-doc" data-matter-report-doc>
      {loaded?.error ? <p role="status">{isZh ? '这份材料暂时读不出来。' : 'This document could not be read.'} ({loaded.error})</p>
        : loaded ? <MarkdownDocument isZh={isZh} content={loaded.text} emptyLabel={isZh ? '文档为空。' : 'The document is empty.'}
          copyLabel={isZh ? '复制' : 'Copy'} copiedLabel={isZh ? '已复制' : 'Copied'} /> : null}
    </div>
    {loaded?.truncated ? <button type="button" className="matter-text-button" onClick={() => loaded.more()}>
      {isZh ? '继续加载剩余内容' : 'Load the rest'}
    </button> : null}
  </div>;
}

function DiffPane({ workspaceId, matter, isZh, documentPath, selected, onSelect }: {
  workspaceId: string; matter: Matter; isZh: boolean; documentPath: string; selected: string; onSelect: (path: string) => void;
}) {
  const path = diffArtifactPath({ explicitPath: documentPath, latestDiffArtifact: matter.latestDiffArtifact }) ?? '';
  const loaded = useArtifact(workspaceId, matter.matterId, path, matter.latestSeq, path.length > 0);
  const failure = loaded?.error ? artifactFailureCopy(loaded.error, 'diff', isZh) : null;
  const parsed = loaded?.text ? parseDiffDocument(loaded.text) : null;
  const summary = matter.diffSummary;
  const quiet = summary && summary.diffStatus !== 'ready' && summary.diffStatus !== 'ok';
  const file = parsed?.files.find(item => item.path === selected) ?? parsed?.files[0];

  if (!path || failure || (parsed && parsed.files.length === 0)) {
    return <div className="matter-dossier-pane">
      <div className="matter-doc-empty" role="status">
        <div className="matter-doc-empty-badge" aria-hidden="true">
          <PeerIcon name="gitBranch" size={15} />
        </div>
        <p className="matter-doc-empty-title">{isZh ? '暂无代码改动' : 'No code changes yet'}</p>
        <p className="matter-doc-empty-sub">
          {isZh ? '本次执行未产生可展示的 Git 文件级 diff。' : 'This run produced no file-level Git diff to display.'}
        </p>
      </div>
    </div>;
  }

  return <div className="matter-dossier-pane">
    {quiet ? <p className="matter-diff-note" role="status">{isZh ? '这次没有可展示的代码改动。' : 'This run has no code diff to show.'}</p> : null}
    {parsed?.truncated || summary?.truncated ? <p className="matter-diff-note" role="status">{isZh ? '改动较大，已展示摘要与主要片段。' : 'The change is large. This is the summary and the main excerpts.'}</p> : null}
    <div className="matter-diff-layout">
      <div className="matter-diff-files" role="list">
        {parsed?.files.map(item => <button key={item.path} type="button" role="listitem" aria-current={file?.path === item.path}
          onClick={() => onSelect(item.path)}>
          <span className="matter-diff-mark" data-diff-status={item.status.slice(0, 1)}>{item.status.slice(0, 1)}</span>
          <span className="matter-diff-path">{item.path}</span>
          <span className="matter-diff-stat" data-diff-line="add">{item.insertions === undefined ? '' : `+${item.insertions}`}</span>
          <span className="matter-diff-stat" data-diff-line="del">{item.deletions === undefined ? '' : `-${item.deletions}`}</span>
          <PeerIcon name="chevronRight" size={12} />
        </button>)}
      </div>
      <DiffBody file={file} isZh={isZh} />
    </div>
  </div>;
}

function DiffBody({ file, isZh }: { file?: DiffFileView; isZh: boolean }) {
  if (!file) return null;
  const lines = file.patch ? diffLines(file.patch) : [];
  return <div className="matter-diff-view" data-matter-diff-view>
    <header><code>{file.path}</code></header>
    {lines.length ? <pre>{lines.map((line, index) => <span key={index} data-diff-line={line.kind}>{diffLinePrefix(line.kind)}{line.text}</span>)}</pre>
      : <p className="matter-diff-note">{isZh ? '这份摘要记录了文件状态，没有逐行片段。' : 'This summary records file status without line excerpts.'}</p>}
  </div>;
}

function LiveProgressBanner({ progress, isZh, onRun }: {
  progress: LiveRunProgress;
  isZh: boolean;
  onRun?: (run: MatterRun) => void;
}) {
  const content = <>
    <span className="matter-live-progress-head">
      <span className="matter-live-progress-title">
        <PeerIcon name="loader" size={12} className="motion-spin" />
        <span>{isZh ? '当前执行进展' : 'Live execution progress'}</span>
      </span>
      <span className="matter-live-progress-meta">
        {progress.runtimeLabel ? <span className="matter-live-progress-runtime">{progress.runtimeLabel}</span> : null}
        {onRun ? (
          <span className="matter-live-progress-cta">
            <span>{isZh ? '查看执行' : 'View run'}</span>
            <PeerIcon name="chevronRight" size={12} />
          </span>
        ) : null}
      </span>
    </span>
    <span className="matter-live-progress-body">
      {progress.approval ? (
        <span className="matter-live-progress-event" data-event-kind="approval">
          <PeerIcon name="shieldAlert" size={12} />
          <span>{progress.approval.label}</span>
        </span>
      ) : null}
      {progress.tool ? (
        <span className="matter-live-progress-event" data-event-kind="tool" data-tool-state={progress.tool.state}>
          <PeerIcon name="terminal" size={12} />
          <span>{progress.tool.label}</span>
        </span>
      ) : null}
      {progress.preview ? (
        <span className="matter-live-progress-preview">{progress.preview}</span>
      ) : (!progress.approval && !progress.tool) ? (
        <span className="matter-live-progress-preview">{progress.summary}</span>
      ) : null}
    </span>
  </>;

  if (onRun) {
    return <button
      type="button"
      className="matter-live-progress is-interactive"
      data-matter-live-progress
      onClick={() => onRun(progress.run)}
    >
      {content}
    </button>;
  }

  return <div className="matter-live-progress" data-matter-live-progress role="status">
    {content}
  </div>;
}

function TimelinePane({
  workspaceId,
  matterId,
  isZh,
  i18n,
  entries,
  runs,
  error,
  onOpenArtifact,
  onRun,
  onEvidence,
  onQuote,
  hasMoreActivities,
  onLoadMoreActivities,
  threadError,
  hasPendingMessage,
}: {
  workspaceId: string;
  matterId: string;
  isZh: boolean;
  i18n?: I18nRuntime;
  entries: readonly FoldedTimelineEntry[];
  runs: readonly MatterRun[];
  error: string;
  onOpenArtifact: (path: string) => void;
  onRun?: (run: MatterRun) => void;
  onEvidence?: OpenMatterEvidence;
  onQuote?: (activity: MatterActivity) => void;
  hasMoreActivities: boolean;
  onLoadMoreActivities?: () => void;
  threadError?: string | null;
  hasPendingMessage: boolean;
}) {
  const liveProgress = useMemo(() => buildLiveRunProgress(runs, isZh), [runs, isZh]);

  return <div className="matter-dossier-pane" data-matter-timeline>
    {liveProgress ? <LiveProgressBanner progress={liveProgress} isZh={isZh} onRun={onRun} /> : null}
    {error ? <p className="matter-diff-note" role="status">{isZh ? '时间线暂时读不出来。' : 'The timeline could not be read.'} ({error})</p> : null}
    {entries.length === 0 && !error && !liveProgress ? (
      <div className="matter-doc-empty" role="status">
        <div className="matter-doc-empty-badge" aria-hidden="true">
          <PeerIcon name="clock" size={15} />
        </div>
        <p className="matter-doc-empty-title">{isZh ? '暂无动态记录' : 'No activity yet'}</p>
        <p className="matter-doc-empty-sub">{isZh ? '任务书开始推进后，关键进展与状态同步会显示在这里。' : 'Milestones and status updates will appear here once work starts.'}</p>
      </div>
    ) : entries.length > 0 ? (
      <ol className="matter-ledger-feed matter-timeline-list">
        {entries.map(entry => {
          const payload = entry.activity?.payload ?? entry.event?.payload ?? {};
          const target = typeof payload.run === 'object' && payload.run ? payload.run as Record<string, unknown> : payload;
          const run = runs.find(candidate => candidate.sessionId === target.sessionId && candidate.followUpEpoch === target.followUpEpoch);
          const task = run && typeof target.planId === 'string'
            ? { sessionId: run.sessionId, planId: target.planId, followUpEpoch: run.followUpEpoch }
            : matterEvidenceTask(run);
          const settledRun = entry.kind === 'run_settled' ? settledTraceRun(run, target) : undefined;
          const foldNote = foldedStatusUpdatesLabel(entry.foldedCount, isZh);

          return <li key={entry.id} tabIndex={-1} data-matter-reply={typeof payload.messageId === 'string' ? payload.messageId : undefined} data-tone={entry.tone} data-matter-seq={entry.activity?.seq ?? entry.seq}>
            <div className="matter-tl-head">
              <span className="matter-tl-heading">
                <span className="matter-tl-title">{entry.title}</span>
                {entry.actor ? <span className="matter-tl-actor">· {entry.actor}</span> : null}
              </span>
              <span className="matter-tl-time"><MatterTime value={entry.createdAt} isZh={isZh} /></span>
            </div>
            {entry.body ? <p className="matter-tl-body">{entry.body}</p> : null}
            {foldNote ? <span className="matter-tl-fold-note" data-folded-count={entry.foldedCount}>{foldNote}</span> : null}
            {entry.mustFix.length > 0 ? <ul className="matter-tl-fixes">{entry.mustFix.map(item => <li key={item}>{item}</li>)}</ul> : null}
            {entry.artifactPath ? <button type="button" className="matter-report-chip" onClick={() => onOpenArtifact(entry.artifactPath!)}>
              <PeerIcon name="fileText" size={12} />
              <span className="matter-report-chip-name">{entry.artifactPath.split('/').at(-1)}</span>
            </button> : null}
            {i18n && onEvidence ? (
              entry.kind === 'run_settled' ? (
                <MatterSettledEvidence
                  i18n={i18n}
                  owner={entry.title}
                  refs={entry.evidenceRefs}
                  traceLabel={i18n.t('projectAgent.matter.viewExecutionTrace')}
                  onTrace={settledRun && onRun ? () => onRun(settledRun) : undefined}
                  onOpen={ref => onEvidence(ref, entry.turnId, task)}
                  context={{ workspaceId, matterId, turnId: entry.turnId, task }}
                />
              ) : entry.evidenceRefs.length > 0 ? (
                <MatterEvidence
                  i18n={i18n}
                  owner={entry.title}
                  refs={entry.evidenceRefs}
                  onOpen={ref => onEvidence(ref, entry.turnId, task)}
                  context={{ workspaceId, matterId, turnId: entry.turnId, task }}
                />
              ) : null
            ) : null}
            {entry.activity?.body && onQuote ? (
              <button type="button" className="matter-text-button" onClick={() => onQuote(entry.activity!)}>
                {isZh ? '引用' : 'Quote'}
              </button>
            ) : null}
          </li>;
        })}
      </ol>
    ) : null}
    {hasMoreActivities && onLoadMoreActivities ? (
      <button className="matter-text-button" type="button" onClick={onLoadMoreActivities}>
        {isZh ? '加载更多进展' : 'Load more milestones'}
      </button>
    ) : null}
    {threadError ? <p className="matter-diff-note" role="status">{isZh ? '线程历史不可读取' : 'Thread history unavailable'} ({threadError})</p> : null}
    {hasPendingMessage && i18n ? <p className="matter-diff-note" role="status">{i18n.t('projectAgent.chat.receivedWaiting')}</p> : null}
  </div>;
}

export function MatterRevisionForm({ workspaceId, matterId, revision, active, isZh, onAccepted }: {
  workspaceId: string; matterId: string; revision: number; active: boolean; isZh: boolean; onAccepted: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [body, setBody] = useState('');
  const [fixes, setFixes] = useState<string[]>([]);
  const [fix, setFix] = useState('');
  const [note, setNote] = useState('');
  const [busy, setBusy] = useState(false);
  const operation = useRef(revisionOperationId());
  const expected = useRef(revision);
  useEffect(() => { expected.current = revision; }, [revision]);
  if (!active) return null;
  async function submit() {
    const text = body.trim();
    if (!text || busy) return;
    setBusy(true);
    setNote('');
    const draft = { body: text, mustFix: fixes, operationId: operation.current, expectedRevision: expected.current };
    try {
      const result = await submitMatterRevision(async current => clientApi.projectMatter({
        method: 'request_revision', workspaceId, matterId,
        expectedRevision: current.expectedRevision, body: current.body, mustFix: current.mustFix, operationId: current.operationId,
      }), draft);
      if (result.status === 'accepted') {
        setBody('');
        setFixes([]);
        setOpen(false);
        operation.current = revisionOperationId();
        onAccepted();
        return;
      }
      if (result.status === 'conflict') {
        if (typeof result.revision === 'number') expected.current = result.revision;
        setNote(isZh ? '任务书已更新。说明还在，请再发送一次。' : 'The Matter changed. Your note is kept. Send it again.');
        onAccepted();
        return;
      }
      setNote(result.code);
    } catch {
      setNote('MATTER_UNAVAILABLE');
    } finally {
      setBusy(false);
    }
  }
  return <form className="matter-revision" data-matter-native-actions onSubmit={event => { event.preventDefault(); void submit(); }}>
    <button type="button" className="matter-text-button" aria-expanded={open} onClick={() => setOpen(value => !value)}>
      {isZh ? '同帖追改' : 'Request a revision'}
    </button>
    {open ? <div className="matter-revision-drawer">
      <textarea aria-label={isZh ? '追改说明' : 'Revision note'} value={body} maxLength={8000}
        placeholder={isZh ? '说明要改什么' : 'Describe what should change'}
        onChange={event => setBody(event.target.value)} />
      <div className="matter-revision-fix">
        <input aria-label={isZh ? '必须改的一项' : 'Required fix'} value={fix} maxLength={240}
          onChange={event => setFix(event.target.value)} />
        <button type="button" className="matter-text-button" onClick={() => {
          const item = fix.trim();
          if (!item) return;
          setFixes(current => [...current, item]);
          setFix('');
        }}>{isZh ? '添加检查项' : 'Add a check'}</button>
      </div>
      {fixes.length ? <ul>{fixes.map(item => <li key={item}>{item}</li>)}</ul> : null}
      <button type="submit" className="matter-solid" disabled={busy || !body.trim()}>{isZh ? '发送追改' : 'Send revision'}</button>
    </div> : null}
    {note ? <p role="status">{note}</p> : null}
  </form>;
}

function useArtifact(workspaceId: string, matterId: string, relativePath: string, token: number | undefined, enabled: boolean) {
  const [value, setValue] = useState<ArtifactText & { error?: string; more: () => void } | null>(null);
  const budget = useRef(256 * 1024);
  useEffect(() => {
    if (!enabled || !relativePath) {
      setValue(null);
      return;
    }
    let live = true;
    budget.current = 256 * 1024;
    const load = (limit: number) => {
      void readMatterArtifact((offset, maxBytes) => clientApi.projectMatter({
        method: 'read_artifact', workspaceId, matterId, relativePath, offset, maxBytes,
      }), limit).then(text => {
        if (live) setValue({ ...text, more: () => { budget.current += 256 * 1024; load(budget.current); } });
      }).catch(error => {
        if (live) setValue({ relativePath, text: '', totalBytes: 0, sha256: null, truncated: false,
          error: error instanceof Error ? error.message : 'MATTER_UNAVAILABLE', more: () => {} });
      });
    };
    load(budget.current);
    return () => { live = false; };
  }, [workspaceId, matterId, relativePath, token, enabled]);
  return value;
}
