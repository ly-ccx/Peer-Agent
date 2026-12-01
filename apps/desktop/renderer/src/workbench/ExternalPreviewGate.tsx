import { PeerIcon } from '../ui/icons';

export function ExternalPreviewGate({ path, challenge, isZh, onConfirm }: {
  readonly path: string;
  readonly challenge: string;
  readonly isZh: boolean;
  readonly onConfirm: () => void;
}) {
  return <div className="resource-preview-gate">
    <section className="resource-preview-gate-card">
      <div className="resource-preview-gate-heading">
        <span className="resource-preview-gate-shield"><PeerIcon name="shieldAlert" size={16} strokeWidth={1.5} /></span>
        <div>
          <h3>{isZh ? '该文件位于当前工作区外' : 'This file is outside the current workspace'}</h3>
          <p>{isZh ? '允许在此窗口只读查看该文件。工作区权限保持原样。' : 'Allow read-only viewing of this file in this window. Your workspace permissions stay the same.'}</p>
        </div>
      </div>
      <code>{path}</code>
      <button className="ui-button is-primary is-compact" type="button" data-document-preview-confirm={challenge} onClick={onConfirm}>
        {isZh ? '仅只读预览此文件' : 'Preview this file read-only'}
      </button>
    </section>
  </div>;
}
