import { useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { Matter, MatterDeliverable, MatterRun } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { Overlay } from '../../app/components/Overlay';
import { formatBytes } from '../../chat/state/format';
import { PeerIcon, resolveCraftedObjectKind } from '../../ui/icons';
import { useResourceRead } from '../../ui/resources/useResourceState';
import { MatterObjectCard, matterEvidenceTask, type OpenMatterEvidence } from './MatterEvidence';
import { filterHumanTimelineEvidenceRefs } from './timelineEvidence';
import { MatterGallery } from './MatterGallery';
import { useMatterPictures } from './matterPictures';
import { MatterRunDock } from './MatterRunDock';
import { runSession } from './MatterPrimitives';
import type { BotWorkIndex } from '../state/botWorkState';

function stringValue(value: unknown) { return typeof value === 'string' ? value : ''; }
function evidenceRef(item: MatterDeliverable) { return stringValue(item.sourceRef.evidenceRef); }

export function MatterObjects({ matter, workspaceId, reload, runs, workIndex, onRun, onEvidence, activityRefs, loadMore, i18n }: {
  reload: () => void; activityRefs: readonly string[]; matter: Matter; workspaceId: string; runs: readonly MatterRun[]; workIndex: BotWorkIndex;
  onRun: (run: MatterRun) => void; onEvidence: OpenMatterEvidence; loadMore?: () => void; i18n: I18nRuntime;
}) {
  const zh = i18n.locale.startsWith('zh');
  const { matterId } = matter;
  const deliveries = [matter.delivery, ...(matter.deliveryHistory ?? []).slice().reverse()].filter(row => !!row);
  // The current projection takes precedence over an archived copy, including its availability.
  const indexed = new Map<string, MatterDeliverable>();
  for (const item of [...(matter.deliverables ?? []), ...deliveries.flatMap(row => row.deliverables ?? [])]) {
    if (!indexed.has(item.deliverableId)) indexed.set(item.deliverableId, item);
  }
  const items = [...indexed.values()].filter(item => item.validity === 'available');
  const typedRefs = new Set(items.filter(item => item.kind !== 'evidence').map(evidenceRef).filter(Boolean));
  const cards = items.filter(item => item.kind !== 'evidence' || (!typedRefs.has(evidenceRef(item)) && filterHumanTimelineEvidenceRefs([evidenceRef(item)]).length === 1));
  const refs = new Set(filterHumanTimelineEvidenceRefs([...deliveries.flatMap(row => row.evidenceRefs ?? []), ...runs.flatMap(run => run.evidenceRefs ?? [])]));
  const artifacts = deliveries.flatMap(row => row.artifacts ?? []);
  const indexedRefs = new Set([...indexed.values()].map(evidenceRef));
  const legacy = [...refs].filter(ref => !indexedRefs.has(ref));
  const candidates = cards.filter(item => resolveCraftedObjectKind(item.label, item.kind) === 'screenshot');
  const fallbackRefs = [...new Set([...legacy, ...cards.filter(item => item.kind === 'evidence').map(evidenceRef)].filter(Boolean))];
  const pictures = useMatterPictures(workspaceId, matterId, matter.revision, candidates,
    filterHumanTimelineEvidenceRefs([...fallbackRefs, ...activityRefs.filter(ref => !typedRefs.has(ref))]));
  const shots = pictures.value ?? [];
  const listed = cards.filter(item => !shots.some(shot => shot.id === item.deliverableId));
  const uncited = artifacts.filter(item => !refs.has(item.ref ?? '') && !items.some(delivery =>
    (!!item.ref && delivery.sourceRef.artifactRef === item.ref) || delivery.label === (item.title || item.label || item.path)));
  const unavailable = [...indexed.values()].filter(item => item.validity !== 'available');
  const count = listed.length + legacy.length + uncited.length + unavailable.length;
  const [selected, select] = useState<string | null>(null);
  const item = selected ? indexed.get(selected) : undefined;
  const target = item?.validity === 'available' ? item : undefined;
  const previewIdentity = JSON.stringify([workspaceId, matterId, target?.deliverableId, matter.revision]);
  const preview = useResourceRead(previewIdentity, async () => {
    if (!target) throw Error('DELIVERABLE_UNAVAILABLE');
    const result = await clientApi.projectMatter({ method: 'resolve_deliverable', workspaceId, matterId, deliverableId: target.deliverableId });
    if (!result.ok) throw Error(result.code);
    return result;
  }, !!target);
  function openEvidence(ref: string, sourceRun?: MatterDeliverable['runRef']) {
    const run = sourceRun ? runs.find(row => row.sessionId === sourceRun.sessionId && row.followUpEpoch === sourceRun.followUpEpoch)
      : runs.find(row => row.evidenceRefs?.includes(ref));
    onEvidence(ref, undefined, matterEvidenceTask(run));
  }
  function open(item: MatterDeliverable) {
    if (item.kind === 'evidence' && evidenceRef(item)) openEvidence(evidenceRef(item), item.runRef);
    else select(item.deliverableId);
  }
  function metadata(item: MatterDeliverable) {
    const source = item.sourceRef;
    const bytes = source.bytes ?? (source.artifactVersion as { bytes?: number } | undefined)?.bytes
      ?? (source.toolArtifact as { bytes?: number } | undefined)?.bytes;
    const run = item.runRef && runs.find(row => row.sessionId === item.runRef?.sessionId && row.followUpEpoch === item.runRef.followUpEpoch);
    return [typeof bytes === 'number' && formatBytes(bytes), stringValue(source.repository) || stringValue(source.taskBranch),
      stringValue(source.observedState), stringValue(source.commit).slice(0, 8), (run && runSession(run, workIndex)?.title) || matter.title].filter(Boolean).join(' · ');
  }
  return <>
    <MatterRunDock workspaceId={workspaceId} reload={reload} runs={runs} workIndex={workIndex} onRun={onRun} loadMore={loadMore} i18n={i18n} />
    {count > 0 && <section className="matter-object-section">
      <div className="matter-object-grid">
        {listed.map(item => <MatterObjectCard iconSize={18} key={item.deliverableId} kind={resolveCraftedObjectKind(item.label, item.kind)}
          title={item.label} meta={metadata(item)} onOpen={() => open(item)} />)}
        {unavailable.map(item => {
          const reclaimed = item.kind === 'worktree' && runs.some(run => run.sessionId === item.runRef?.sessionId
            && run.followUpEpoch === item.runRef?.followUpEpoch && run.deliveryBinding?.worktreeCleanup?.status === 'cleaned');
          const status = reclaimed ? (zh ? '已回收' : 'Reclaimed')
            : item.validity === 'changed' ? (zh ? '来源已变更' : 'Source changed')
            : item.validity === 'pending' ? (zh ? '等待核验' : 'Awaiting verification') : (zh ? '来源不可用' : 'Source unavailable');
          return <MatterObjectCard iconSize={18} key={item.deliverableId} kind={resolveCraftedObjectKind(item.label, item.kind)} title={item.label} meta={status} />;
        })}
        {legacy.map(ref => {
          const artifact = artifacts.find(item => item.ref === ref);
          const title = artifact?.title || artifact?.label || artifact?.path || ref;
          return <MatterObjectCard iconSize={18} key={ref} kind={resolveCraftedObjectKind(title, artifact?.kind)} title={title} meta={matter.title} onOpen={() => openEvidence(ref)} />;
        })}
        {uncited.map((artifact, index) => {
          const title = artifact.title || artifact.label || artifact.path || artifact.ref || (zh ? '交付物' : 'Deliverable');
          return <MatterObjectCard iconSize={18} key={index} kind={resolveCraftedObjectKind(title, artifact.kind)} title={title} meta={matter.title} />;
        })}
      </div>
    </section>}
    <MatterGallery shots={shots} zh={zh} />
    {target && <Overlay ariaLabel={target.label} onClose={() => select(null)} panelClassName="bot-work-material-preview matter-object-preview">
      {({ requestClose }) => <>
        <header><h2>{target.label}</h2><button type="button" className="pa-overlay-close" aria-label={zh ? '关闭' : 'Close'} onClick={requestClose}><PeerIcon name="close" size={16} /></button></header>
        {preview.error ? <p role="alert">{zh ? '交付物暂时无法预览' : 'Preview unavailable'} <button onClick={() => void preview.reload()}>{zh ? '重试' : 'Retry'}</button></p>
          : !preview.value ? <p role="status">{zh ? '正在读取…' : 'Loading…'}</p>
          : <>{preview.value.url && <a href={preview.value.url} target="_blank" rel="noreferrer">{preview.value.url}</a>}
            {preview.value.dataUrl && <img src={preview.value.dataUrl} alt={target.label} />}
            <pre>{preview.value.text ?? preview.value.path ?? metadata(target)}</pre></>}
        {evidenceRef(target) && <button type="button" onClick={() => { select(null); openEvidence(evidenceRef(target), target.runRef); }}>{zh ? '查看来源证据' : 'View source evidence'}</button>}
      </>}
    </Overlay>}
  </>;
}
