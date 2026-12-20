import { useRef, useState } from 'react';
import { ExecutorIcon, executorKindFromRuntime } from '../project-agent/ExecutorIcon';
import { PeerIcon } from '../ui/icons';
import { bindingForRuntime, runtimeProtocol, type RuntimeDirectoryEntry } from './runtimeDirectoryState';

const FILTERS = [
  ['all', '全部', 'All'],
  ['local', '本机已探测', 'Detected'],
  ['official', '官方推荐', 'Official'],
  ['custom', '自定义', 'Custom'],
] as const;
type Filter = (typeof FILTERS)[number][0];

export function isLocal(entry: RuntimeDirectoryEntry) {
  return entry.source === 'discovered' || !!entry.probe?.installationPath;
}

export function EngineMark({ entry, size = 17 }: { entry: RuntimeDirectoryEntry; size?: number }) {
  const { manifest } = entry;
  return <span className="runtime-wizard-mark"><ExecutorIcon
    kind={executorKindFromRuntime(bindingForRuntime(entry).kind, manifest.icon)}
    manifestId={manifest.id} size={size} /></span>;
}

export function EngineState({ entry, count = 0, zh }: { entry: RuntimeDirectoryEntry; count?: number; zh: boolean }) {
  const local = isLocal(entry);
  const custom = entry.manifest.category === 'custom_acp';
  const text = count ? (zh ? `已接入 ${count} 个 · 可新增账号` : `${count} connected`)
    : local ? (zh ? '本机已探测' : 'Detected locally')
    : custom ? (zh ? '手动命令' : 'Manual setup')
    : entry.probe?.admissionCode === 'runtime_not_installed' ? (zh ? '需本机安装' : 'Install locally')
    : (zh ? '待检测' : 'Awaiting probe');
  return <span className="runtime-wizard-status" data-state={local || count ? 'local' : custom ? 'manual' : 'pending'}>
    <span className="runtime-wizard-dot" aria-hidden="true" />{text}{local && !count && entry.probe?.version ? ` · ${entry.probe.version}` : ''}
  </span>;
}

export function RuntimeWizardCatalog({ catalog, entries, zh, disabled, select, quickEnable }: {
  catalog: readonly RuntimeDirectoryEntry[]; entries: readonly RuntimeDirectoryEntry[]; zh: boolean;
  disabled: boolean; select: (entry: RuntimeDirectoryEntry) => void; quickEnable: (entry: RuntimeDirectoryEntry) => void;
}) {
  const [search, setSearch] = useState('');
  const [filter, setFilter] = useState<Filter>('all');
  const scroll = useRef<HTMLDivElement>(null);
  const query = search.trim().toLowerCase();
  const counts = new Map<string, number>();
  const local = new Map(entries.filter(isLocal).map(entry => [entry.manifest.id, entry]));
  for (const { manifest, source } of entries) {
    if (source === 'configured') counts.set(manifest.id, (counts.get(manifest.id) ?? 0) + 1);
  }
  const available = catalog.filter(({ manifest }) => manifest.category !== 'builtin');
  const custom = available.find(({ manifest }) => manifest.category === 'custom_acp');
  const filtered = available.filter(entry => {
    const { manifest } = entry;
    if (filter === 'local' && !local.has(manifest.id)) return false;
    if (filter === 'official' && manifest.category === 'custom_acp') return false;
    if (filter === 'custom' && manifest.category !== 'custom_acp') return false;
    const text = [manifest.displayName, manifest.id.replaceAll('_', '-'), manifest.shortDescription,
      runtimeProtocol[manifest.transport], manifest.category === 'custom_acp' && '自定义'].join(' ');
    return text.toLowerCase().includes(query);
  });
  const discovered = !query && (filter === 'all' || filter === 'local')
    ? available.filter(entry => entry.source === 'discovered' && !counts.has(entry.manifest.id)) : [];
  const filterIndex = FILTERS.findIndex(([id]) => id === filter);
  return <>
    <div className="runtime-wizard-toolbar">
      <label className="runtime-wizard-search">
        <PeerIcon name="search" size={15} />
        <input value={search} onChange={event => { setSearch(event.target.value); if (scroll.current) scroll.current.scrollTop = 0; }}
          aria-label={zh ? '搜索执行引擎' : 'Search execution engines'}
          placeholder={zh ? '搜索 Codex、Claude、Copilot、Cline、OpenCode…' : 'Search Codex, Claude, Copilot, Cline, OpenCode…'} />
      </label>
      <div className="runtime-wizard-filters" role="group" aria-label={zh ? '筛选引擎' : 'Filter engines'} data-filter-index={filterIndex}>
        <span aria-hidden="true" />
        {FILTERS.map(([id, cn, en]) => <button type="button" key={id} aria-pressed={filter === id}
          onClick={() => { setFilter(id); if (scroll.current) scroll.current.scrollTop = 0; }}>{zh ? cn : en}</button>)}
      </div>
    </div>
    <div className="runtime-wizard-catalog" ref={scroll} data-catalog-count={available.length}>
      {!!discovered.length && <section className="runtime-wizard-discovered" aria-label={zh ? '本机已发现' : 'Discovered locally'}>
        <h3><PeerIcon name="check" size={14} />{zh ? '本机已发现 · 可一键启用' : 'Discovered locally · Ready to connect'}</h3>
        {discovered.map(entry => <div className="runtime-wizard-discovered-row" key={entry.manifest.id}>
          <EngineMark entry={entry} size={15} />
          <div><strong>{entry.manifest.displayName}</strong><small>{runtimeProtocol[entry.manifest.transport]}{entry.probe?.version ? ` · ${entry.probe.version}` : ''}</small></div>
          <button type="button" className="ui-button is-primary" disabled={disabled} onClick={() => quickEnable(entry)}>
            {zh ? '一键启用' : 'Connect'}</button>
        </div>)}
      </section>}
      <div className="runtime-wizard-grid">
        {filtered.map(entry => <button key={entry.manifest.id} type="button" className="runtime-wizard-tile"
          data-manifest-id={entry.manifest.id} disabled={disabled} onClick={() => select(entry)}>
          <span className="runtime-wizard-tile-top"><EngineMark entry={entry} />
            <EngineState entry={local.get(entry.manifest.id) ?? entry} count={counts.get(entry.manifest.id)} zh={zh} /></span>
          <strong>{entry.manifest.category === 'custom_acp' && zh ? '自定义 ACP 引擎' : entry.manifest.displayName}</strong>
          <small title={entry.manifest.shortDescription}>{entry.manifest.shortDescription}</small>
        </button>)}
        {!filtered.length && <p role="status">{zh ? '没有符合条件的引擎。' : 'No engines match.'}</p>}
      </div>
    </div>
    <footer className="runtime-wizard-footer">
      <span role="status">{zh ? `显示 ${filtered.length} / ${available.length} 个引擎` : `${filtered.length} of ${available.length} engines`}</span>
      {custom && <button type="button" className="ui-button is-ghost" onClick={() => select(custom)} disabled={disabled}>
        <PeerIcon name="plus" size={13} />{zh ? '自定义 ACP' : 'Custom ACP'}</button>}
    </footer>
  </>;
}
