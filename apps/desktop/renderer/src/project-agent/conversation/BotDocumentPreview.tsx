import type { BotDocumentReference } from '@peer-agent/protocol';
import { useMemo, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { DocumentPreviewContext } from '../../chat/components/markdown/DocumentPreviewContext';
import { resolveBotResourceDisplay } from '../state/botResourceReference';
import { useResourceWorkspace } from '../../workbench/ResourceWorkspaceContext';
import type { ResourceDetailRef } from '../../workbench/resourceDetailState';

/** Human navigation adapter. The host resolves scope; the resource workspace owns presentation. */
export function BotDocumentPreview({ workspaceId, i18n, children, task, fromDetail }: {
  readonly workspaceId: string; readonly i18n: I18nRuntime; readonly children: ReactNode; readonly task?: BotDocumentReference['task'];
  readonly fromDetail?: ResourceDetailRef;
}) {
  const workspace = useResourceWorkspace();
  const adapter = useMemo(() => ({
    explicitFilePreview: !!workspace?.documentPreviewAccess,
    resolve: (path: string) => resolveBotResourceDisplay(path, []),
    label: i18n.locale.startsWith('zh') ? '在工作区打开' : 'Open in workspace',
    locateLabel: i18n.locale.startsWith('zh') ? '查找文件位置' : 'Find file location',
    locate: (path: string, candidates?: readonly string[]) => task ? workspace?.openReference({ workspaceId, path, task }, { fromDetail }) : workspace?.locate(path, candidates),
    open: (path: string, trigger: HTMLElement, messageId?: string) => workspace?.openReference(
      { workspaceId, path, ...(task ? { task } : {}) },
      { fromDetail, ...(trigger?.hasAttribute('data-document-preview-open') ? { fileClick: { messageId } } : {}) }),
    openUrl: (url: string) => workspace?.openUrl(url, fromDetail),
  }), [workspace, workspaceId, i18n.locale, task?.sessionId, task?.planId, fromDetail]);
  return <DocumentPreviewContext.Provider value={adapter}>{children}</DocumentPreviewContext.Provider>;
}
