import type { ReactNode } from 'react';
import { ChoiceStrip } from '../ui/forms/ChoiceStrip';
import type { WorkbenchFileMode } from './documentSessionState';
import { adapterModeUnavailable } from './file-preview/documentAdapterState';
import { detectFileKind } from './file-preview/fileTypes';

/** Fixed document controls. The reading canvas owns the document metadata. */
export function ResourceDocumentHeader({ path, historical, mode, idPrefix, isZh, onModeChange, actions, history }: {
  readonly path: string; readonly historical: boolean;
  readonly mode: WorkbenchFileMode; readonly idPrefix: string; readonly isZh: boolean;
  readonly onModeChange: (mode: WorkbenchFileMode) => void;
  readonly actions: ReactNode; readonly history: ReactNode;
}) {
  const kind = detectFileKind(path);
  return <header className="resource-document-header">
      <ChoiceStrip value={mode} label={isZh ? '文档模式' : 'Document mode'} idPrefix={idPrefix} panelId={`${idPrefix}-panel`}
        className="resource-document-modes" itemClassName="resource-document-mode" onChange={onModeChange}
        options={(['preview', 'source', 'diff'] as const).map(value => ({ value,
          label: value === 'preview' ? (isZh ? '正文' : 'Preview') : value === 'source' ? (isZh ? '源码' : 'Source') : 'Diff',
          disabled: adapterModeUnavailable(path, value) || historical && value === 'diff',
          title: value === 'preview' && adapterModeUnavailable(path, value) ? (isZh ? '此格式仅提供只读源码。' : 'Only read-only source is available for this format.')
            : kind === 'image' && value === 'source' ? (isZh ? '图片不提供文本源码。' : 'Images have no text source view.')
            : historical && value === 'diff' ? (isZh ? '历史正文只读；请从提交比较查看差异。' : 'Historical content is read-only. Use a commit comparison for differences.') : undefined,
        }))} />
    <div className="resource-document-actions">
      {history}
      {history && actions ? <span className="resource-document-actions-divider" aria-hidden="true" /> : null}
      {actions}
    </div>
  </header>;
}
