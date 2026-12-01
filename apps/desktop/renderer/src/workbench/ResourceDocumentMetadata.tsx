import { useId, useState, type ReactNode } from 'react';
import { PeerIcon } from '../ui/icons';
import { DocumentCopyButton } from './file-preview/DocumentCopyButton';
import { extension } from './file-preview/fileTypes';

export function ResourceDocumentMetadata({ path, relativePath, revision, external, delivery, isZh }: {
  readonly path: string;
  readonly relativePath?: string;
  readonly revision?: string;
  readonly external: boolean;
  readonly delivery?: ReactNode;
  readonly isZh: boolean;
}) {
  const pathId = useId();
  const deliveryId = useId();
  const [pathOpen, setPathOpen] = useState(false);
  const [deliveryOpen, setDeliveryOpen] = useState(false);
  const parts = (relativePath || path).split(/[\\/]/).filter(Boolean);
  const name = parts.pop() || path;
  const parent = relativePath ? parts.join(' / ') : parts.at(-1);
  const type = extension(path).toUpperCase();

  return <>
    <div className="resource-document-meta">
      <button type="button" className="resource-document-crumb" aria-expanded={pathOpen} aria-controls={pathId}
        title={path} onClick={() => setPathOpen(!pathOpen)}>
        {parent ? <span className="resource-document-crumb-parent">{parent} /</span> : null}
        <span>{name}</span>
      </button>
      <div className="resource-document-badges">
        {external ? <span className="resource-document-origin">{isZh ? '工作区外 · 只读' : 'Outside · Read-only'}</span> : null}
        {revision ? <span className="resource-document-origin" title={revision}>{isZh ? '历史' : 'History'} @{revision.slice(0, 7)}</span> : null}
        {type ? <span className="resource-document-format">{type}</span> : null}
        {delivery ? <button type="button" className="resource-document-delivery-toggle" aria-expanded={deliveryOpen}
          aria-controls={deliveryId} onClick={() => setDeliveryOpen(!deliveryOpen)}>
          {isZh ? '交付依据' : 'Delivery evidence'}
          <PeerIcon name={deliveryOpen ? 'chevronUp' : 'chevronDown'} size={10} />
        </button> : null}
      </div>
    </div>
    <div id={pathId} hidden={!pathOpen} className="resource-document-path-card">
      <code>{path}</code>
      <DocumentCopyButton content={path} className="resource-document-copy"
        label={isZh ? '复制路径' : 'Copy path'} copiedLabel={isZh ? '已复制' : 'Copied'} failedLabel={isZh ? '复制失败' : 'Copy failed'} />
    </div>
    {delivery ? <div id={deliveryId} className="resource-document-delivery-disclosure" data-open={deliveryOpen} inert={!deliveryOpen}>
      <div>{delivery}</div>
    </div> : null}
  </>;
}
