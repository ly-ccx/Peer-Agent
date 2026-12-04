import { PeerIcon } from '../../ui/icons';
import type { QoderMarketplaceEntry, QoderMarketplacePage, QoderMarketplaceSkillDetail, QoderMarketplaceSort, QoderTaxonomyItem } from '@peer-agent/protocol';
import { useEffect, useMemo, useState } from 'react';
import { Dropdown } from '../../app/components/Dropdown';
import { Overlay } from '../../app/components/Overlay';
import { MarkdownMessage } from '../../chat/components/markdown/MarkdownMessage';
import { clientApi } from '../../clientApi';
import { buildPageItems } from './marketplace-pagination';
import { MarketplaceSkillInstall } from './MarketplaceSkillInstall';

const PAGE_SIZE = 20;
const EMPTY_PAGE: QoderMarketplacePage = {
  currentPage: 1,
  nextPage: null,
  lastPage: 1,
  pageSize: PAGE_SIZE,
  totalSize: 0,
  items: [],
};

const SORT_FILTERS: readonly { readonly id: QoderMarketplaceSort; readonly label: string }[] = [
  { id: 'hot', label: '热门' },
  { id: 'latest', label: '最新' },
];

function formatInstallError(error: unknown): string {
  const message = error instanceof Error ? error.message : String(error ?? '');
  if (message.includes('qoder_api_error_')) return '无法访问 Qoder 市场，请稍后重试';
  if (message.includes('qoder_zip_size_invalid')) return '安装包超出大小限制';
  if (message.includes('qoder_download_error_')) return '下载安装包失败，请稍后重试';
  if (message.includes('skill_already_installed')) return '该 Skill 已安装';
  if (message.includes('zip') || message.includes('archive')) return '安装包解析失败';
  if (message.includes('skill_install_unreadable')) return 'SKILL.md 无法解析或缺少技能描述';
  return message ? `安装失败（${message}）` : '安装失败，请稍后重试';
}

function SkillAvatar({ name, iconUrl, className = 'skill-avatar' }: { readonly name: string; readonly iconUrl: string | null; readonly className?: string }) {
  const [failed, setFailed] = useState(false);
  const src = typeof iconUrl === 'string' ? iconUrl.trim() : '';
  const letter = (name || '?').trim().charAt(0).toUpperCase() || '?';
  useEffect(() => { setFailed(false); }, [src]);
  if (src && !failed) {
    return (
      <span className={`${className} skill-avatar--image`} aria-hidden="true">
        <img src={src} alt="" loading="lazy" referrerPolicy="no-referrer" onError={() => setFailed(true)} />
      </span>
    );
  }
  return <span className={className} aria-hidden="true">{letter}</span>;
}

function DownloadIcon() {
  return (
    <svg viewBox="0 0 24 24" width="12" height="12" aria-hidden="true" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <path d="M12 3v12" />
      <path d="m7 11 5 5 5-5" />
      <path d="M5 21h14" />
    </svg>
  );
}

function displayCount(value: number): string {
  if (value >= 10000) return `${(value / 10000).toFixed(1)} 万`;
  return value.toLocaleString();
}

function summarizeTree(node: { readonly files?: readonly unknown[] } | null): string {
  if (!node || !Array.isArray(node.files)) return '';
  const total = node.files.length;
  return total > 0 ? `${total} 个文件` : '';
}

export function QoderMarketplacePanel({ onInstalled }: { readonly onInstalled?: () => void }) {
  const [result, setResult] = useState<QoderMarketplacePage>(EMPTY_PAGE);
  const [keyword, setKeyword] = useState('');
  const [debouncedKeyword, setDebouncedKeyword] = useState('');
  const [page, setPage] = useState(1);
  const [sortBy, setSortBy] = useState<QoderMarketplaceSort>('hot');
  const [taxonomies, setTaxonomies] = useState<readonly QoderTaxonomyItem[]>([]);
  const [category, setCategory] = useState('');
  const [selected, setSelected] = useState<QoderMarketplaceEntry | null>(null);
  const [detail, setDetail] = useState<(QoderMarketplaceSkillDetail & { readonly skillMd: string | null }) | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailError, setDetailError] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [expandedId, setExpandedId] = useState('');
  const [installOnly, setInstallOnly] = useState(false);
  const [installPending, setInstallPending] = useState(false);

  useEffect(() => {
    const timer = window.setTimeout(() => { setPage(1); setDebouncedKeyword(keyword.trim()); }, 300);
    return () => window.clearTimeout(timer);
  }, [keyword]);

  // 只保留分类筛选（对齐 skillhub 市场）。taxonomies 接口带 Accept-Language: zh-CN 直接返回中文标签。
  useEffect(() => {
    let cancelled = false;
    void clientApi.listQoderTaxonomies()
      .then((value) => { if (!cancelled) setTaxonomies(value.items); })
      .catch(() => { if (!cancelled) setTaxonomies([]); });
    return () => { cancelled = true; };
  }, []);

  const categoryOptions = useMemo(
    () => [
      { value: '', label: '所有分类' },
      ...taxonomies
        .filter((item) => item.dimension === 'category')
        .map((item) => ({ value: item.code, label: item.label || item.code })),
    ],
    [taxonomies],
  );

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    void clientApi.queryQoderSkills({
      page,
      pageSize: PAGE_SIZE,
      keyword: debouncedKeyword,
      sortBy,
      categories: category ? [category] : undefined,
    })
      .then((value) => { if (!cancelled) { setResult(value); setError(null); } })
      .catch(() => { if (!cancelled) setError('无法访问 Qoder 市场'); })
      .finally(() => { if (!cancelled) setLoading(false); });
    return () => { cancelled = true; };
  }, [page, debouncedKeyword, sortBy, category]);

  useEffect(() => {
    if (!selected) { setDetail(null); setDetailLoading(false); return; }
    let cancelled = false;
    setDetailLoading(true);
    setDetailError(false);
    void clientApi.getQoderSkillDetail({ skillId: selected.skillId })
      .then((value) => { if (!cancelled) setDetail(value); })
      .catch(() => { if (!cancelled) setDetailError(true); })
      .finally(() => { if (!cancelled) setDetailLoading(false); });
    return () => { cancelled = true; };
  }, [selected]);

  const totalPages = Math.max(1, result.lastPage);

  const closeSelected = () => {
    setSelected(null);
    setDetail(null);
  };

  return (
    <section className="skill-marketplace" aria-label="Qoder 市场">
      <div className="skill-marketplace-toolbar">
        <div className="skill-marketplace-controls">
          <input aria-label="搜索 Qoder 市场" type="search" placeholder="搜索名称、描述或分类" value={keyword} onChange={(event) => setKeyword(event.target.value)} />
          <div className="skill-marketplace-category-select">
            <Dropdown
              value={category}
              options={categoryOptions}
              ariaLabel="所有分类"
              onChange={(value) => { setPage(1); setCategory(value); }}
            />
          </div>
        </div>
      </div>
      <div className="skill-marketplace-filters" role="tablist" aria-label="市场排序">
        {SORT_FILTERS.map((filter) => (
          <button
            key={filter.id}
            type="button"
            role="tab"
            aria-selected={sortBy === filter.id}
            className={sortBy === filter.id ? 'is-active' : undefined}
            onClick={() => { setPage(1); setSortBy(filter.id); }}
          >
            {filter.label}
          </button>
        ))}
      </div>
      {error ? <p className="skill-marketplace-error" role="alert">{error}</p> : null}
      {loading ? <p className="skill-marketplace-empty">正在搜索 Qoder 市场…</p> : null}
      {!loading && result.items.length === 0 ? <p className="skill-marketplace-empty">没有匹配的 Skill。</p> : null}
      <div className="skill-marketplace-grid">
        {result.items.map((entry) => (
          <article key={entry.skillId} className="skill-marketplace-card">
            <button type="button" className="skill-marketplace-card-body" aria-label={`查看详情 · ${entry.name}`} onClick={() => { setInstallOnly(false); setSelected(entry); }}>
              <span className="skill-marketplace-card-heading">
                <SkillAvatar name={entry.nameCn || entry.name} iconUrl={entry.iconUrl} />
                <span>
                  <strong>{entry.nameCn || entry.name}</strong>
                  <small>{entry.authorName || entry.author || 'qoder.com'}{entry.category ? ` · ${entry.category}` : ''}</small>
                </span>
              </span>
              <p>{entry.descriptionCn || entry.description || '暂无描述'}</p>
              <small className="skill-marketplace-detail-link">查看详情</small>
            </button>
            <div className="skill-marketplace-card-footer">
              <span className="skill-marketplace-tags">
                {entry.category ? <em className="skill-marketplace-tag-category">{entry.category}</em> : null}
                <em className="skill-marketplace-tag-downloads">
                  <DownloadIcon />
                  <span>{displayCount(entry.installCount)}</span>
                </em>
              </span>
              <button type="button" className="skill-marketplace-install" onClick={() => { setInstallOnly(true); setSelected(entry); }}>安装到…</button>
            </div>
          </article>
        ))}
      </div>
      {totalPages > 1 ? (
        <nav className="skill-marketplace-pagination skill-marketplace-pagination--pages" aria-label="Qoder 市场分页">
          <button type="button" className="pagination-arrow" aria-label="上一页" disabled={page <= 1} onClick={() => setPage((value) => Math.max(1, value - 1))}><PeerIcon name="chevronLeft" size={14} /></button>
          {buildPageItems(page, totalPages).map((item) =>
            item.type === 'ellipsis' ? (
              <span key={item.key} className="pagination-ellipsis" aria-hidden="true"><PeerIcon name="ellipsis" size={14} /></span>
            ) : (
              <button
                key={item.key}
                type="button"
                className={item.page === page ? 'pagination-page is-active' : 'pagination-page'}
                aria-current={item.page === page ? 'page' : undefined}
                onClick={() => setPage(item.page)}
              >
                {item.page.toLocaleString()}
              </button>
            ),
          )}
          <button type="button" className="pagination-arrow" aria-label="下一页" disabled={page >= totalPages} onClick={() => setPage((value) => Math.min(totalPages, value + 1))}><PeerIcon name="chevronRight" size={14} /></button>
        </nav>
      ) : null}
      {selected ? (
        <Overlay onClose={closeSelected} ariaLabel={`${selected.nameCn || selected.name} 详情`} panelClassName="skill-marketplace-detail" onRequestClose={() => !installPending}>
          {({ requestClose }) => (() => {
            const markdown = detail?.skillMd ?? '';
            const boundary = markdown.lastIndexOf('\n\n', 8000);
            const nextBoundary = markdown.indexOf('\n\n', 8000);
            const end = markdown.length <= 8000 ? markdown.length : boundary > 0 ? boundary : nextBoundary > 0 ? nextBoundary : markdown.length;
            const expanded = expandedId === selected.skillId;
            const description = detail?.descriptionCn || detail?.description || selected.descriptionCn || selected.description;
            return (<>
              <header className="skill-detail-header">
                <SkillAvatar name={selected.nameCn || selected.name} iconUrl={detail?.iconUrl ?? selected.iconUrl} className="skill-avatar skill-detail-avatar" />
                <div className="skill-detail-heading">
                  <div className="skill-detail-title-row">
                    <h2>{selected.nameCn || selected.name}</h2>
                    <span className="skill-scope-badge">Qoder</span>
                  </div>
                  <p>{selected.authorName || selected.author || 'qoder.com'}{detail?.version && detail.version !== 'unknown' ? ` · v${detail.version}` : ''}{selected.category ? ` · ${selected.category}` : ''}</p>
                </div>
                <button type="button" className="skill-detail-close" aria-label="关闭" onClick={requestClose}><svg viewBox="0 0 24 24" width="14" height="14" aria-hidden="true" focusable="false"><path d="M6 6l12 12M18 6L6 18" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round"/></svg></button>
              </header>
              {!installOnly && <><div className="skill-detail-meta">
                <span>{selected.category || 'Uncategorized'}</span>
                {detail?.version && detail.version !== 'unknown' ? <span>v{detail.version}</span> : null}
              </div>
              <div className="skill-detail-content">
                <p>{description || '暂无描述'}</p>
                <div className="skill-marketplace-metrics" aria-label="市场统计">
                  <span className="skill-marketplace-metric">
                    <DownloadIcon />
                    <em>安装量</em>
                    <strong>{selected.installCount.toLocaleString()}</strong>
                  </span>
                  <span className="skill-marketplace-metric">
                    <DownloadIcon />
                    <em>文件</em>
                    <strong>{summarizeTree(detail?.fileTree ?? null) || '—'}</strong>
                  </span>
                </div>
                {detailLoading ? <p className="skill-marketplace-empty">正在读取详情…</p> : null}
                {detail?.skillMd ? (
                  <section className="skill-detail-when" aria-label="SKILL.md">
                    <h3>SKILL.md</h3>
                    <MarkdownMessage content={expanded ? markdown : markdown.slice(0, end)} />
                    {end < markdown.length && <button aria-expanded={expanded} onClick={() => setExpandedId(expanded ? '' : selected.skillId)}>{expanded ? '收起说明' : '展开完整说明'}</button>}
                  </section>
                ) : null}
                {detail?.githubPath ? (
                  <section className="skill-detail-when" aria-label="来源">
                    <h3>来源</h3>
                    <p>
                      来自 qoder.com 官方市场（apphub）。上游仓库：
                      <a href={detail.githubPath} target="_blank" rel="noreferrer">{detail.githubPath}</a>
                    </p>
                  </section>
                ) : null}
                {detailError && <p className="skill-marketplace-install-note" role="alert">无法读取 Skill 详情</p>}
                </div></>}
                <div className="skill-detail-content">
                <MarketplaceSkillInstall
                  verb="下载并安装"
                  install={(destination) => clientApi.installQoderSkill({
                    ...destination,
                    skillId: selected.skillId,
                    iconUrl: selected.iconUrl,
                  })}
                  formatError={formatInstallError}
                  onPendingChange={setInstallPending}
                  onInstalled={() => { closeSelected(); onInstalled?.(); }}
                />
              </div>
            </>);
          })()}
        </Overlay>
      ) : null}
    </section>
  );
}
