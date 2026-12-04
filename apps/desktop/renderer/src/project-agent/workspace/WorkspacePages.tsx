import { EmptyState } from '../../ui/EmptyState';
import { useCallback, useEffect, useState } from 'react';
import type { PageMatterRef, PageRecord } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { MarkdownMessage } from '../../chat/components/markdown/MarkdownMessage';
import { collectPages, useWorkspaceRead } from './workspaceRead';

function Canvas({
  pageId,
  revision,
  onError,
}: {
  pageId: string;
  revision: number;
  onError: (error: string) => void;
}) {
  const prepare = useCallback(async () => {
    const result = await clientApi.preparePageCanvas({ pageId, revision });
    if (!result.ok) throw new Error(result.code);
    return result.partition;
  }, [pageId, revision]);
  const state = useWorkspaceRead(pageId + revision, prepare);
  useEffect(() => {
    if (state.error) onError(state.error);
  }, [state.error, onError]);
  return state.data ? (
    <webview
      className="ws-canvas"
      aria-label="Page Canvas"
      src="about:blank"
      partition={state.data}
      ref={(element) => {
        if (!element) return;
        const failed = () => onError('CANVAS_UNAVAILABLE');
        element.addEventListener('render-process-gone', failed);
        element.addEventListener('did-fail-load', failed);
        return () => {
          element.removeEventListener('render-process-gone', failed);
          element.removeEventListener('did-fail-load', failed);
        };
      }}
    />
  ) : null;
}

function PageDetail({
  page,
  zh,
  onMatter,
}: {
  page: PageRecord;
  zh: boolean;
  onMatter: (ref: PageMatterRef) => void;
}) {
  const [revision, setRevision] = useState<number>();
  const [source, setSource] = useState(false);
  const [history, setHistory] = useState(false);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const read = useCallback(async () => {
    const result = await clientApi.projectAgentWorkspaceRequest('page.get', { pageId: page.id, revision });
    if (!result.ok) throw new Error(result.code);
    return result;
  }, [page.id, revision, page.revision]);
  const doc = useWorkspaceRead(JSON.stringify([page.id, revision]), read);
  const versions = useWorkspaceRead(
    page.id,
    useCallback(
      () =>
        history
          ? collectPages((cursor) =>
              clientApi.projectAgentWorkspaceRequest('page.revisions', { pageId: page.id, cursor }),
            )
          : Promise.resolve([]),
      [page.id, history, page.revision],
    ),
  );
  const fallback = useCallback((why: string) => {
    setError(why);
    setSource(true);
  }, []);
  const current = doc.data;
  async function restore() {
    if (!revision || busy) return;
    setBusy(true);
    try {
      const result = await clientApi.projectAgentWorkspaceRequest('page.update', {
        pageId: page.id,
        expectedRevision: page.revision,
        restoreRevision: revision,
        operationId: crypto.randomUUID(),
      });
      if (!result.ok) throw new Error(result.code);
      setRevision(undefined);
      setHistory(false);
      setError('');
      doc.refresh();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <section className="ws-document">
      <header className="ws-actions">
        <h3>{page.title}</h3>
        {current && 'version' in current && (
          <>
            <small>v{current.version.revision}</small>
            <button onClick={() => setHistory(!history)} aria-expanded={history}>
              {zh ? '修订历史' : 'Revisions'}
            </button>
            {revision !== undefined && (
              <button onClick={() => setRevision(undefined)}>{zh ? '返回最新版' : 'Latest'}</button>
            )}
          </>
        )}
      </header>
      {history && (
        <div className="ws-actions">
          {versions.data?.map((v) => (
            <button
              key={v.revision}
              aria-pressed={v.revision === revision}
              onClick={() => setRevision(v.revision)}
            >
              v{v.revision} · {v.title}
            </button>
          ))}
          {revision && revision !== page.revision && (
            <button disabled={busy} onClick={() => void restore()}>
              {zh ? '恢复此修订' : 'Restore revision'}
            </button>
          )}
        </div>
      )}
      {current &&
        ('matterRef' in current ? (
          <button onClick={() => onMatter(current.matterRef)}>{zh ? '分栏打开任务手册' : 'Open dossier'}</button>
        ) : current.version.format === 'html_canvas' ? (
          <>
            <div className="ws-actions">
              <button
                aria-pressed={!source}
                onClick={() => {
                  setError('');
                  setSource(false);
                }}
              >
                {zh ? '沙箱渲染' : 'Sandbox'}
              </button>
              <button aria-pressed={source} onClick={() => setSource(true)}>
                {zh ? '源码' : 'Source'}
              </button>
            </div>
            {source ? (
              <pre>{current.content}</pre>
            ) : (
              <Canvas
                key={current.version.revision}
                pageId={page.id}
                revision={current.version.revision}
                onError={fallback}
              />
            )}
          </>
        ) : (
          <MarkdownMessage content={current.content} />
        ))}
      {(error || doc.error || versions.error) && <p role="alert">{error || doc.error || versions.error}</p>}
    </section>
  );
}

export function WorkspacePages({ zh, botId, onMatter }: { zh: boolean; botId?: string; onMatter: (ref: PageMatterRef) => void }) {
  const list = useWorkspaceRead(
    botId ?? 'all',
    useCallback(() => collectPages(cursor => clientApi.projectAgentWorkspaceRequest('page.list', { cursor, botId })), [botId]),
    clientApi.onProjectAgentPageUpdated,
  );
  const [filter, setFilter] = useState('all');
  const [selected, setSelected] = useState('');
  const [error, setError] = useState('');
  const [query, setQuery] = useState('');
  const rows =
    list.data?.filter(
      (p) =>
        (filter === 'all' || p.kind === filter || p.format === filter || (filter === 'pinned' && p.pinned)) &&
        p.title.toLocaleLowerCase().includes(query.toLocaleLowerCase()),
    ) ?? [];
  const page = rows.find((p) => p.id === selected);
  async function pin(page: PageRecord) {
    try {
      const result = await clientApi.projectAgentWorkspaceRequest('page.pin', {
        pageId: page.id,
        expectedRevision: page.pinRevision,
        pinned: !page.pinned,
        operationId: crypto.randomUUID(),
      });
      if (!result.ok) throw new Error(result.code);
      setError('');
    } catch (e) {
      setError(String(e));
    } finally {
      list.refresh();
    }
  }
  return (
    <article className="ws-paper">
      <div className="ws-actions">
        <input
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          aria-label={zh ? '搜索文档' : 'Search pages'}
          placeholder={zh ? '搜索文档' : 'Search pages'}
        />
        <select value={filter} onChange={(e) => setFilter(e.target.value)} aria-label={zh ? '类型' : 'Format'}>
          {[
            ['all', zh ? '全部' : 'All'],
            ['markdown', 'Markdown'],
            ['html_canvas', 'HTML Canvas'],
            ['matter_dossier', zh ? '任务手册' : 'Matter'],
            ['pinned', zh ? '已置顶' : 'Pinned'],
          ].map(([v, n]) => (
            <option key={v} value={v}>
              {n}
            </option>
          ))}
        </select>
      </div>
      {rows.map((row) => (
        <div key={row.id} className="ws-line">
          <button aria-pressed={row.id === selected} onClick={() => setSelected(row.id)}>
            {row.title}
          </button>
          <small>
            {row.format ?? 'Matter'} · v{row.revision}
          </small>
          <button aria-pressed={row.pinned} onClick={() => void pin(row)}>
            {row.pinned ? (zh ? '取消置顶' : 'Unpin') : zh ? '置顶' : 'Pin'}
          </button>
        </div>
      ))}
      {list.data && !list.error && !rows.length && <EmptyState zh={zh} kind={list.data.length ? 'filtered' : 'empty'}
        message={list.data.length ? undefined : (zh ? '尚无文档' : 'No documents yet')}>
        {!!list.data.length && <button type="button" onClick={() => { setQuery(''); setFilter('all'); }}>{zh ? '清除筛选' : 'Clear filters'}</button>}
      </EmptyState>}
      {list.error && <EmptyState zh={zh} kind={/SCOPE_DENIED|PERMISSION_DENIED/i.test(list.error) ? 'restricted' : 'unavailable'}>
        <button type="button" onClick={list.refresh}>{zh ? '重试' : 'Retry'}</button>
      </EmptyState>}
      {page && <PageDetail key={page.id} page={page} zh={zh} onMatter={onMatter} />}
      {error && <p role="alert">{error}</p>}
    </article>
  );
}
