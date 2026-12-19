import type { I18nRuntime } from '@peer-agent/i18n';
import { useEffect, useState } from 'react';
import type { Matter, MatterActivity } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { CraftedObjectIcon, PeerIcon } from '../../ui/icons';
import type { MatterTarget } from '../state/botNavigationState';
import { matterPresentation } from '../state/matterDisplayState';
import { MatterTime } from './MatterPrimitives';
import { MatterEvidence } from './MatterEvidence';
import { MatterRevisionForm } from './MatterDossier';
import { matterDisplayTitle } from './matterState';
import { formatBytes, parseDiffDocument, readMatterArtifact, type DiffFileView } from './collaboration';

export type MatterDeliveryAnchor = { matterId: string; activityId: string };

export function MatterDeliveryCard({ workspaceId, anchor, i18n, onOpen, onEvidence }: {
  workspaceId: string; anchor: MatterDeliveryAnchor; i18n: I18nRuntime;
  onOpen: (matter: MatterTarget) => void; onEvidence?: (ref: string) => void;
}) {
  const isZh = i18n.locale.startsWith('zh');
  const { matterId, activityId } = anchor;
  const [card, setCard] = useState<{ target: MatterTarget; activity: MatterActivity; matter: Matter } | null>(null);
  useEffect(() => {
    let generation = 0;
    async function load(ticket: number) {
      let afterSeq: number | undefined;
      do {
        const result = await clientApi.projectMatter({ method: 'get', workspaceId, matterId, page: { afterSeq, activityLimit: 100, runLimit: 1 } });
        if (ticket !== generation) return;
        if (!result.ok) { setCard(null); return; }
        const activity = result.activities.find(row => row.activityId === activityId && row.kind === 'delivered');
        if (activity) {
          const { number, title } = result.matter;
          setCard({ activity, matter: result.matter, target: { matterId, number, title } });
          return;
        }
        const next = result.nextActivitySeq;
        if (next === null || next === afterSeq) { setCard(null); return; }
        afterSeq = next;
      } while (ticket === generation);
    }
    const refresh = () => { void load(++generation).catch(() => {}); };
    refresh();
    const off = clientApi.onProjectMatterChanged?.(event => {
      if (event.workspaceId === workspaceId && event.matterId === matterId) refresh();
    });
    const offPolicy = clientApi.onProjectAgentChanged?.(event => {
      if (event.memoryPolicyChanged && event.workspaceIds?.includes(workspaceId)) { setCard(null); refresh(); }
    });
    return () => { generation++; off?.(); offPolicy?.(); };
  }, [workspaceId, matterId, activityId]);
  if (!card) return null;
  const { target, activity, matter } = card;
  const refs = Array.isArray(activity.payload?.evidenceRefs)
    ? [...new Set(activity.payload.evidenceRefs.filter((ref): ref is string => typeof ref === 'string'))] : [];
  const presented = matterPresentation(matter);
  const rich = Boolean(matter.latestReportArtifact || matter.diffSummary || matter.latestDiffArtifact);
  return <article className="matter-delivery" data-matter-delivery={`${matterId}:${activityId}`}>
    <div className="matter-caption"><MatterTime value={activity.createdAt} isZh={isZh} /></div>
    <div className="matter-heading">
      <div className="matter-row-head"><CraftedObjectIcon kind="matter" />
        <span className="matter-lifecycle" data-status={presented.display} data-lifecycle={presented.lifecycle}>
          <span className="bot-work-status-dot" data-status={presented.display} aria-hidden="true" />
          {i18n.t(presented.labelKey)}
        </span>
        <strong>{matterDisplayTitle(target)}</strong></div>
      <button type="button" className="matter-ghost" onClick={() => onOpen(target)}>
        {isZh ? '查看任务书' : 'View Matter'} #{target.number} <PeerIcon name="arrowRight" size={12} />
      </button>
    </div>
    <p className="matter-delivery-conclusion">{activity.body}</p>
    {rich ? <DeliveryBundle workspaceId={workspaceId} matter={matter} isZh={isZh} onOpen={onOpen} target={target} /> : null}
    <MatterEvidence i18n={i18n} owner={target.title} refs={refs} onOpen={onEvidence} context={{ workspaceId, matterId }} />
    {rich ? <footer className="matter-delivery-actions">
      <button type="button" className="matter-text-button" onClick={() => onOpen({ ...target, dossier: 'timeline' })}>
        {isZh ? '时间线' : 'Timeline'}{typeof matter.latestSeq === 'number' ? ` (${matter.latestSeq})` : ''}
      </button>
      <MatterRevisionForm workspaceId={workspaceId} matterId={matterId} revision={matter.revision}
        active={presented.lifecycle !== 'done' && presented.lifecycle !== 'cancelled' && matter.status !== 'delivered' && matter.status !== 'cancelled'}
        isZh={isZh} onAccepted={() => { /* matter_changed refreshes the card */ }} />
      <AcceptButton workspaceId={workspaceId} matter={matter} isZh={isZh} onOpen={() => onOpen(target)} />
    </footer> : null}
  </article>;
}

function DeliveryBundle({ workspaceId, matter, isZh, onOpen, target }: {
  workspaceId: string; matter: Matter; isZh: boolean; target: MatterTarget;
  onOpen: (matter: MatterTarget) => void;
}) {
  const report = matter.latestReportArtifact;
  const summary = matter.diffSummary;
  const ready = summary?.diffStatus === 'ready' || summary?.diffStatus === 'ok';
  return <>
    {report ? <button type="button" className="matter-report-chip" onClick={() => onOpen({ ...target, dossier: 'report' })}>
      <PeerIcon name="fileText" size={13} />
      <span className="matter-report-chip-name">{report.relativePath.split('/').at(-1) || 'report.md'}</span>
      <span className="matter-report-chip-size">{formatBytes(report.bytes)}</span>
      <span className="matter-report-chip-cta">{isZh ? '查看完整报告' : 'Open the full report'} <PeerIcon name="arrowRight" size={12} /></span>
    </button> : null}
    <DiffFold workspaceId={workspaceId} matter={matter} isZh={isZh} ready={ready}
      onOpen={path => onOpen({ ...target, dossier: 'diff', diffPath: path })} />
  </>;
}

function DiffFold({ workspaceId, matter, isZh, ready, onOpen }: {
  workspaceId: string; matter: Matter; isZh: boolean; ready: boolean; onOpen: (path?: string) => void;
}) {
  const summary = matter.diffSummary;
  const [open, setOpen] = useState(false);
  const [files, setFiles] = useState<readonly DiffFileView[] | null>(null);
  const [note, setNote] = useState('');
  async function toggle() {
    const next = !open;
    setOpen(next);
    if (!next || files || !ready) return;
    try {
      const loaded = await readMatterArtifact(offset => clientApi.projectMatter({
        method: 'read_artifact', workspaceId, matterId: matter.matterId,
        relativePath: matter.latestDiffArtifact?.relativePath || 'diff.json', offset, maxBytes: 64 * 1024,
      }));
      setFiles(parseDiffDocument(loaded.text).files);
    } catch (error) {
      setNote(error instanceof Error ? error.message : 'MATTER_UNAVAILABLE');
    }
  }
  if (!summary) return null;
  if (!ready || summary.filesChanged === 0) return <p className="matter-diff-note" role="status">{isZh ? '本次任务未修改代码仓库' : 'This task did not change the repository.'}</p>;
  return <div className="matter-diff-card">
    <button type="button" className="matter-diff-summary" aria-expanded={open} onClick={() => void toggle()}>
      <span className="matter-diff-summary-label"><PeerIcon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
        {isZh ? `${summary.filesChanged} 个已更改的文件` : `${summary.filesChanged} changed files`}</span>
      <span className="matter-diff-summary-stats">
        <span className="matter-diff-stat" data-diff-line="add">+{summary.insertions}</span>
        <span className="matter-diff-stat" data-diff-line="del">-{summary.deletions}</span>
      </span>
    </button>
    {open ? <div className="matter-diff-files">
      {note ? <p role="status">{note}</p> : null}
      {files?.map(file => <button key={file.path} type="button" onClick={() => onOpen(file.path)}>
        <span className="matter-diff-mark" data-diff-status={file.status.slice(0, 1)}>{file.status.slice(0, 1)}</span>
        <span className="matter-diff-path">{file.path}</span>
        <span className="matter-diff-stat" data-diff-line="add">{file.insertions === undefined ? '' : `+${file.insertions}`}</span>
        <span className="matter-diff-stat" data-diff-line="del">{file.deletions === undefined ? '' : `-${file.deletions}`}</span>
        <PeerIcon name="chevronRight" size={12} />
      </button>)}
    </div> : null}
  </div>;
}

function AcceptButton({ workspaceId, matter, isZh, onOpen }: {
  workspaceId: string; matter: Matter; isZh: boolean; onOpen: () => void;
}) {
  const [note, setNote] = useState('');
  const [busy, setBusy] = useState(false);
  if (matter.status === 'delivered' || matter.lifecycleState === 'done' || matter.lifecycleState === 'cancelled' || matter.status === 'cancelled') return null;
  async function accept() {
    if (busy) return;
    setBusy(true);
    setNote('');
    try {
      const preview = await clientApi.projectMatter({ method: 'close_preview', workspaceId, matterId: matter.matterId });
      if (!preview.ok) { setNote(preview.code); return; }
      if (preview.closingBlockers.length) {
        setNote(isZh ? '还有未完成的结项条件，已打开任务书。' : 'Closing still has requirements. The Matter is open.');
        onOpen();
        return;
      }
      const closed = await clientApi.projectMatter({
        method: 'close', workspaceId, matterId: matter.matterId, revision: preview.revision,
        briefRevision: preview.briefRevision, operationId: `close-${crypto.randomUUID()}`,
      });
      if (!closed.ok) setNote(closed.code);
    } catch {
      setNote('MATTER_UNAVAILABLE');
    } finally {
      setBusy(false);
    }
  }
  return <div className="matter-delivery-accept">
    <button type="button" className="matter-solid" disabled={busy} onClick={() => void accept()}>{isZh ? '验收通过' : 'Accept'}</button>
    {note ? <p role="status">{note}</p> : null}
  </div>;
}
