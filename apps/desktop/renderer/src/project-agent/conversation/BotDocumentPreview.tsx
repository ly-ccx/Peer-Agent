import type { BotDocumentReference } from '@peer-agent/protocol';
import { useMemo, useRef, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { DocumentPreviewContext } from '../../chat/components/markdown/DocumentPreviewContext';
import { resolveBotResourceDisplay } from '../state/botResourceReference';
import { useResourcePreviewAccess, useResourceWorkspaceActions } from '../../workbench/ResourceWorkspaceContext';
import type { ResourceDetailRef } from '../../workbench/resourceDetailState';

/** Human navigation adapter. The host resolves scope; the resource workspace owns presentation. */
export function BotDocumentPreview({ workspaceId, i18n, children, task, fromDetail }: {
  readonly workspaceId: string; readonly i18n: I18nRuntime; readonly children: ReactNode; readonly task?: BotDocumentReference['task'];
  readonly fromDetail?: ResourceDetailRef;
}) {
  const actions = useResourceWorkspaceActions();
  const hasPreviewAccess = useResourcePreviewAccess();
  const actionsRef = useRef(actions);
  const taskRef = useRef(task);
  const detailRef = useRef(fromDetail);
  actionsRef.current = actions;
  taskRef.current = task;
  detailRef.current = fromDetail;
  const adapter = useMemo(() => ({
    explicitFilePreview: hasPreviewAccess,
    resolve: (path: string) => resolveBotResourceDisplay(path, []),
    label: i18n.locale.startsWith('zh') ? '在工作区打开' : 'Open in workspace',
    locateLabel: i18n.locale.startsWith('zh') ? '查找文件位置' : 'Find file location',
    locate: (path: string, candidates?: readonly string[]) => {
      const currentTask = taskRef.current;
      const detail = detailRef.current;
      if (currentTask) actionsRef.current?.openReference({ workspaceId, path, task: currentTask }, { fromDetail: detail });
      else actionsRef.current?.locate(path, candidates);
    },
    open: (path: string, trigger: HTMLElement, messageId?: string) => {
      const currentTask = taskRef.current;
      actionsRef.current?.openReference(
        { workspaceId, path, ...(currentTask ? { task: currentTask } : {}) },
        { fromDetail: detailRef.current, ...(trigger?.hasAttribute('data-document-preview-open') ? { fileClick: { messageId } } : {}) });
    },
    openUrl: (url: string) => actionsRef.current?.openUrl(url, detailRef.current),
  }), [hasPreviewAccess, workspaceId, i18n.locale]);
  return <DocumentPreviewContext.Provider value={adapter}>{children}</DocumentPreviewContext.Provider>;
}
