import type { I18nRuntime } from '@peer-agent/i18n';
import { useEffect, useState } from 'react';
import type { MatterActivity } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { CraftedObjectIcon, PeerIcon } from '../../ui/icons';
import type { MatterTarget } from '../state/botNavigationState';
import { MatterBadge, MatterTime } from './MatterPrimitives';
import { MatterEvidence } from './MatterEvidence';
import { matterDisplayTitle } from './matterState';

export type MatterDeliveryAnchor = { matterId: string; activityId: string };

export function MatterDeliveryCard({ workspaceId, anchor, i18n, onOpen, onEvidence }: {
  workspaceId: string; anchor: MatterDeliveryAnchor; i18n: I18nRuntime;
  onOpen: (matter: MatterTarget) => void; onEvidence?: (ref: string) => void;
}) {
  const isZh = i18n.locale.startsWith('zh');
  const { matterId, activityId } = anchor;
  const [card, setCard] = useState<{ target: MatterTarget; activity: MatterActivity } | null>(null);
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
          setCard({ activity, target: { matterId, number, title } });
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
  const { target, activity } = card;
  const refs = Array.isArray(activity.payload?.evidenceRefs)
    ? [...new Set(activity.payload.evidenceRefs.filter((ref): ref is string => typeof ref === 'string'))] : [];
  return <article className="matter-delivery" data-matter-delivery={`${matterId}:${activityId}`}>
    <div className="matter-caption"><MatterTime value={activity.createdAt} isZh={isZh} /></div>
    <div className="matter-heading">
      <div className="matter-row-head"><CraftedObjectIcon kind="matter" /><MatterBadge status="delivered" isZh={isZh} /><strong>{matterDisplayTitle(target)}</strong></div>
      <button type="button" className="matter-ghost" onClick={() => onOpen(target)}>
        {isZh ? '查看任务书' : 'View Matter'} #{target.number} <PeerIcon name="arrowRight" size={12} />
      </button>
    </div>
    <p>{activity.body}</p>
    <MatterEvidence i18n={i18n} owner={target.title} refs={refs} onOpen={onEvidence} context={{ workspaceId, matterId }} />
  </article>;
}
