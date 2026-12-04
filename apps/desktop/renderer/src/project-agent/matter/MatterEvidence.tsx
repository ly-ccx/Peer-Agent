import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../../ui/icons';
import { evidenceLabel, evidenceTime } from '../drawer/EvidenceView';
import { useEvidenceSources } from '../conversation/useEvidenceSources';

export function MatterEvidence({ refs, onOpen, labels, owner, i18n }: { i18n: I18nRuntime; labels?: ReadonlyMap<string, string>; owner: string; refs: readonly string[]; onOpen?: (reference: string) => void }) {
  const sources = useEvidenceSources(refs.filter(ref => !labels?.has(ref)));
  const byRef = new Map((sources.value ?? []).map(source => [source.evidenceRef, source]));
  return refs.length ? <div className="matter-actions">{refs.map(ref => {
    const source = byRef.get(ref);
    const filename = ref.includes('/') || ref.includes('\\') ? ref.split(/[\\/]/).filter(Boolean).at(-1) : undefined;
    const label = labels?.get(ref) || filename || evidenceLabel(source, i18n);
    const stamp = evidenceTime(source?.createdAt, i18n);
    const content = <><PeerIcon name="fileText" size={14} /><span>{label}</span><small>{[owner, stamp].filter(Boolean).join(' · ')}</small></>;
    return onOpen ? <button type="button" key={ref} className="matter-evidence" title={ref} onClick={() => onOpen(ref)}>{content}</button>
      : <span key={ref} className="matter-evidence" title={ref}>{content}</span>;
  })}</div> : null;
}
