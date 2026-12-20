import type { TranslationKey } from '@peer-agent/i18n';
import { useDesktopI18n } from '../../app/I18nContext';
import { PeerIcon } from '../../ui/icons';
import type { SkillHubCategory, SkillHubMarketplaceEntry, SkillHubMarketplacePage, SkillHubMarketplaceSort } from '@peer-agent/protocol';
import { useEffect, useMemo, useState } from 'react';
import { Dropdown } from '../../app/components/Dropdown';
import { Overlay } from '../../app/components/Overlay';
import { clientApi } from '../../clientApi';
import { formatSkillHubInstallError } from '../skillHubInstallError';
import { buildPageItems } from './marketplace-pagination';
import { MarketplaceSkillInstall } from './MarketplaceSkillInstall';

const PAGE_SIZE = 24;
const EMPTY_PAGE: SkillHubMarketplacePage = {
  page: 1,
  pageSize: PAGE_SIZE,
  total: 0,
  items: [],
  sync: { status: 'idle', nextPage: 1, total: 0, indexed: 0, updatedAt: null, error: null, skipped: 0, skippedReasons: {} },
};

const MARKET_FILTERS: readonly { readonly id: SkillHubMarketplaceSort; readonly label: TranslationKey }[] = [
  { id: 'score', label: 'skillMarket.all' },
  { id: 'downloads', label: 'skillMarket.downloadsSort' },
  { id: 'stars', label: 'skillMarket.starsSort' },
  { id: 'installs', label: 'skillMarket.installsSort' },
  { id: 'updated', label: 'skillMarket.updated' },
];

/** 远程分类字典未就绪时的中文回退（接口 name 优先）。 */
const SKILLHUB_CATEGORY_FALLBACK: Partial<Record<string, TranslationKey>> = {
  'pay-skill': 'skillMarket.pay',
  'office-efficiency': 'skillMarket.office',
  'content-creation': 'skillMarket.content',
  development: 'skillMarket.development',
  'dev-programming': 'skillMarket.development',
  'data-analysis': 'skillMarket.data',
  'design-media': 'skillMarket.design',
  professional: 'skillMarket.professional',
  'ai-agent': 'skillMarket.ai',
  'knowledge-management': 'skillMarket.knowledge',
  'business-ops': 'skillMarket.business',
  education: 'skillMarket.education',
  'it-ops-security': 'skillMarket.security',
  lifestyle: 'skillMarket.lifestyle',
  other: 'skillMarket.other',
};

/** 优先展示 SkillHub iconUrl，失败时回退到字母头像。 */
function SkillIcon({
  name,
  iconUrl,
  className = 'skill-avatar',
}: {
  readonly name: string;
  readonly iconUrl?: string | null;
  readonly className?: string;
}) {
  const [failed, setFailed] = useState(false);
  const letter = (name || '?').charAt(0).toUpperCase();
  const src = typeof iconUrl === 'string' ? iconUrl.trim() : '';
  useEffect(() => { setFailed(false); }, [src]);
  if (src && !failed) {
    return (
      <span className={`${className} skill-avatar--image`} aria-hidden="true">
        <img src={src} alt="" loading="lazy" referrerPolicy="no-referrer" onError={() => setFailed(true)} />
      </span>
    );
  }
  return (
    <span className={className} aria-hidden="true">{letter}</span>
  );
}

export function SkillMarketplacePanel({ onInstalled }: { readonly onInstalled?: () => void }) {
  const i18n = useDesktopI18n();
  const [result, setResult] = useState<SkillHubMarketplacePage>(EMPTY_PAGE);
  const [categories, setCategories] = useState<readonly SkillHubCategory[]>([]);
  const [keyword, setKeyword] = useState('');
  const [debouncedKeyword, setDebouncedKeyword] = useState('');
  const [page, setPage] = useState(1);
  const [category, setCategory] = useState('');
  const [sortBy, setSortBy] = useState<SkillHubMarketplaceSort>('score');
  const [selected, setSelected] = useState<SkillHubMarketplaceEntry | null>(null);
  const [loading, setLoading] = useState(true);
  const [syncing, setSyncing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [installOnly, setInstallOnly] = useState(false);
  const [installPending, setInstallPending] = useState(false);

  const categoryNameByKey = useMemo(() => new Map(categories.map((item) => [item.key, item.name])), [categories]);
  const categoryLabel = (key: string | null | undefined) => {
    const value = key?.trim() ?? '';
    if (!value) return i18n.t('skillMarket.other');
    const fallback = SKILLHUB_CATEGORY_FALLBACK[value];
    const localName = categoryNameByKey.get(value);
    if (i18n.locale === 'en-US' && fallback) return i18n.t(fallback);
    return localName ?? (fallback ? i18n.t(fallback) : value);
  };
  const categoryOptions = [
    { value: '', label: i18n.t('skillMarket.categories') },
    ...categories.map((item) => ({ value: item.key, label: categoryLabel(item.key) })),
  ];

  useEffect(() => {
    const timer = window.setTimeout(() => { setPage(1); setDebouncedKeyword(keyword.trim()); }, 250);
    return () => window.clearTimeout(timer);
  }, [keyword]);

  useEffect(() => {
    let cancelled = false;
    void clientApi.listSkillHubCategories()
      .then((items) => { if (!cancelled && Array.isArray(items)) setCategories(items); })
      .catch(() => { /* 分类字典缺失时回退显示原始 key */ });
    return () => { cancelled = true; };
  }, []);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    void clientApi.querySkillHubSkills({ page, pageSize: PAGE_SIZE, keyword: debouncedKeyword, category, sortBy })
      .then((value) => { if (!cancelled) { setResult(value); setError(null); } })
      .catch(() => { if (!cancelled) setError(i18n.t('skillMarket.readFailed')); })
      .finally(() => { if (!cancelled) setLoading(false); });
    return () => { cancelled = true; };
  }, [page, debouncedKeyword, category, sortBy, i18n]);

  const refresh = async () => {
    setSyncing(true); setError(null);
    try {
      const [next, nextCategories] = await Promise.all([
        clientApi.querySkillHubSkills({ page, pageSize: PAGE_SIZE, keyword: debouncedKeyword, category, sortBy }),
        clientApi.listSkillHubCategories().catch(() => categories),
      ]);
      setResult(next);
      if (Array.isArray(nextCategories)) setCategories(nextCategories);
    } catch {
      setError(i18n.t('skillMarket.refreshFailed'));
    } finally { setSyncing(false); }
  };

  const totalPages = Math.max(1, Math.ceil(result.total / PAGE_SIZE));
  const skippedText = result.sync.skipped > 0 ? i18n.t('skillMarket.skipped', { count: result.sync.skipped.toLocaleString(i18n.locale) }) : '';
  const syncText = syncing
    ? i18n.t('skillMarket.refreshStatus', { skipped: skippedText })
    : result.sync.updatedAt
      ? i18n.t('skillMarket.remoteStatus', { count: result.total.toLocaleString(i18n.locale), skipped: skippedText, date: new Date(result.sync.updatedAt).toLocaleString(i18n.locale) })
      : i18n.t('skillMarket.queryDirect');

  return (
    <section className="skill-marketplace" aria-label={i18n.t('skillMarket.title')}>
      <div className="skill-marketplace-toolbar">
        <div className="skill-marketplace-controls">
          <input aria-label={i18n.t('skillMarket.search')} type="search" placeholder={i18n.t('skillMarket.searchHint')} value={keyword} onChange={(event) => setKeyword(event.target.value)} />
          <div className="skill-marketplace-category-select">
            <Dropdown
              value={category}
              options={categoryOptions}
              ariaLabel={i18n.t('skillMarket.categories')}
              onChange={(value) => { setPage(1); setCategory(value); }}
            />
          </div>
          <button type="button" className="skill-marketplace-install" disabled={syncing} onClick={() => void refresh()}>{syncing ? i18n.t('skillMarket.refreshing') : i18n.t('skillMarket.refresh')}</button>
        </div>
      </div>
      <div className="skill-marketplace-filters" role="tablist" aria-label={i18n.t('skillMarket.filter')}>
        {MARKET_FILTERS.map((filter) => (
          <button
            key={filter.id}
            type="button"
            role="tab"
            aria-selected={sortBy === filter.id}
            className={sortBy === filter.id ? 'is-active' : undefined}
            onClick={() => { setPage(1); setSortBy(filter.id); }}
          >
            {i18n.t(filter.label)}
          </button>
        ))}
      </div>
      {(syncing || result.sync.skipped > 0) && <div className="skill-marketplace-sync" role="status"><span>{syncText}</span><span>{i18n.t('skillMarket.results', { count: result.total.toLocaleString(i18n.locale) })}</span></div>}
      {error ? <p className="skill-marketplace-error" role="alert">{error}</p> : null}
      {loading ? <p className="skill-marketplace-empty">{i18n.t('skillMarket.loading')}</p> : null}
      {!loading && result.items.length === 0 ? <p className="skill-marketplace-empty">{syncing ? i18n.t('skillMarket.wait') : i18n.t('skillMarket.empty')}</p> : null}
      <div className="skill-marketplace-grid">
        {result.items.map((entry) => (
          <article className="skill-marketplace-card" key={entry.catalogId}>
            {/* 标题+描述合并为一个可点击区域，避免描述区单独 button 产生焦点条 */}
            <button type="button" className="skill-marketplace-card-body" aria-label={i18n.t('skillMarket.viewNamed', { name: entry.name })} onClick={() => { setInstallOnly(false); setSelected(entry); }}>
              <span className="skill-marketplace-card-heading">
                <SkillIcon name={entry.name} iconUrl={entry.iconUrl} />
                <span>
                  <strong>{entry.name}</strong>
                  <small>{entry.namespace} · v{entry.version}</small>
                </span>
              </span>
              <p>{entry.description || entry.descriptionOriginal || i18n.t('capabilities.noDescription')}</p>
              <small className="skill-marketplace-detail-link">{i18n.t('skillMarket.details')}</small>
            </button>
            <div className="skill-marketplace-card-footer">
              <span className="skill-marketplace-tags">
                <em className="skill-marketplace-tag-category">{categoryLabel(entry.category)}</em>
                <em className="skill-marketplace-tag-downloads">
                  <PeerIcon name="download" size={12} />
                  <span>{entry.downloads.toLocaleString()}</span>
                </em>
                {entry.verified ? <em>{i18n.t('skillMarket.verified')}</em> : null}
              </span>
              <button type="button" className="skill-marketplace-install" onClick={() => { setInstallOnly(true); setSelected(entry); }}>{i18n.t('skillMarket.installTo')}</button>
            </div>
          </article>
        ))}
      </div>
      {totalPages > 1 ? (
        <nav className="skill-marketplace-pagination skill-marketplace-pagination--pages" aria-label={i18n.t('skillMarket.pages')}>
          <button type="button" className="pagination-arrow" aria-label={i18n.t('skillMarket.previous')} disabled={page <= 1} onClick={() => setPage((value) => Math.max(1, value - 1))}><PeerIcon name="chevronLeft" size={14} /></button>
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
          <button type="button" className="pagination-arrow" aria-label={i18n.t('skillMarket.next')} disabled={page >= totalPages} onClick={() => setPage((value) => Math.min(totalPages, value + 1))}><PeerIcon name="chevronRight" size={14} /></button>
        </nav>
      ) : null}
      {selected ? (
        <Overlay onClose={() => setSelected(null)} ariaLabel={selected.name} panelClassName="skill-marketplace-detail" onRequestClose={() => !installPending}>
          {({ requestClose }) => (<>
            <header className="skill-detail-header"><SkillIcon name={selected.name} iconUrl={selected.iconUrl} className="skill-avatar skill-detail-avatar" /><div className="skill-detail-heading"><div className="skill-detail-title-row"><h2>{selected.name}</h2><span className="skill-scope-badge">SkillHub</span></div><p>{selected.description || selected.descriptionOriginal}</p></div><button type="button" className="skill-detail-close" aria-label={i18n.t('projectAgent.list.close')} onClick={requestClose}><PeerIcon name="close" size={14} /></button></header>
            {!installOnly && <><div className="skill-detail-meta"><span>{categoryLabel(selected.category)}</span><span>v{selected.version}</span><code>{selected.namespace}/{selected.slug}</code></div>
            <div className="skill-detail-content">
              <details className="skill-detail-when"><summary><PeerIcon name="chevronRight" size={14} />{i18n.t('skillMarket.verification')}</summary>
                <p>{i18n.t('skillMarket.verificationDetail')}</p>
              </details>
              <div className="skill-marketplace-metrics" aria-label={i18n.t('skillMarket.stats')}>
                <span className="skill-marketplace-metric">
                  <PeerIcon name="download" size={14} />
                  <em>{i18n.t('skillMarket.downloads')}</em>
                  <strong>{selected.downloads.toLocaleString()}</strong>
                </span>
                <span className="skill-marketplace-metric">
                  <PeerIcon name="package" size={14} />
                  <em>{i18n.t('skillMarket.installs')}</em>
                  <strong>{selected.installs.toLocaleString()}</strong>
                </span>
                <span className="skill-marketplace-metric">
                  <PeerIcon name="star" size={14} />
                  <em>{i18n.t('skillMarket.stars')}</em>
                  <strong>{selected.stars.toLocaleString()}</strong>
                </span>
                </div>
              </div></>}
                <div className="skill-detail-content">
                <MarketplaceSkillInstall
                verb={i18n.t('skillMarket.verifyInstall')}
                install={(destination) => clientApi.installSkillHubSkill({
                  ...destination,
                  namespace: selected.namespace,
                  slug: selected.slug,
                  version: selected.version,
                  iconUrl: selected.iconUrl ?? null,
                })}
                formatError={error => formatSkillHubInstallError(error, i18n)}
                onPendingChange={setInstallPending}
                onInstalled={() => { setSelected(null); onInstalled?.(); }}
              />
            </div>
          </>)}
        </Overlay>
      ) : null}
    </section>
  );
}
