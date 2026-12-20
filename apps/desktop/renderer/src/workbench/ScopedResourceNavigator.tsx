import { OpenResourceWindowButton } from './OpenResourceWindowButton';
import { useCallback, useRef, useState } from 'react';
import { ChoiceStrip } from '../ui/forms/ChoiceStrip';
import { useWorkbench } from './WorkbenchContext';
import { EMPTY_DIRECTORY_SESSION, directoryReadingKey, rememberDirectoryReading, type DirectoryReading } from './directorySessionState';
import { updateDirectoryTabReference } from './directoryTabSessionState';
import { clientApi } from '../clientApi';
import { useResourceRead } from '../ui/resources/useResourceState';
import { useResourceWorkspace } from './ResourceWorkspaceContext';
import { FilesView } from './views/FilesView';
import { ResourceChanges } from './ResourceChanges';
import { PeerIcon } from '../ui/icons';

function sourceReadError(status: string | undefined, isZh: boolean): string {
  const messages: Record<string, readonly [string, string]> = {
    permission_denied: ['当前没有读取此来源的权限。', 'Reading this source is not permitted.'],
    scope_denied: ['此来源超出当前允许的访问范围。', 'This source is outside the permitted scope.'],
    not_found: ['找不到此来源，请检查项目或知识库的位置。', 'This source was not found. Check the project or knowledge location.'],
    workspace_unavailable: ['当前项目或知识库不可用，请检查其位置后重试。', 'The project or knowledge source is unavailable. Check its location and retry.'],
    invalid_path: ['来源路径无效，请重新选择。', 'This source path is invalid. Choose another source.'],
  };
  return messages[status ?? '']?.[isZh ? 0 : 1] ?? (isZh ? '暂时无法读取此来源，请重试。' : 'Unable to read this source. Please retry.');
}

/**
 * tabbed=false：辅助导航面板（单例，按 workspace 记忆 source 与阅读位置；ADR 125 后不再接收目录意图）。
 * tabbed=true（ADR 125）：目录标签内容，根跟随活跃目录标签的引用，标签内导航改写该标签引用。
 */
export function ScopedResourceNavigator({ isZh, changes = false, tabbed = false, active }: { readonly isZh: boolean; readonly changes?: boolean; readonly tabbed?: boolean; readonly active: boolean }) {
  const workspace = useResourceWorkspace();
  const { directorySessions, setDirectorySession, directoryTabs, setDirectoryTabSession } = useWorkbench();
  const capture = useRef<(() => DirectoryReading | undefined) | null>(null);
  const [actionHost, setActionHost] = useState<HTMLDivElement | null>(null);
  const bindCapture = useCallback((next: () => DirectoryReading | undefined) => { capture.current = next; return () => { if (capture.current === next) capture.current = null; }; }, []);
  const workspaceId = workspace?.owner?.workspaceId ?? '';
  const session = directorySessions[workspaceId] ?? EMPTY_DIRECTORY_SESSION;
  const [changesSource, setChangesSource] = useState('.');
  const directoryTab = tabbed ? directoryTabs.tabs.find(tab => tab.id === directoryTabs.activeTabId) ?? null : null;
  const task = changes ? undefined : tabbed ? directoryTab?.reference.task : session.task;
  const invalidSource = !changes && !tabbed && session.invalidSource;
  const relativeTo = changes ? undefined : tabbed ? directoryTab?.reference.relativeTo : session.relativeTo;
  const source = changes ? changesSource : tabbed ? directoryTab?.reference.path ?? '.' : session.source;
  const setSource = useCallback((path: string, resetTask = false) => {
    if (changes) setChangesSource(path);
    else if (tabbed) {
      const tab = directoryTab;
      if (!tab) return;
      setDirectoryTabSession(current => updateDirectoryTabReference(current, tab.id, { kind: 'directory', workspaceId: tab.reference.workspaceId, path,
        ...(resetTask ? {} : tab.reference.task ? { task: tab.reference.task } : {}),
        ...(resetTask ? {} : tab.reference.relativeTo ? { relativeTo: tab.reference.relativeTo } : {}) }));
    }
    else setDirectorySession(workspaceId, current => ({ ...current, source: path, relativeTo: undefined, ...(resetTask ? { task: undefined, invalidSource: undefined } : {}) }));
  }, [changes, tabbed, directoryTab, setDirectoryTabSession, workspaceId, setDirectorySession]);
  const rememberReading = useCallback((reading: DirectoryReading) => {
    setDirectorySession(workspaceId, current => rememberDirectoryReading(current, reading));
  }, [workspaceId, setDirectorySession]);
  const reference = { workspaceId, path: source, ...(task ? { task } : {}), ...(relativeTo ? { relativeTo } : {}), kind: 'directory' as const, metadataOnly: true };
  const metadata = useResourceRead(JSON.stringify(reference), () => clientApi.readFile('', undefined, undefined, reference), active && !!workspace?.ready && !invalidSource);
  const ready = !invalidSource && !!workspace?.ready && !metadata.error && metadata.value?.ok && metadata.value.metadataOnly && metadata.value.resolvedPath;
  const allowedRoot = metadata.value?.ok ? metadata.value.resolvedFrom : undefined;
  const relative = ready && allowedRoot && ready.replace(/\\/g, '/').startsWith(`${allowedRoot.replace(/\\/g, '/').replace(/\/$/, '')}/`)
    ? ready.replace(/\\/g, '/').slice(allowedRoot.replace(/\\/g, '/').replace(/\/$/, '').length + 1).split('/') : [];
  if (tabbed && !directoryTab) return null;
  const sourceSegment = !task && (source === '.' || source === 'Peer-Knowledge') ? source : 'custom';
  const filesLive = !changes && Boolean(ready);
  const recheckLabel = isZh ? '重新核对来源' : 'Recheck source';
  const openWindow = filesLive && typeof ready === 'string' ? <OpenResourceWindowButton isZh={isZh} request={() => { const reading = capture.current?.(); return { resource: { kind: 'directory', reference: { workspaceId, path: ready, kind: 'directory', ...(task ? { task } : {}) } },
    ...(reading ? { navigation: { top: reading.top, left: reading.left, expanded: reading.expanded, ...(reading.selected ? { selected: reading.selected } : {}), filter: reading.filter } } : {}) }; }} /> : null;
  return <div className="resource-navigator">
    <div className="resource-source-picker">
      <ChoiceStrip<'.' | 'Peer-Knowledge' | 'custom'> value={sourceSegment} label={isZh ? '来源' : 'Source'}
        className="resource-source-segments" itemClassName="resource-source-segment"
        options={[{ value: '.', label: isZh ? '当前项目' : 'Project' }, { value: 'Peer-Knowledge', label: isZh ? '知识库' : 'Knowledge' }]}
        onChange={next => { if (next !== 'custom') setSource(next, true); }} />
      <div className="resource-source-actions" ref={setActionHost}>
        {!filesLive ? <button type="button" className="workbench-files-toolbar-btn resource-source-icon" disabled={!!invalidSource}
          aria-label={recheckLabel} title={recheckLabel} onClick={() => { if (!invalidSource) void metadata.reload(); }}>
          <PeerIcon name="refresh" size={14} />
        </button> : null}
      </div>
    </div>
    {!changes && ready && allowedRoot ? <nav className="resource-directory-breadcrumbs" aria-label={isZh ? '目录位置' : 'Directory location'}>
      <button type="button" aria-current={relative.length === 0 ? 'location' : undefined} onClick={() => setSource(allowedRoot)}>{allowedRoot.split(/[/\\]/).filter(Boolean).at(-1) || allowedRoot}</button>
      {relative.map((part, index) => <span key={index}><PeerIcon name="chevronRight" size={11} />
        <button type="button" aria-current={index === relative.length - 1 ? 'location' : undefined}
          onClick={() => setSource(`${allowedRoot.replace(/[/\\]+$/, '')}/${relative.slice(0, index + 1).join('/')}`)}>{part}</button></span>)}
    </nav> : null}
    {invalidSource ? <p role="alert">{isZh ? '此目录的来源记录已失效。请重新从原处打开，或明确选择其他来源。' : 'The saved directory source is invalid. Reopen it from its origin or choose another source.'}</p> : metadata.loading && !metadata.loaded ? <p role="status">{isZh ? '正在核对来源…' : 'Checking source…'}</p> : ready
      ? changes ? <ResourceChanges key={ready} isZh={isZh} workspaceId={workspaceId} path={source} root={ready} active={active} />
        : <FilesView key={`${workspaceId}:${ready}:${task?.sessionId ?? ''}:${task?.planId ?? ''}`} isZh={isZh} workspacePath={ready} botWorkspaceId={workspaceId} task={task} active={active}
            embeddedInNavigator navigatorActionHost={actionHost} onRecheckSource={() => { void metadata.reload(); }} navigatorTrailing={openWindow}
            reading={session.readings.find(reading => directoryReadingKey(reading) === directoryReadingKey({ root: ready, task }))} onRememberReading={rememberReading} onReadingReady={bindCapture} />
      : metadata.loaded || metadata.error ? <p role="alert">{source}: {sourceReadError(metadata.value?.status, isZh)}</p> : null}
  </div>;
}
