import { useState } from 'react';
import type { BotDocumentReference, ConfirmedGitDocumentRevision } from '@peer-agent/protocol';
import { isImeKey } from '../chat/state/compositionGuard';
import { useResourceWorkspace } from './ResourceWorkspaceContext';
import { normalizeDocumentRevision } from './documentRevisionState';
import { PeerIcon } from '../ui/icons';

export function DocumentHistoryTools({ reference, path, confirmed, isZh, hidden = false }: {
  readonly reference: BotDocumentReference; readonly path: string;
  readonly confirmed?: ConfirmedGitDocumentRevision; readonly isZh: boolean;
  readonly hidden?: boolean;
}) {
  const workspace = useResourceWorkspace();
  const [commit, setCommit] = useState('');
  const revision = reference.revision;
  const requested = normalizeDocumentRevision({ kind: 'git', commit: commit.trim() });
  return <details className="resource-document-history-popover" hidden={hidden}
    onBlur={event => {
      if (!event.currentTarget.contains(event.relatedTarget)) event.currentTarget.open = false;
    }} onKeyDown={event => {
      if (event.key !== 'Escape' || !event.currentTarget.open || isImeKey(event.nativeEvent)) return;
      event.preventDefault();
      event.stopPropagation();
      event.currentTarget.open = false;
      event.currentTarget.querySelector('summary')?.focus();
    }}>
    <summary title={isZh ? '查看 Git 历史版本' : 'Read a historical Git version'}>
      <PeerIcon name="history" size={13} strokeWidth={1.5} />{isZh ? '历史' : 'History'}
    </summary>
    <div className="resource-document-history-panel">
      {revision ? <>
        <code title={confirmed?.commit ?? revision.commit}>{confirmed?.commit ?? revision.commit}</code>
        <button type="button" className="ui-button is-compact" onClick={() => workspace?.openReference({ workspaceId: reference.workspaceId,
          path, ...(reference.task ? { task: reference.task } : {}), ...(!confirmed && reference.relativeTo ? { relativeTo: reference.relativeTo } : {}) })}>
          {isZh ? '打开当前文件' : 'Open current file'}
        </button>
      </> : <form onSubmit={event => { event.preventDefault(); if (requested) workspace?.openReference({
        workspaceId: reference.workspaceId, path, ...(reference.task ? { task: reference.task } : {}),
        ...(reference.relativeTo ? { relativeTo: reference.relativeTo } : {}), revision: requested,
      }); }}>
        <label>
          {isZh ? '完整提交 SHA' : 'Full commit SHA'}
          <input className="ui-input" value={commit} onChange={event => setCommit(event.target.value)} maxLength={128}
            autoComplete="off" spellCheck={false}
            onKeyDown={event => { if (event.key === 'Enter' && isImeKey(event.nativeEvent)) event.preventDefault(); }} />
        </label>
        <button type="submit" className="ui-button is-compact" disabled={!requested}>{isZh ? '打开历史版本' : 'Open historical version'}</button>
      </form>}
    </div>
  </details>;
}
