import { ResourceDraftLibrary } from './editing/ResourceDraftLibrary';
import { memo, useEffect, useMemo, useRef, useState } from 'react';
import { clientApi } from '../clientApi';
import { PeerIcon } from '../ui/icons';
import { isImeKey } from '../chat/state/compositionGuard';
import { useWorkbench } from './WorkbenchContext';
import { useResourceWorkspace, type BotResourceOwner, type ResourceWorkspaceActions } from './ResourceWorkspaceContext';
import { resourceWebUrl } from './resourceWorkspaceState';
import { ResourceSearchResults } from './ResourceSearchResults';
import { documentComparisonLabel } from './documentSessionState';
import { normalizeResourceRecentReference } from '@peer-agent/protocol';
import { documentFileLabel } from './documentRevisionState';
import { ResourceWindowHistory } from './ResourceWindowHistory';
import { mapLimited, readRecentMetadata, retainRecentMetadataWorkspace, writeRecentMetadata, type RecentMetadataRecord } from './recentResourceMetadata';

type RecentDescriptor = NonNullable<ReturnType<typeof normalizeResourceRecentReference>>;

function parseRecent(raw: string): RecentDescriptor | null {
  try {
    return normalizeResourceRecentReference(JSON.parse(raw)) ?? null;
  } catch { /* Ignore unknown metadata. */ }
  return null;
}

function recentProbe(owner: BotResourceOwner, descriptor: RecentDescriptor) {
  if (descriptor.kind !== 'document' && descriptor.kind !== 'comparison') return null;
  return { workspaceId: owner.workspaceId, path: descriptor.path,
    ...(descriptor.task ? { task: descriptor.task } : {}),
    ...(descriptor.kind === 'document' && descriptor.revision ? { revision: descriptor.revision } : {}),
    ...(descriptor.relativeTo ? { relativeTo: descriptor.relativeTo } : {}),
    ...(descriptor.kind === 'comparison' ? { kind: 'directory' as const } : {}), metadataOnly: true as const };
}

function useDeferredActive(active: boolean) {
  const [armed, setArmed] = useState(false);
  useEffect(() => {
    if (!active) { setArmed(false); return; }
    let timer = 0;
    const arm = () => { timer = window.setTimeout(() => setArmed(true), 40); };
    const frame = typeof requestAnimationFrame === 'function' ? requestAnimationFrame(arm) : arm();
    return () => {
      if (typeof cancelAnimationFrame === 'function' && typeof frame === 'number') cancelAnimationFrame(frame);
      window.clearTimeout(timer);
    };
  }, [active]);
  return active && armed;
}

export function formatRecentDirectoryLabel(rawPath: string, isZh: boolean): string {
  const normalized = rawPath.trim().replace(/[/\\]+$/, '');
  const segments = normalized.split(/[/\\]/).filter(segment => segment && segment !== '.');
  const last = segments.at(-1);
  if (!last || last === '.') return isZh ? '当前项目' : 'Project';
  return last;
}

function RecentResource({ descriptor, record, owner, actions, isZh }: {
  readonly descriptor: RecentDescriptor; readonly record: RecentMetadataRecord | null;
  readonly owner: BotResourceOwner; readonly actions: ResourceWorkspaceActions; readonly isZh: boolean;
}) {
  if (descriptor.kind === 'interactive') {
    if (descriptor.reference.owner.workspaceId !== owner.workspaceId || descriptor.reference.owner.conversationId !== owner.conversationId) return null;
    return <button className="resource-recent" type="button" onClick={() => actions.openInteractive(descriptor.reference, descriptor.title)}>
      <PeerIcon name="blocks" size={16} /><span>{descriptor.title || (isZh ? '交互结果' : 'Interactive result')}</span></button>;
  }
  // 目录最近项是事实描述符：标签身份就是引用本身，来源核对由标签内容完成（ADR 125）。
  if (descriptor.kind === 'directory') {
    const label = formatRecentDirectoryLabel(descriptor.path, isZh);
    return <button className="resource-recent" type="button" title={descriptor.path} onClick={() => actions.openReference({ kind: 'directory', workspaceId: owner.workspaceId, path: descriptor.path,
      ...(descriptor.task ? { task: descriptor.task } : {}), ...(descriptor.relativeTo ? { relativeTo: descriptor.relativeTo } : {}) })}>
      <PeerIcon name="folder" size={16} /><span>{label}</span><span className="resource-recent-meta">{isZh ? '目录' : 'Folder'}</span>
    </button>;
  }
  const probe = recentProbe(owner, descriptor);
  if (descriptor.kind !== 'browser' && (!record?.ok || !record.resolvedPath || !probe)) return null;
  const path = record?.resolvedPath;
  return <button className="resource-recent" type="button" onClick={() => descriptor.kind === 'browser'
    ? actions.openUrl(descriptor.url!) : descriptor.kind === 'comparison' && descriptor.comparison && probe
      ? actions.openComparison({ ...probe, path: path!, kind: 'directory' }, descriptor.comparison)
      : actions.openReference({ ...probe!, path: path!, kind: 'file' })}>
    <PeerIcon name={descriptor.kind === 'browser' ? 'globe' : 'fileText'} size={16} />
    <span title={descriptor.kind === 'document' ? descriptor.revision?.commit : undefined}>{descriptor.kind === 'browser' ? new URL(descriptor.url).hostname : descriptor.kind === 'comparison' ? documentComparisonLabel(descriptor.comparison, isZh) : documentFileLabel(path ?? descriptor.path, descriptor.kind === 'document' ? descriptor.revision : undefined, isZh)}</span>
  </button>;
}

export const ResourceLauncher = memo(function ResourceLauncher({ isZh, active, recent, onChanges, onBrowseFiles }: {
  readonly isZh: boolean; readonly active: boolean; readonly recent: readonly string[]; readonly onChanges: () => void;
  readonly onBrowseFiles: () => void;
}) {
  const workspace = useResourceWorkspace();
  const workbench = useWorkbench();
  const fetchActive = useDeferredActive(active);
  const [metadataRevision, setMetadataRevision] = useState(0);
  const recentKey = recent.join('\u0001');
  const recentRef = useRef(recent);
  recentRef.current = recent;
  const [input, setInput] = useState('');
  const [notice, setNotice] = useState('');
  const [search, setSearch] = useState<{ query: string; candidates: readonly string[]; id: number } | null>(null);
  const intent = workspace?.searchIntent;
  const owner = workspace?.ready ? workspace.owner ?? null : null;
  const ownerRef = useRef(owner);
  ownerRef.current = owner;
  useEffect(() => { if (intent) { setInput(intent.query); setSearch(intent); setNotice(''); } }, [intent?.id, intent?.query]);
  useEffect(() => {
    const current = ownerRef.current;
    if (!fetchActive || !current) return;
    retainRecentMetadataWorkspace(current.workspaceId);
    const misses = recentRef.current.flatMap(raw => {
      const descriptor = parseRecent(raw);
      const reference = descriptor ? recentProbe(current, descriptor) : null;
      if (!descriptor || !reference || readRecentMetadata(current.workspaceId, raw)) return [];
      return [{ raw, reference }];
    });
    if (!misses.length) return;
    let cancelled = false;
    void mapLimited(misses, 4, async item => {
      try {
        const result = await clientApi.readFile('', undefined, undefined, item.reference);
        const resolvedPath = result?.ok && result.metadataOnly ? result.resolvedPath : undefined;
        return { raw: item.raw, ok: !!resolvedPath, resolvedPath };
      } catch {
        return { raw: item.raw, ok: false as const, resolvedPath: undefined };
      }
    }).then(rows => {
      if (cancelled) return;
      for (const row of rows) writeRecentMetadata(current.workspaceId, row.raw, { ok: row.ok, resolvedPath: row.resolvedPath });
      setMetadataRevision(value => value + 1);
    });
    return () => { cancelled = true; };
  }, [fetchActive, recentKey, owner?.workspaceId, owner?.conversationId]);
  const recentRows = useMemo(() => {
    if (!owner) return [];
    const rows: { raw: string; descriptor: RecentDescriptor; record: RecentMetadataRecord | null }[] = [];
    for (const raw of recent) {
      const descriptor = parseRecent(raw);
      if (!descriptor) continue;
      if (descriptor.kind === 'interactive') {
        if (descriptor.reference.owner.workspaceId !== owner.workspaceId || descriptor.reference.owner.conversationId !== owner.conversationId) continue;
        rows.push({ raw, descriptor, record: null });
        continue;
      }
      if (descriptor.kind === 'directory' || descriptor.kind === 'browser') {
        rows.push({ raw, descriptor, record: null });
        continue;
      }
      const probe = recentProbe(owner, descriptor);
      const record = readRecentMetadata(owner.workspaceId, raw);
      if (!record?.ok || !record.resolvedPath || !probe) continue;
      rows.push({ raw, descriptor, record });
    }
    return rows;
  }, [owner, recent, metadataRevision]);
  const submit = () => {
    if (!input.trim() || !workspace?.ready || !workspace.owner) return;
    const url = resourceWebUrl(input);
    if (url) { workspace.openUrl(url); setInput(''); return; }
    // Explicit paths resolve directly; filename/keyword discovery requires a scoped search.
    if (/[\\/]/.test(input.trim())) {
      workspace.openReference({ workspaceId: workspace.owner.workspaceId, path: input.trim() }); setInput('');
    } else {
      if (input.trim().length > 256) { setNotice(isZh ? '查找内容过长，请缩短文件名或输入完整路径。' : 'The query is too long. Shorten the filename or enter a complete path.'); return; }
      setSearch(previous => ({ query: input.trim(), candidates: [], id: (previous?.id ?? 0) + 1 })); setNotice('');
    }
  };
  return <section className="resource-launcher" aria-label={isZh ? '新标签页' : 'New tab'}>
    <form className="resource-launcher-search" onSubmit={event => { event.preventDefault(); submit(); }}>
      <label className="resource-address"><PeerIcon name="search" size={16} />
        <input value={input} onChange={event => { setInput(event.target.value); setNotice(''); }} placeholder={isZh ? '输入网址、路径或查找文件' : 'Enter a URL, path or filename'}
          aria-label={isZh ? '网址或文件路径' : 'URL or file path'} onKeyDown={event => { if (event.key === 'Enter' && isImeKey(event.nativeEvent)) event.preventDefault(); }} />
        <button type="submit" className="resource-search-submit" aria-label={isZh ? '打开或查找' : 'Open or search'} title={isZh ? '打开或查找' : 'Open or search'}><PeerIcon name="arrowRight" size={15} /></button>
      </label>
    </form>
    {notice ? <p className="resource-launcher-notice" role="status">{notice}</p> : null}
    {search ? <ResourceSearchResults key={workspace?.owner?.conversationId} query={search.query} candidates={search.candidates} requestId={search.id} active={active} isZh={isZh} /> : null}
    <section className="resource-launcher-card" aria-label={isZh ? '工具' : 'Tools'}>
      <header className="resource-launcher-card-head">
        <h2>{isZh ? '工具' : 'Tools'}</h2>
      </header>
      <div className="resource-launcher-tools">
        <button type="button" className="resource-tool" onClick={() => { workbench.setActiveTab('browser'); setNotice(''); }}><PeerIcon name="globe" size={16} /><span>{isZh ? '网页' : 'Browser'}</span><PeerIcon name="chevronRight" size={14} /></button>
        <button type="button" className="resource-tool" onClick={() => { setNotice(''); onBrowseFiles(); }}><PeerIcon name="folder" size={16} /><span>{isZh ? '文件与目录' : 'Files and folders'}</span><PeerIcon name="chevronRight" size={14} /></button>
        <button type="button" className="resource-tool" onClick={() => { setNotice(''); onChanges(); }}><PeerIcon name="fileText" size={16} /><span>{isZh ? '查看更改' : 'View changes'}</span><PeerIcon name="chevronRight" size={14} /></button>
      </div>
    </section>
    {workspace && owner && recentRows.length ? <section className="resource-launcher-card" aria-label={isZh ? '最近' : 'Recent'}>
      <header className="resource-launcher-card-head">
        <h2>{isZh ? '最近' : 'Recent'}</h2>
        <span className="resource-launcher-card-count">{isZh ? `${recentRows.length} 项` : `${recentRows.length}`}</span>
      </header>
      <div className="resource-recent-list">
        {recentRows.map(row => <RecentResource key={row.raw} descriptor={row.descriptor} record={row.record} owner={owner} actions={workspace} isZh={isZh} />)}
      </div>
    </section> : null}
    {workspace && owner ? <ResourceDraftLibrary key={`drafts:${owner.workspaceId}:${owner.conversationId}`} scope={{ workspaceId: owner.workspaceId }} isZh={isZh} active={fetchActive} onOpen={workspace.openDraft} /> : null}
    {workspace && owner ? <ResourceWindowHistory key={owner.workspaceId} workspaceId={owner.workspaceId} isZh={isZh} active={fetchActive} /> : null}
  </section>;
});
