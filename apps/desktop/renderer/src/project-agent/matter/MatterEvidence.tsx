import type { I18nRuntime } from '@peer-agent/i18n';
import type { EvidenceSourceDescription, MatterRun, ProjectAgentEvidenceReadRequest } from '@peer-agent/protocol';
import { CraftedObjectIcon, PeerIcon, resolveCraftedObjectKind, type CraftedObjectKind } from '../../ui/icons';
import { evidenceLabel, evidenceTime } from '../drawer/EvidenceView';
import { useEvidenceSources } from '../conversation/useEvidenceSources';
import {
  filterHumanTimelineEvidenceRefs,
  hasCommonEvidenceFileExtension,
  isHttpEvidenceUrl,
  isReadableEvidencePathOrUrl,
} from './timelineEvidence';

type MatterEvidenceTask = { sessionId: string; planId: string; followUpEpoch: number };
export type OpenMatterEvidence = (ref: string, turnId?: string, task?: MatterEvidenceTask) => void;

export function matterEvidenceTask(run: MatterRun | undefined): MatterEvidenceTask | undefined {
  if (!run?.planId) return;
  return { sessionId: run.sessionId, planId: run.planId, followUpEpoch: run.followUpEpoch };
}

export function isRenderableMatterEvidence(
  ref: string,
  source: EvidenceSourceDescription | undefined,
): boolean {
  return isReadableEvidencePathOrUrl(ref) || Boolean(source?.browserCapsule);
}

function evidenceCardTitle(
  ref: string,
  source: EvidenceSourceDescription | undefined,
  i18n: I18nRuntime,
): string {
  const value = ref.trim();
  if (isHttpEvidenceUrl(value)) return value;
  const schemeIndex = value.indexOf('://');
  const body = schemeIndex >= 0 ? value.slice(schemeIndex + 3) : value;
  if (body.includes('/') || body.includes('\\')) {
    const basename = body.split(/[\\/]/).filter(Boolean).at(-1);
    if (basename) return basename;
  }
  if (hasCommonEvidenceFileExtension(body)) return body;
  return evidenceLabel(source, i18n);
}

export function MatterObjectCard({ kind, title, meta, iconSize, onOpen }: {
  kind: CraftedObjectKind; title: string; meta: string; iconSize?: number; onOpen?: () => void;
}) {
  const body = <><CraftedObjectIcon kind={kind} size={iconSize} /><span className="matter-object-copy">
    <strong>{title}</strong><small>{meta}</small></span>{onOpen && <PeerIcon name="arrowUpRight" size={14} />}</>;
  return onOpen ? <button type="button" className="matter-evidence" title={title} onClick={onOpen}>{body}</button>
    : <span className="matter-evidence" title={title}>{body}</span>;
}

export function MatterEvidence({ refs, onOpen, owner, i18n, context }: {
  i18n: I18nRuntime; owner: string; refs: readonly string[]; onOpen?: (reference: string) => void;
  context: ProjectAgentEvidenceReadRequest['context'];
}) {
  const visible = filterHumanTimelineEvidenceRefs(refs);
  const sources = useEvidenceSources(visible, context);
  const byRef = new Map((sources.value ?? []).map(source => [source.evidenceRef, source]));
  const renderable = visible.filter(ref => isRenderableMatterEvidence(ref, byRef.get(ref)));
  return renderable.length ? <div className="matter-object-grid">{renderable.map(ref => {
    const source = byRef.get(ref);
    const title = evidenceCardTitle(ref, source, i18n);
    const kindHint = source?.toolName || (source?.browserCapsule ? 'screenshot' : isHttpEvidenceUrl(ref) ? 'browser' : undefined);
    return <MatterObjectCard key={ref} kind={resolveCraftedObjectKind(title, kindHint)} title={title}
      meta={[owner, evidenceTime(source?.createdAt, i18n)].filter(Boolean).join(' · ')} onOpen={onOpen && (() => onOpen(ref))} />;
  })}</div> : null;
}

export function MatterSettledEvidence({ refs, onOpen, owner, i18n, context, traceLabel, onTrace }: {
  i18n: I18nRuntime; owner: string; refs: readonly string[]; onOpen?: (reference: string) => void;
  context: ProjectAgentEvidenceReadRequest['context']; traceLabel: string; onTrace?: () => void;
}) {
  return <>
    <MatterEvidence refs={refs} onOpen={onOpen} owner={owner} i18n={i18n} context={context} />
    {onTrace ? <button type="button" className="matter-text-button matter-trace-button" onClick={onTrace}>
      <PeerIcon name="terminal" size={13} /><span>{traceLabel}</span>
    </button> : null}
  </>;
}
