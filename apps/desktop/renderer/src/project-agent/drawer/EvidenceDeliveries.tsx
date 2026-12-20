import type { EvidenceDelivery } from '@peer-agent/protocol';
import { MotionDetails } from '../../app/components/MotionDetails';
import { CraftedObjectIcon, resolveCraftedObjectKind, PeerIcon } from '../../ui/icons';
import { useResourceWorkspace } from '../../workbench/ResourceWorkspaceContext';
import { DeliveryHistory } from '../../workbench/DeliveryHistory';
import type { ResourceDetailRef } from '../../workbench/resourceDetailState';

export function EvidenceDeliveries({ deliveries, isZh, fromDetail }: {
  readonly deliveries: readonly EvidenceDelivery[]; readonly isZh: boolean; readonly fromDetail?: ResourceDetailRef;
}) {
  const workspace = useResourceWorkspace();
  if (!deliveries.length) return null;
  return <MotionDetails className="bot-inspect-technical resource-evidence-deliveries">
    <summary><PeerIcon name="chevronRight" size={12} />{isZh ? '本次交付' : 'Deliveries'}</summary>
    {deliveries.map(delivery => <article key={JSON.stringify([delivery.evidenceRef, delivery.artifactRef])}>
      <h4><CraftedObjectIcon kind={resolveCraftedObjectKind(delivery.kind === 'interactive' ? delivery.label : delivery.reference?.path ?? delivery.label, delivery.kind)} size={32} />{delivery.label}</h4>
      <DeliveryHistory delivery={delivery} isZh={isZh} />
      <button type="button" className="ui-button is-compact" disabled={!workspace?.ready || delivery.kind !== 'interactive' && !delivery.reference}
        data-document-preview-open={delivery.kind !== 'interactive' ? delivery.reference?.path : undefined}
        onClick={() => workspace?.openDelivery(delivery, { fromDetail, explicit: true })}>
        {delivery.kind === 'interactive' ? (isZh ? '打开交互结果' : 'Open interactive result') : (isZh ? '打开当前文件' : 'Open current file')}</button>
      {!workspace?.ready && <p className="resource-source-label">{isZh ? '工作区尚未就绪' : 'The workspace is not ready yet'}</p>}
      {delivery.kind !== 'interactive' && !delivery.reference ? <p className="resource-source-label">{isZh ? '未保存可核对的文件位置。' : 'No verifiable file location was saved.'}</p> : null}
    </article>)}
  </MotionDetails>;
}
