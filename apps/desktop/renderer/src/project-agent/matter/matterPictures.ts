import type { MatterDeliverable } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { useResourceRead } from '../../ui/resources/useResourceState';

export interface MatterShot {
  id: string;
  name: string;
  dataUrl?: string;
  load?: () => Promise<string>;
}

/** Only Core-resolved bytes and saved Evidence previews can become gallery images. */
export function useMatterPictures(workspaceId: string, matterId: string, revision: number,
  images: readonly MatterDeliverable[], evidenceRefs: readonly string[]) {
  const identity = JSON.stringify([workspaceId, matterId, revision, images.map(item => [item.deliverableId, item.candidateVersion]), evidenceRefs]);
  return useResourceRead(identity, async () => {
    const shots: MatterShot[] = [];
    const seen = new Set<string>();
    const savedRefs = new Set(evidenceRefs);
    for (const item of images) {
      const load = async () => {
        const result = await clientApi.projectMatter({ method: 'resolve_deliverable', workspaceId, matterId, deliverableId: item.deliverableId });
        if (!result.ok || !result.dataUrl?.startsWith('data:image/')) throw Error('IMAGE_UNAVAILABLE');
        return result.dataUrl;
      };
      // Hidden slides are revalidated when opened. Keep at most four full-size thumbnails in memory.
      const verifyNow = shots.length < 4 || item.kind !== 'screenshot';
      const resolved = verifyNow ? await load().catch(() => undefined) : undefined;
      if (verifyNow && !resolved) {
        if (typeof item.sourceRef.evidenceRef === 'string') savedRefs.add(item.sourceRef.evidenceRef);
        continue;
      }
      const dataUrl = shots.length < 4 ? resolved : undefined;
      shots.push({ id: item.deliverableId, name: item.label, load, dataUrl });
      if (typeof item.sourceRef.artifactRef === 'string') seen.add(item.sourceRef.artifactRef);
    }
    for (const ref of savedRefs) {
      const result = await clientApi.projectAgentReadEvidence({ evidenceRef: ref, context: { workspaceId, matterId } }).catch(() => null);
      if (!result?.ok || result.deliveryStatus !== 'available') continue;
      for (const delivery of result.deliveries ?? []) {
        if (delivery.kind === 'interactive' || delivery.savedPreview?.kind !== 'image' || seen.has(delivery.artifactRef)) continue;
        seen.add(delivery.artifactRef);
        shots.push({ id: delivery.artifactRef, name: delivery.label, dataUrl: delivery.savedPreview.dataUrl });
      }
    }
    return shots;
  }, images.length + evidenceRefs.length > 0);
}
