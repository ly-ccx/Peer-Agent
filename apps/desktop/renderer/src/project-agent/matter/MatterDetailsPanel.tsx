import { useEffect, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { Matter, MatterActivity, MatterPresentationV1, MatterRun } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { MarkdownDocument } from '../../workbench/file-preview/MarkdownDocument';
import { PeerIcon } from '../../ui/icons';
import { formatDuration } from '../state/taskExecutionDuration';
import type { BotWorkIndex } from '../state/botWorkState';
import { LegacyOrigin } from '../conversation/ProjectionHistory';
import { useProjection } from '../state/useBotProjection';
import {
  artifactFailureCopy,
  buildLiveRunProgress,
  formatMatterRunRuntime,
  readMatterArtifact,
  type ArtifactText,
} from './collaboration';
import {
  formatDeliveryContractLabel,
  formatEvidenceSummaryText,
  selectActiveMatterRuns,
} from './focusSlot';
import { MatterLedgerControls } from './MatterLedgerControls';
import { MatterObjects } from './MatterObjects';
import { matterRunRole, matterRunStatusLabel, runSession } from './MatterPrimitives';
import { matterRunKey } from './matterState';
import type { OpenMatterEvidence } from './MatterEvidence';
import { filterHumanTimelineEvidenceRefs } from './timelineEvidence';

function activityRefs(activities: readonly MatterActivity[]): string[] {
  return activities.flatMap(activity => {
    const value = activity.payload?.evidenceRefs;
    return Array.isArray(value)
      ? filterHumanTimelineEvidenceRefs(value.filter((ref): ref is string => typeof ref === 'string'))
      : [];
  });
}

function useSpecArtifact(
  workspaceId: string,
  matterId: string,
  relativePath: string,
  token: number | undefined,
) {
  const [value, setValue] = useState<(ArtifactText & { error?: string }) | null>(null);
  useEffect(() => {
    if (!relativePath) {
      setValue(null);
      return;
    }
    let live = true;
    void readMatterArtifact(
      (offset, maxBytes) => clientApi.projectMatter({
        method: 'read_artifact',
        workspaceId,
        matterId,
        relativePath,
        offset,
        maxBytes,
      }),
      128 * 1024,
    )
      .then(text => {
        if (live) setValue(text);
      })
      .catch(error => {
        if (live) {
          setValue({
            relativePath,
            text: '',
            totalBytes: 0,
            sha256: null,
            truncated: false,
            error: error instanceof Error ? error.message : 'MATTER_UNAVAILABLE',
          });
        }
      });
    return () => { live = false; };
  }, [workspaceId, matterId, relativePath, token]);
  return value;
}

function worktreeSummaryText(matter: Matter, isZh: boolean): string | null {
  const wf = matter.worktreeFacts;
  if (!wf) return null;
  const dirty = (wf.dirtyCount ?? 0) + (wf.untrackedCount ?? 0);
  const parts: string[] = [];
  if (wf.aheadCommits > 0) {
    parts.push(isZh ? `${wf.aheadCommits} 笔提交` : `${wf.aheadCommits} ${wf.aheadCommits === 1 ? 'commit' : 'commits'}`);
  } else {
    parts.push(isZh ? '0 笔新增提交' : '0 new commits');
  }
  if (dirty > 0) {
    parts.push(isZh ? `${dirty} 处未提交改动` : `${dirty} uncommitted`);
  } else {
    parts.push(isZh ? '工作树干净' : 'Clean');
  }
  return parts.join(' · ');
}

export function ParallelRunsList({
  runs,
  matter,
  workIndex,
  i18n,
  isZh,
  onRun,
}: {
  readonly runs: readonly MatterRun[];
  readonly matter: Matter;
  readonly workIndex: BotWorkIndex;
  readonly i18n: I18nRuntime;
  readonly isZh: boolean;
  readonly onRun: (run: MatterRun) => void;
}) {
  const activeRuns = selectActiveMatterRuns(runs, matter, matter.presentation);
  const activeSet = new Set(activeRuns.map(r => r.sessionId));
  // Deduplicate by sessionId keeping newest epoch, sorted active first
  const latestBySession = new Map<string, MatterRun>();
  for (const run of runs) {
    const prev = latestBySession.get(run.sessionId);
    if (!prev || run.followUpEpoch > prev.followUpEpoch) {
      latestBySession.set(run.sessionId, run);
    }
  }
  const ordered = [...latestBySession.values()];
  const runningCount = ordered.filter(r => activeSet.has(r.sessionId)).length;
  const doneCount = ordered.length - runningCount;

  const summaryParts: string[] = [];
  if (runningCount > 0) summaryParts.push(isZh ? `${runningCount} 执行中` : `${runningCount} running`);
  if (doneCount > 0) summaryParts.push(isZh ? `${doneCount} 已完成` : `${doneCount} done`);

  return (
    <div className="matter-v2-prun-list" data-matter-parallel-runs>
      <div className="matter-v2-prun-summary">
        <span>{summaryParts.join(' · ')}</span>
        <span>{isZh ? '点任意行进入实时现场' : 'Select a run to inspect live'}</span>
      </div>
      {ordered.map((run, index) => {
        const session = runSession(run, workIndex);
        const title = matterRunRole(run, session, isZh, matter.title);
        const runtime = formatMatterRunRuntime(run);
        const live = buildLiveRunProgress([run], isZh);
        const isRunning = activeSet.has(run.sessionId);
        const statusCode = run.hostStatus ?? run.state;
        const isWarn = statusCode === 'waiting_user' || statusCode === 'awaiting_approval' || Boolean(live?.approval);
        const tone = isWarn ? 'warn' : isRunning ? 'run' : (statusCode === 'failed' || statusCode === 'blocked' ? 'err' : 'done');
        const statusLabel = matterRunStatusLabel(statusCode, i18n);
        const branch = run.git?.taskBranch ?? run.deliveryBinding?.taskBranch;
        const duration = run.startedAt
          ? formatDuration(
            Math.max(0, (run.endedAt ? Date.parse(run.endedAt) : Date.now()) - Date.parse(run.startedAt)),
            i18n.locale,
          )
          : null;
        const runNumber = ordered.length - index;

        return (
          <button
            key={matterRunKey(run)}
            type="button"
            className={`matter-v2-prun-row${isWarn ? ' is-attention' : ''}`}
            data-matter-run={matterRunKey(run)}
            onClick={() => onRun(run)}
          >
            <div className="matter-v2-prun-top">
              <span className="matter-v2-prun-title">
                <span className={`matter-v2-dot tone-${tone}`} aria-hidden="true" />
                <span className="matter-v2-prun-num">#{runNumber}</span>
                <span className="matter-v2-prun-name">{title}</span>
              </span>
              <span className="matter-v2-prun-right">
                <span className={`matter-v2-prun-pill tone-${tone}`}>{statusLabel}</span>
                {duration ? <span className="matter-v2-num">{duration}</span> : null}
                <PeerIcon name="chevronRight" size={12} />
              </span>
            </div>
            {(live?.summary || runtime) ? (
              <div className="matter-v2-prun-sub">
                <span className="matter-v2-prun-live">{live?.preview || live?.summary || statusLabel}</span>
                {runtime ? <span className="matter-v2-prun-engine">{runtime}</span> : null}
              </div>
            ) : null}
            {branch ? (
              <div className="matter-v2-prun-branch">
                <PeerIcon name="gitBranch" size={11} />
                <span>{branch}</span>
              </div>
            ) : null}
          </button>
        );
      })}
    </div>
  );
}

export function MatterDetailsPanel({
  workspaceId,
  matter,
  runs,
  activities,
  workIndex,
  presentation,
  i18n,
  isZh,
  parentWait,
  createdAt,
  hasMoreRuns,
  onLoadMoreRuns,
  onRun,
  onEvidence,
  onOrigin,
  onRefresh,
  compactSide = false,
}: {
  readonly workspaceId: string;
  readonly matter: Matter;
  readonly runs: readonly MatterRun[];
  readonly activities: readonly MatterActivity[];
  readonly workIndex: BotWorkIndex;
  readonly presentation?: MatterPresentationV1 | null;
  readonly i18n: I18nRuntime;
  readonly isZh: boolean;
  readonly parentWait?: string;
  readonly createdAt?: string;
  readonly hasMoreRuns: boolean;
  readonly onLoadMoreRuns?: () => void;
  readonly onRun: (run: MatterRun) => void;
  readonly onEvidence: OpenMatterEvidence;
  readonly onOrigin?: (messageId: string, groupId?: string) => void;
  readonly onRefresh: () => void;
  readonly compactSide?: boolean;
}) {
  const projection = useProjection();
  const criteria = typeof matter.doneMeans === 'string'
    ? (matter.doneMeans.trim() ? [{ id: 'done', text: matter.doneMeans, status: 'open' }] : [])
    : matter.doneMeans;
  const metCount = criteria.filter(item => item.status === 'met').length;

  const specPath = matter.specArtifact?.relativePath ?? '';
  const loadedSpec = useSpecArtifact(workspaceId, matter.matterId, specPath, matter.latestSeq);
  const specMissing = loadedSpec?.error ? artifactFailureCopy(loadedSpec.error, 'spec', isZh) : null;

  const deliveryContract = 'deliveryContract' in matter && typeof matter.deliveryContract === 'string'
    ? matter.deliveryContract
    : undefined;
  const contractLabel = formatDeliveryContractLabel(deliveryContract, matter.workspaceBinding, isZh);
  const wtSummary = worktreeSummaryText(matter, isZh);
  const evidenceSummary = formatEvidenceSummaryText(matter.evidenceFacts, isZh);

  const source = matter.source;
  const originMessageId = source?.validity === 'available'
    ? (source.originKind === 'group_chat' ? source.originMessageId : source.messageId)
    : (!source ? matter.originMessageId : undefined);
  const originGroupId = source?.validity === 'available' && source.originKind === 'group_chat'
    ? source.originGroupChatId
    : undefined;
  const legacyOrigin = projection
    && source
    && source.originKind !== 'group_chat'
    && typeof source.chatId === 'string'
    && source.chatId.length > 0
    && source.chatId !== projection.scope.logicalConversationId
    ? {
        chatId: source.chatId,
        originalOrdinal: 'originalOrdinal' in source && typeof source.originalOrdinal === 'number'
          ? source.originalOrdinal
          : undefined,
      }
    : null;
  const activeRuns = selectActiveMatterRuns(runs, matter, presentation);
  const showParallelRunsInSide = compactSide && activeRuns.length >= 2;

  return (
    <div className="matter-v2-details" data-matter-details>
      {showParallelRunsInSide ? (
        <section className="matter-v2-detail-sec" aria-label={isZh ? '并行执行现场' : 'Parallel runs'}>
          <header className="matter-v2-detail-head">
            <span>{isZh ? '并行执行现场' : 'Parallel execution runs'}</span>
            <span className="matter-v2-num">{isZh ? `${activeRuns.length} 路` : `${activeRuns.length}`}</span>
          </header>
          <ParallelRunsList
            runs={runs}
            matter={matter}
            workIndex={workIndex}
            i18n={i18n}
            isZh={isZh}
            onRun={onRun}
          />
        </section>
      ) : null}

      {criteria.length > 0 ? (
        <section className="matter-v2-detail-sec" aria-label={isZh ? '完成标准' : 'Done means'}>
          <header className="matter-v2-detail-head">
            <span>{isZh ? '完成标准' : 'Done means'}</span>
            <span className="matter-v2-num">{metCount} / {criteria.length} {isZh ? '已验' : 'verified'}</span>
          </header>
          {metCount < criteria.length && matter.candidateReview?.verification === 'passed' ? (
            <p className="matter-callout-desc">{i18n.t('projectAgent.matterReview.verificationHint')}</p>
          ) : null}
          <ul className="matter-ledger-criteria matter-v2-criteria">
            {criteria.map(item => {
              const criterionStatus = item.status || 'open';
              return (
                <li key={item.id}>
                  <span className="matter-criterion-mark" data-status={criterionStatus}>
                    <PeerIcon
                      name={criterionStatus === 'met' ? 'check' : criterionStatus === 'waived' ? 'minus' : 'circle'}
                      size={13}
                    />
                  </span>
                  <span>{item.text}</span>
                  <small data-status={criterionStatus}>
                    {criterionStatus === 'met'
                      ? (isZh ? '已验' : 'Verified')
                      : criterionStatus === 'waived'
                        ? (isZh ? '已豁免' : 'Waived')
                        : (isZh ? '待验' : 'Pending')}
                  </small>
                </li>
              );
            })}
          </ul>
        </section>
      ) : null}

      <section className="matter-v2-detail-sec" aria-label={isZh ? '任务规格' : 'Specification'}>
        <header className="matter-v2-detail-head">
          <span>{isZh ? '任务规格' : 'Specification'}</span>
          {specPath ? <code className="matter-v2-mono-tag">spec.md</code> : null}
        </header>
        {specPath && loadedSpec && !loadedSpec.error && loadedSpec.text.trim() ? (
          <div className="matter-v2-spec-doc">
            <MarkdownDocument
              isZh={isZh}
              content={loadedSpec.text}
              emptyLabel={isZh ? '文档为空。' : 'The document is empty.'}
              copyLabel={isZh ? '复制' : 'Copy'}
              copiedLabel={isZh ? '已复制' : 'Copied'}
            />
          </div>
        ) : (
          <p className="matter-v2-spec-prose">
            {matter.goal?.trim()
              || (matter.legacyCompat
                ? (isZh
                  ? '该历史任务创建于旧版格式，未单独保存规格文档，完整过程已保留在「动态」时间轴中。'
                  : 'This legacy matter was migrated without a separate specification file; full history is preserved in Activity.')
                : specMissing || (isZh ? '本次任务未单独生成规格文档。' : 'No separate specification document.'))}
          </p>
        )}
      </section>

      {!showParallelRunsInSide && (runs.length > 0 || (matter.deliverables?.length ?? 0) > 0 || hasMoreRuns) ? (
        <section className="matter-v2-detail-sec" aria-label={isZh ? '执行记录' : 'Execution runs'}>
          <header className="matter-v2-detail-head">
            <span>{isZh ? '执行记录' : 'Execution runs'}</span>
            {runs.length > 0 ? (
              <span className="matter-v2-num">
                {isZh ? `${runs.length}${hasMoreRuns ? '+' : ''} 次` : `${runs.length}${hasMoreRuns ? '+' : ''}`}
              </span>
            ) : null}
          </header>
          <div className="matter-v2-objects-host">
            <MatterObjects
              reload={onRefresh}
              activityRefs={activityRefs(activities)}
              workspaceId={workspaceId}
              matter={matter}
              runs={runs}
              workIndex={workIndex}
              onRun={onRun}
              onEvidence={onEvidence}
              i18n={i18n}
              loadMore={hasMoreRuns ? onLoadMoreRuns : undefined}
            />
          </div>
        </section>
      ) : null}

      <section className="matter-v2-detail-sec" aria-label={isZh ? '运行信息与外链' : 'Run info and links'}>
        <header className="matter-v2-detail-head">
          <span>{isZh ? '运行信息与外链' : 'Run info and links'}</span>
        </header>
        {(contractLabel || wtSummary || evidenceSummary || (originMessageId && onOrigin)) ? (
          <dl className="matter-v2-kv-list">
            {contractLabel ? (
              <div className="matter-v2-kv-row">
                <dt>{isZh ? '交付方式' : 'Delivery mode'}</dt>
                <dd>{contractLabel}</dd>
              </div>
            ) : null}
            {wtSummary ? (
              <div className="matter-v2-kv-row">
                <dt>{isZh ? '工作树状态' : 'Worktree'}</dt>
                <dd>{wtSummary}</dd>
              </div>
            ) : null}
            {evidenceSummary ? (
              <div className="matter-v2-kv-row">
                <dt>{isZh ? '执行事实' : 'Execution facts'}</dt>
                <dd>{evidenceSummary}</dd>
              </div>
            ) : null}
            {originMessageId && onOrigin ? (
              <div className="matter-v2-kv-row">
                <dt>{isZh ? '来源对话' : 'Origin'}</dt>
                <dd>
                  {legacyOrigin ? (
                    <LegacyOrigin
                      sourceConversationId={legacyOrigin.chatId}
                      originalOrdinal={legacyOrigin.originalOrdinal}
                      messageId={originMessageId}
                      jump={onOrigin}
                    />
                  ) : (
                    <button
                      type="button"
                      className="matter-quiet-link"
                      onClick={() => onOrigin(originMessageId, originGroupId)}
                    >
                      <span>{originGroupId ? (isZh ? '群聊来源' : 'Group origin') : (isZh ? '定位主对话' : 'Jump to main chat')}</span>
                      {createdAt ? (
                        <time dateTime={createdAt}>
                          {new Date(createdAt).toLocaleTimeString(isZh ? 'zh-CN' : 'en', { hour: '2-digit', minute: '2-digit' })}
                        </time>
                      ) : null}
                      <PeerIcon name="arrowUpRight" size={11} />
                    </button>
                  )}
                </dd>
              </div>
            ) : null}
          </dl>
        ) : null}
        <MatterLedgerControls
          parentWait={parentWait}
          key={matter.matterId}
          workspaceId={workspaceId}
          matter={matter}
          runs={runs}
          zh={isZh}
          moreRuns={hasMoreRuns}
          onRefresh={onRefresh}
        />
      </section>
    </div>
  );
}
