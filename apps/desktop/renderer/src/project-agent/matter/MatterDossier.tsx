import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type {
  Matter,
  MatterActivity,
  MatterCollaborationEvent,
  MatterPresentationV1,
  MatterRun,
} from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { MarkdownDocument } from '../../workbench/file-preview/MarkdownDocument';
import { PeerIcon } from '../../ui/icons';
import { isMatterLifecycleState } from '../state/matterDisplayState';
import type { BotWorkIndex } from '../state/botWorkState';
import { MatterEvidence, MatterSettledEvidence, matterEvidenceTask, type OpenMatterEvidence } from './MatterEvidence';
import { MatterTime } from './MatterPrimitives';
import {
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
  revisionOperationId,
  submitMatterRevision,
  type ArtifactText,
  type DiffFileView,
  type DossierTab,
  type FoldedTimelineEntry,
  type LiveRunProgress,
  type TimelineMessageHint,
} from './collaboration';
import {
  selectDefaultMatterTab,
  selectMatterTabs,
  type MatterDetailTabId,
} from './focusSlot';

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
  presentation,
  inlineReportSummary,
  isZh,
  i18n,
  botName,
  dossier,
  diffPath,
  onRefresh,
  hideRevision = false,
  isWide = false,
  activities = [],
  runs = [],
  workIndex,
  messages,
  replyTarget,
  detailsContent,
  parallelRunsContent,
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
  presentation?: MatterPresentationV1 | null;
  inlineReportSummary?: string | null;
  isZh: boolean;
  i18n?: I18nRuntime;
  botName?: string;
  dossier?: DossierTab | 'details' | 'runs';
  diffPath?: string;
  onRefresh: () => void;
  hideRevision?: boolean;
  isWide?: boolean;
  activities?: readonly MatterActivity[];
  runs?: readonly MatterRun[];
  workIndex?: BotWorkIndex;
  replyTarget?: { id: string };
  detailsContent?: ReactNode;
  parallelRunsContent?: ReactNode;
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
  const [events, setEvents] = useState<readonly MatterCollaborationEvent[]>([]);
  const [eventsError, setEventsError] = useState('');
  const seen = useRef(0);
  const matterKey = useRef(matter.matterId);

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

  const effectivePresentation = presentation ?? matter.presentation ?? null;
  const tabs = useMemo(
    () => selectMatterTabs({
      matter,
      runs,
      presentation: effectivePresentation,
      inlineReportSummary,
      timelineCount: timelineItems.length,
      isWide,
      isZh,
    }),
    [matter, runs, effectivePresentation, inlineReportSummary, timelineItems.length, isWide, isZh],
  );

  const computedDefaultTab = useMemo(
    () => selectDefaultMatterTab({
      requested: dossier,
      tabs,
      matter,
      runs,
      presentation: effectivePresentation,
    }),
    [dossier, tabs, matter, runs, effectivePresentation],
  );

  const [tab, setTab] = useState<MatterDetailTabId>(computedDefaultTab);
  const [filePath, setFilePath] = useState(diffPath && !diffPath.endsWith('diff.json') ? diffPath : '');
  const [diffDocument, setDiffDocument] = useState(diffPath?.endsWith('diff.json') ? diffPath : '');
  const [reportPath, setReportPath] = useState<string | undefined>();

  useEffect(() => {
    if (diffPath?.endsWith('diff.json')) setDiffDocument(diffPath);
    else if (diffPath) setFilePath(diffPath);
  }, [diffPath]);

  useEffect(() => {
    if (!dossier) return;
    const mapped: MatterDetailTabId = dossier === 'spec' ? 'details' : dossier;
    if (tabs.some(t => t.id === mapped)) {
      setTab(mapped);
      if (mapped === 'report') setReportPath(undefined);
    }
  }, [dossier, tabs]);

  useEffect(() => {
    if (matterKey.current !== matter.matterId) {
      matterKey.current = matter.matterId;
      seen.current = 0;
      setEvents([]);
      setEventsError('');
      setReportPath(undefined);
      setTab(computedDefaultTab);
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
  }, [workspaceId, matter.matterId, matter.latestSeq, matter.revision, hasDossier, computedDefaultTab]);

  // Keep selected tab valid when layout switches between drawer and wide mode or tabs change.
  const activeTab: MatterDetailTabId = tabs.some(t => t.id === tab) ? tab : computedDefaultTab;
  useEffect(() => {
    if (!tabs.some(t => t.id === tab)) {
      setTab(computedDefaultTab);
    }
  }, [tab, tabs, computedDefaultTab]);

  const lifecycle = isMatterLifecycleState(matter.lifecycleState) ? matter.lifecycleState : undefined;
  const terminal = lifecycle === 'done'
    || lifecycle === 'cancelled'
    || matter.status === 'delivered'
    || matter.status === 'cancelled'
    || effectivePresentation?.phase === 'done'
    || effectivePresentation?.phase === 'cancelled';

  const dossierRoot = useRef<HTMLElement>(null);
  const focusedReply = useRef<typeof replyTarget>(undefined);
  const requestedPage = useRef<number | undefined>(undefined);
  useEffect(() => {
    if (!replyTarget || focusedReply.current === replyTarget) return;
    if (activeTab !== 'timeline' && tabs.some(t => t.id === 'timeline')) { setTab('timeline'); return; }
    const item = dossierRoot.current?.querySelector<HTMLElement>(`[data-matter-reply="${CSS.escape(replyTarget.id)}"]`);
    if (item) {
      focusedReply.current = replyTarget;
      item.focus({ preventScroll: true });
      item.scrollIntoView({ block: 'center' });
    } else if (hasMoreActivities && requestedPage.current !== activities.length) {
      requestedPage.current = activities.length;
      onLoadMoreActivities?.();
    }
  }, [replyTarget, activeTab, tabs, timelineItems, hasMoreActivities, activities.length, onLoadMoreActivities]);

  function handleOpenArtifact(path: string) {
    const opened = openTimelineArtifact(path);
    if (opened.tab === 'spec') {
      if (tabs.some(t => t.id === 'details')) setTab('details');
      return;
    }
    if (tabs.some(t => t.id === opened.tab)) {
      setTab(opened.tab);
    }
    setReportPath(opened.reportPath);
    if (opened.diffPath) setDiffDocument(opened.diffPath);
  }

  return (
    <section
      ref={dossierRoot}
      className="matter-v2-tabs-wrap matter-dossier"
      data-matter-dossier
      aria-label={isZh ? '任务材料' : 'Matter materials'}
    >
      {tabs.length > 1 || (tabs.length === 1 && !isWide) ? (
        <div
          className="matter-v2-tabbar matter-dossier-tabs"
          role="tablist"
          aria-label={isZh ? '任务材料' : 'Matter materials'}
        >
          {tabs.map(item => (
            <button
              key={item.id}
              type="button"
              role="tab"
              className={`matter-v2-tab${activeTab === item.id ? ' is-active' : ''}`}
              aria-selected={activeTab === item.id}
              data-dossier-tab={item.id}
              onClick={() => {
                setTab(item.id);
                if (item.id === 'report') setReportPath(undefined);
              }}
            >
              <span>{item.label}</span>
              {item.count !== undefined ? <span className="matter-seg-count">{item.count}</span> : null}
            </button>
          ))}
        </div>
      ) : null}

      {activeTab === 'runs' && parallelRunsContent ? (
        <div className="matter-dossier-pane" data-matter-runs-pane>
          {parallelRunsContent}
        </div>
      ) : null}

      {activeTab === 'report' ? (
        <ReportPane
          workspaceId={workspaceId}
          matter={matter}
          runs={runs}
          presentation={effectivePresentation}
          inlineReportSummary={inlineReportSummary}
          isZh={isZh}
          reportPath={reportPath}
          onEvidence={onEvidence}
        />
      ) : null}

      {activeTab === 'diff' ? (
        <DiffPane
          workspaceId={workspaceId}
          matter={matter}
          runs={runs}
          isZh={isZh}
          documentPath={diffDocument}
          selected={filePath}
          onSelect={setFilePath}
        />
      ) : null}

      {activeTab === 'timeline' ? (
        <TimelinePane
          workspaceId={workspaceId}
          matterId={matter.matterId}
          isZh={isZh}
          i18n={i18n}
          entries={timelineItems}
          runs={runs}
          error={eventsError}
          showLiveBanner={Boolean(!effectivePresentation || effectivePresentation.phase === 'running')}
          onOpenArtifact={handleOpenArtifact}
          onRun={onRun}
          onEvidence={onEvidence}
          onQuote={onQuote}
          hasMoreActivities={hasMoreActivities}
          onLoadMoreActivities={onLoadMoreActivities}
          threadError={threadError}
          hasPendingMessage={hasPendingMessage}
        />
      ) : null}

      {activeTab === 'details' && !isWide ? (
        <div className="matter-dossier-pane" data-matter-details-pane>
          {detailsContent ?? (
            <FallbackDetailsSummary matter={matter} runs={runs} workIndex={workIndex} isZh={isZh} />
          )}
        </div>
      ) : null}

      {matterRevisionVisible(matter) && !hideRevision ? (
        <MatterRevisionForm
          workspaceId={workspaceId}
          matterId={matter.matterId}
          revision={matter.revision}
          active={!terminal}
          isZh={isZh}
          onAccepted={onRefresh}
        />
      ) : null}
    </section>
  );
}

function FallbackDetailsSummary({
  matter,
  runs,
  isZh,
}: {
  readonly matter: Matter;
  readonly runs: readonly MatterRun[];
  readonly workIndex?: BotWorkIndex;
  readonly isZh: boolean;
}) {
  const criteria = typeof matter.doneMeans === 'string'
    ? (matter.doneMeans.trim() ? [{ id: 'done', text: matter.doneMeans, status: 'open' }] : [])
    : matter.doneMeans;
  return (
    <div className="matter-v2-details">
      {criteria.length > 0 ? (
        <section className="matter-v2-detail-sec">
          <header className="matter-v2-detail-head">
            <span>{isZh ? '完成标准' : 'Done means'}</span>
            <span>{criteria.filter(c => c.status === 'met').length} / {criteria.length} {isZh ? '已验' : 'verified'}</span>
          </header>
          <ul className="matter-ledger-criteria matter-v2-criteria">
            {criteria.map(item => (
              <li key={item.id}>
                <span className="matter-criterion-mark" data-status={item.status || 'open'}>
                  <PeerIcon name={item.status === 'met' ? 'check' : item.status === 'waived' ? 'minus' : 'circle'} size={13} />
                </span>
                <span>{item.text}</span>
                <small data-status={item.status || 'open'}>
                  {item.status === 'met' ? (isZh ? '已验' : 'Verified') : item.status === 'waived' ? (isZh ? '已豁免' : 'Waived') : (isZh ? '待验' : 'Pending')}
                </small>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      {matter.goal ? (
        <section className="matter-v2-detail-sec">
          <header className="matter-v2-detail-head"><span>{isZh ? '任务规格' : 'Specification'}</span></header>
          <p className="matter-v2-spec-prose">{matter.goal}</p>
        </section>
      ) : null}
      {runs.length > 0 ? (
        <section className="matter-v2-detail-sec">
          <header className="matter-v2-detail-head">
            <span>{isZh ? '执行记录' : 'Execution runs'}</span>
            <span>{isZh ? `${runs.length} 次` : `${runs.length}`}</span>
          </header>
        </section>
      ) : null}
    </div>
  );
}

function ReportPane({
  workspaceId,
  matter,
  runs,
  presentation,
  inlineReportSummary,
  isZh,
  reportPath,
  onEvidence,
}: {
  workspaceId: string;
  matter: Matter;
  runs: readonly MatterRun[];
  presentation?: MatterPresentationV1 | null;
  inlineReportSummary?: string | null;
  isZh: boolean;
  reportPath?: string;
  onEvidence?: OpenMatterEvidence;
}) {
  const fallbackRunReport = runs.find(r => Boolean(r.reportPath))?.reportPath;
  const target = reportReadTarget({
    source: 'report',
    reportPath: reportPath || (!matter.latestReportArtifact?.relativePath ? fallbackRunReport : undefined),
    specArtifact: matter.specArtifact,
    latestReportArtifact: matter.latestReportArtifact,
  });
  const path = 'read' in target ? target.read : '';
  const loaded = useArtifact(workspaceId, matter.matterId, path, matter.latestSeq, path.length > 0);
  const notFound = loaded?.error ? artifactFailureCopy(loaded.error, 'report', isZh) : null;
  const fallbackMarkdown = (inlineReportSummary || matter.delivery?.summary || '').trim();
  const displayText = loaded && !loaded.error && loaded.text.trim()
    ? loaded.text
    : (!path || notFound) && fallbackMarkdown
      ? fallbackMarkdown
      : '';
  const displayName = path ? (path.split('/').at(-1) || path) : 'report.md';
  const totalBytes = loaded?.totalBytes || matter.latestReportArtifact?.bytes || 0;
  const overflow = matter.evidenceFacts?.overflowArtifactRef;
  const reportTruncated = Boolean(overflow || presentation?.attentionFlags.includes('report_truncated'));
  const [copied, setCopied] = useState(false);

  async function copyReport() {
    if (!displayText) return;
    try {
      await navigator.clipboard.writeText(displayText);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      // Clipboard unavailable in restricted context
    }
  }

  return (
    <div className="matter-dossier-pane matter-v2-report">
      <div className="matter-v2-report-bar">
        <span className="matter-v2-report-meta">
          <code>{displayName}</code>
          {totalBytes > 0 ? <><span>·</span><span>{formatBytes(totalBytes)}</span></> : null}
        </span>
        <div className="matter-v2-report-tools">
          {overflow && onEvidence ? (
            <button
              type="button"
              className="matter-quiet-link"
              onClick={() => onEvidence(overflow.path)}
            >
              <PeerIcon name="externalLink" size={12} />
              <span>{isZh ? '完整溢出归档' : 'Full overflow'}</span>
            </button>
          ) : null}
          {displayText ? (
            <button
              type="button"
              className="matter-quiet-link"
              onClick={() => void copyReport()}
            >
              <PeerIcon name={copied ? 'check' : 'copy'} size={12} />
              <span>{copied ? (isZh ? '已复制' : 'Copied') : (isZh ? '复制' : 'Copy')}</span>
            </button>
          ) : null}
        </div>
      </div>

      {reportTruncated ? (
        <div className="matter-v2-overflow-note" role="status">
          <PeerIcon name="info" size={12} />
          <span>
            {isZh
              ? '报告较长，已保留完整溢出归档。'
              : 'Long report; full overflow artifact is preserved.'}
          </span>
        </div>
      ) : null}

      <div className="matter-report-doc" data-matter-report-doc>
        {loaded?.error && !notFound && !displayText ? (
          <p className="matter-diff-note" role="status">
            {isZh ? '这份材料暂时读不出来。' : 'This document could not be read.'} ({loaded.error})
          </p>
        ) : displayText ? (
          <MarkdownDocument
            isZh={isZh}
            content={displayText}
            emptyLabel={isZh ? '文档为空。' : 'The document is empty.'}
            copyLabel={isZh ? '复制' : 'Copy'}
            copiedLabel={isZh ? '已复制' : 'Copied'}
          />
        ) : loaded === null && path ? (
          <p className="matter-diff-note" role="status">{isZh ? '正在读取报告…' : 'Loading report…'}</p>
        ) : (
          <p className="matter-diff-note" role="status">
            {isZh ? '本次任务尚未生成交付报告。' : 'No delivery report yet.'}
          </p>
        )}
      </div>

      {loaded?.truncated ? (
        <button type="button" className="matter-text-button" onClick={() => loaded.more()}>
          {isZh ? '继续加载剩余内容' : 'Load the rest'}
        </button>
      ) : null}
    </div>
  );
}

function DiffPane({
  workspaceId,
  matter,
  runs,
  isZh,
  documentPath,
  selected,
  onSelect,
}: {
  workspaceId: string;
  matter: Matter;
  runs: readonly MatterRun[];
  isZh: boolean;
  documentPath: string;
  selected: string;
  onSelect: (path: string) => void;
}) {
  const path = diffArtifactPath({ explicitPath: documentPath, latestDiffArtifact: matter.latestDiffArtifact }) ?? '';
  const loaded = useArtifact(workspaceId, matter.matterId, path, matter.latestSeq, path.length > 0);
  const failure = loaded?.error ? artifactFailureCopy(loaded.error, 'diff', isZh) : null;
  const parsed = loaded?.text ? parseDiffDocument(loaded.text) : null;
  const summary = matter.diffSummary;
  const wf = matter.worktreeFacts;
  const branch = runs[0]?.git?.taskBranch ?? runs[0]?.deliveryBinding?.taskBranch;
  const dirtyCount = wf ? (wf.dirtyCount + wf.untrackedCount) : 0;

  // Fallback to live worktreeFacts.changedFiles if diff.json has not been snapshotted yet (e.g., dirty worktree)
  const fallbackFiles: readonly DiffFileView[] = useMemo(() => {
    if (parsed && parsed.files.length > 0) return parsed.files;
    if (!wf?.changedFiles.length) return [];
    return wf.changedFiles.map(filePath => ({
      path: filePath,
      status: wf.untrackedCount > 0 ? 'A' : 'M',
    }));
  }, [parsed, wf]);

  const file = fallbackFiles.find(item => item.path === selected) ?? fallbackFiles[0];
  const sumIns = summary?.insertions ?? 0;
  const sumDel = summary?.deletions ?? 0;
  const wfIns = wf?.diffStat?.insertions ?? 0;
  const wfDel = wf?.diffStat?.deletions ?? 0;
  const groupStats = (sumIns > 0 || sumDel > 0)
    ? `+${sumIns} -${sumDel}`
    : (wfIns > 0 || wfDel > 0)
      ? `+${wfIns} -${wfDel}`
      : '';

  if ((!path || failure) && fallbackFiles.length === 0) {
    return (
      <div className="matter-dossier-pane">
        <p className="matter-diff-note" role="status">
          {isZh ? '本次执行未产生可展示的 Git 文件改动。' : 'This run produced no file-level Git diff to display.'}
        </p>
      </div>
    );
  }

  return (
    <div className="matter-dossier-pane matter-v2-diff">
      {(branch || dirtyCount > 0 || fallbackFiles.length > 0) ? (
        <div className="matter-v2-diff-group-head">
          <span>
            {branch
              ? `${branch}${dirtyCount > 0 ? (isZh ? '（未提交）' : ' (uncommitted)') : ''}`
              : (dirtyCount > 0 ? (isZh ? '托管工作树（未提交）' : 'Managed worktree (uncommitted)') : (isZh ? '工作树改动' : 'Worktree changes'))}
          </span>
          <span className="matter-v2-num">
            {isZh ? `${fallbackFiles.length} 文件` : `${fallbackFiles.length} ${fallbackFiles.length === 1 ? 'file' : 'files'}`}
            {groupStats ? ` · ${groupStats}` : ''}
          </span>
        </div>
      ) : null}

      {parsed?.truncated || summary?.truncated ? (
        <p className="matter-diff-note" role="status">
          {isZh ? '改动较大，已展示摘要与主要片段。' : 'The change is large. Showing summary and main excerpts.'}
        </p>
      ) : null}

      <div className="matter-diff-layout">
        <div className="matter-diff-files" role="list">
          {fallbackFiles.map(item => (
            <button
              key={item.path}
              type="button"
              role="listitem"
              aria-current={file?.path === item.path}
              onClick={() => onSelect(item.path)}
            >
              <span className="matter-diff-mark" data-diff-status={item.status.slice(0, 1)}>{item.status.slice(0, 1)}</span>
              <span className="matter-diff-path">{item.path}</span>
              <span className="matter-diff-stat" data-diff-line="add">{item.insertions === undefined ? '' : `+${item.insertions}`}</span>
              <span className="matter-diff-stat" data-diff-line="del">{item.deletions === undefined ? '' : `-${item.deletions}`}</span>
              <PeerIcon name="chevronRight" size={12} />
            </button>
          ))}
        </div>
        <DiffBody file={file} isZh={isZh} />
      </div>
    </div>
  );
}

function DiffBody({ file, isZh }: { file?: DiffFileView; isZh: boolean }) {
  if (!file) return null;
  const lines = file.patch ? diffLines(file.patch) : [];
  return (
    <div className="matter-diff-view" data-matter-diff-view>
      <header><code>{file.path}</code></header>
      {lines.length ? (
        <pre>
          {lines.map((line, index) => (
            <span key={index} data-diff-line={line.kind}>
              {diffLinePrefix(line.kind)}{line.text}
            </span>
          ))}
        </pre>
      ) : (
        <p className="matter-diff-note">
          {isZh ? '当前为未提交文件变更摘要，点上方查看实时现场或提交后可查看完整逐行差异。' : 'Uncommitted file summary; inspect the worktree or commit for full line-by-line diff.'}
        </p>
      )}
    </div>
  );
}

function LiveProgressBanner({ progress, isZh, onRun }: {
  progress: LiveRunProgress;
  isZh: boolean;
  onRun?: (run: MatterRun) => void;
}) {
  const content = (
    <>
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
    </>
  );

  if (onRun) {
    return (
      <button
        type="button"
        className="matter-live-progress is-interactive"
        data-matter-live-progress
        onClick={() => onRun(progress.run)}
      >
        {content}
      </button>
    );
  }

  return (
    <div className="matter-live-progress" data-matter-live-progress role="status">
      {content}
    </div>
  );
}

function TimelinePane({
  workspaceId,
  matterId,
  isZh,
  i18n,
  entries,
  runs,
  error,
  showLiveBanner,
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
  showLiveBanner: boolean;
  onOpenArtifact: (path: string) => void;
  onRun?: (run: MatterRun) => void;
  onEvidence?: OpenMatterEvidence;
  onQuote?: (activity: MatterActivity) => void;
  hasMoreActivities: boolean;
  onLoadMoreActivities?: () => void;
  threadError?: string | null;
  hasPendingMessage: boolean;
}) {
  const liveProgress = useMemo(() => (showLiveBanner ? buildLiveRunProgress(runs, isZh) : null), [runs, isZh, showLiveBanner]);

  return (
    <div className="matter-dossier-pane" data-matter-timeline>
      {liveProgress ? <LiveProgressBanner progress={liveProgress} isZh={isZh} onRun={onRun} /> : null}
      {error ? (
        <p className="matter-diff-note" role="status">
          {isZh ? '时间线暂时读不出来。' : 'The timeline could not be read.'} ({error})
        </p>
      ) : null}
      {entries.length === 0 && !error && !liveProgress ? (
        <p className="matter-diff-note" role="status">
          {isZh ? '暂无动态记录，任务推进后关键里程碑会显示在这里。' : 'No activity yet. Milestones will appear here as work progresses.'}
        </p>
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

            return (
              <li
                key={entry.id}
                tabIndex={-1}
                data-matter-reply={typeof payload.messageId === 'string' ? payload.messageId : undefined}
                data-tone={entry.tone}
                data-matter-seq={entry.activity?.seq ?? entry.seq}
              >
                <div className="matter-tl-head">
                  <span className="matter-tl-heading">
                    <span className="matter-tl-title">{entry.title}</span>
                    {entry.actor ? <span className="matter-tl-actor">· {entry.actor}</span> : null}
                  </span>
                  <span className="matter-tl-time"><MatterTime value={entry.createdAt} isZh={isZh} /></span>
                </div>
                {entry.body ? <p className="matter-tl-body">{entry.body}</p> : null}
                {foldNote ? <span className="matter-tl-fold-note" data-folded-count={entry.foldedCount}>{foldNote}</span> : null}
                {entry.mustFix.length > 0 ? (
                  <ul className="matter-tl-fixes">{entry.mustFix.map(item => <li key={item}>{item}</li>)}</ul>
                ) : null}
                {entry.artifactPath ? (
                  <button type="button" className="matter-report-chip" onClick={() => onOpenArtifact(entry.artifactPath!)}>
                    <PeerIcon name="fileText" size={12} />
                    <span className="matter-report-chip-name">{entry.artifactPath.split('/').at(-1)}</span>
                  </button>
                ) : null}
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
              </li>
            );
          })}
        </ol>
      ) : null}
      {hasMoreActivities && onLoadMoreActivities ? (
        <button className="matter-text-button" type="button" onClick={onLoadMoreActivities}>
          {isZh ? '加载更多进展' : 'Load more milestones'}
        </button>
      ) : null}
      {threadError ? (
        <p className="matter-diff-note" role="status">
          {isZh ? '线程历史不可读取' : 'Thread history unavailable'} ({threadError})
        </p>
      ) : null}
      {hasPendingMessage && i18n ? (
        <p className="matter-diff-note" role="status">{i18n.t('projectAgent.chat.receivedWaiting')}</p>
      ) : null}
    </div>
  );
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
  return (
    <form className="matter-revision" data-matter-native-actions onSubmit={event => { event.preventDefault(); void submit(); }}>
      <button type="button" className="matter-text-button" aria-expanded={open} onClick={() => setOpen(value => !value)}>
        {isZh ? '同帖追改' : 'Request a revision'}
      </button>
      {open ? (
        <div className="matter-revision-drawer">
          <textarea
            aria-label={isZh ? '追改说明' : 'Revision note'}
            value={body}
            maxLength={8000}
            placeholder={isZh ? '说明要改什么' : 'Describe what should change'}
            onChange={event => setBody(event.target.value)}
          />
          <div className="matter-revision-fix">
            <input
              aria-label={isZh ? '必须改的一项' : 'Required fix'}
              value={fix}
              maxLength={240}
              onChange={event => setFix(event.target.value)}
            />
            <button
              type="button"
              className="matter-text-button"
              onClick={() => {
                const item = fix.trim();
                if (!item) return;
                setFixes(current => [...current, item]);
                setFix('');
              }}
            >
              {isZh ? '添加检查项' : 'Add a check'}
            </button>
          </div>
          {fixes.length ? <ul>{fixes.map(item => <li key={item}>{item}</li>)}</ul> : null}
          <button type="submit" className="matter-solid" disabled={busy || !body.trim()}>
            {isZh ? '发送追改' : 'Send revision'}
          </button>
        </div>
      ) : null}
      {note ? <p role="status">{note}</p> : null}
    </form>
  );
}

function useArtifact(workspaceId: string, matterId: string, relativePath: string, token: number | undefined, enabled: boolean) {
  const [value, setValue] = useState<(ArtifactText & { error?: string; more: () => void }) | null>(null);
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
        if (live) {
          setValue({
            relativePath,
            text: '',
            totalBytes: 0,
            sha256: null,
            truncated: false,
            error: error instanceof Error ? error.message : 'MATTER_UNAVAILABLE',
            more: () => {},
          });
        }
      });
    };
    load(budget.current);
    return () => { live = false; };
  }, [workspaceId, matterId, relativePath, token, enabled]);
  return value;
}
