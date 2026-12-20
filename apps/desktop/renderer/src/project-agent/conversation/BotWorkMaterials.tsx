import { useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { Overlay } from '../../app/components/Overlay';
import { CraftedObjectIcon, resolveCraftedObjectKind, PeerIcon } from '../../ui/icons';
import { useResourceWorkspaceActions, useResourceWorkspaceOwner } from '../../workbench/ResourceWorkspaceContext';
import { DiffViewer } from '../../workbench/file-preview/DiffViewer';
import type { BotDocumentReference } from '@peer-agent/protocol';
import type { BotWorkMaterial } from '../state/botWorkPanelState';

export function BotWorkMaterials({ materials, i18n, onOpenTask }: {
  readonly materials: readonly BotWorkMaterial[];
  readonly i18n: I18nRuntime;
  readonly onOpenTask: (sessionId: string) => void;
}) {
  const actions = useResourceWorkspaceActions();
  const owner = useResourceWorkspaceOwner();
  const [preview, setPreview] = useState<BotWorkMaterial | null>(null);
  const trigger = useRef<HTMLElement | null>(null);
  const canOpen = (material: BotWorkMaterial) => Boolean(material.reference && owner?.ready
    && owner.workspaceId === material.reference.workspaceId);
  const openFile = (reference: BotDocumentReference) => actions?.openReference(reference, { literalPath: true, fileClick: {} });
  const open = (material: BotWorkMaterial, element: HTMLButtonElement) => {
    trigger.current = element;
    if (material.reference && !material.preview && canOpen(material)) openFile(material.reference);
    else setPreview(material);
  };
  return <>
    <ul className="bot-work-panel-materials">
      {materials.map(material => <li key={material.id}><button type="button" className="bot-work-panel-material"
        title={material.reference?.path ?? material.label}
        data-document-preview-open={material.preview ? undefined : material.reference?.path}
        onClick={event => open(material, event.currentTarget)}>
        {material.preview?.kind === 'image' ? <img className="bot-work-panel-thumbnail" src={material.preview.dataUrl} alt="" loading="lazy" />
          : <CraftedObjectIcon kind={resolveCraftedObjectKind(material.reference?.path ?? material.label, material.kind)} size={32} />}
        <span className="bot-work-panel-material-copy"><strong>{material.label}</strong>
          <span>{i18n.t(`projectAgent.workPanel.${material.kind}`)} · {i18n.t(`projectAgent.workPanel.${material.source}`)}</span>
          {material.sourceLabel ? <span>{material.sourceLabel}</span> : null}
        </span><PeerIcon name="chevronRight" size={12} />
      </button></li>)}
    </ul>
    {preview ? <Overlay ariaLabel={preview.label} panelClassName={`bot-work-material-preview${preview.preview?.kind === 'code' ? ' is-code' : ''}`} restoreFocusRef={trigger} onClose={() => setPreview(null)}>
      {({ requestClose }) => <>
        <header><h2>{preview.label}</h2><button type="button" className="pa-overlay-close" aria-label={i18n.t('resources.close')} onClick={requestClose}><PeerIcon name="close" size={16} /></button></header>
        {preview.preview?.kind === 'code' ? <p>{i18n.t('projectAgent.workPanel.savedCodeChanges')}</p> : null}
        {preview.sourceLabel ? <p>{i18n.t('projectAgent.workPanel.source', { name: preview.sourceLabel })}</p> : null}
        {preview.preview?.kind === 'image' ? <img src={preview.preview.dataUrl} alt={preview.label} />
          : preview.preview?.kind === 'code' ? <div className="bot-work-material-code" role="region" tabIndex={0}
            aria-label={i18n.t('projectAgent.workPanel.savedCodeChanges')}>
            <DiffViewer diffText={preview.preview.diffLines.join('\n')} showFileHeaders={false} isZh={i18n.locale === 'zh-CN'} />
          </div>
          : <p role="status">{i18n.t(preview.reference && !canOpen(preview) ? 'projectAgent.workPanel.scopeUnavailable' : 'projectAgent.workPanel.previewMissing')}</p>}
        <p>{i18n.t(preview.preview?.kind === 'code' ? 'projectAgent.workPanel.savedCodeHint' : 'resources.previewOnly')}</p>
        <footer>
          {preview.reference && canOpen(preview) ? <button type="button" className="ui-button" data-document-preview-open={preview.reference.path} onClick={() => { openFile(preview.reference!); setPreview(null); }}>{i18n.t('projectAgent.workPanel.currentFile')}</button> : null}
          {preview.sessionId ? <button type="button" className="ui-button" onClick={() => { onOpenTask(preview.sessionId!); setPreview(null); }}>{i18n.t('projectAgent.workPanel.sourceTask')}</button> : null}
        </footer>
      </>}
    </Overlay> : null}
  </>;
}
