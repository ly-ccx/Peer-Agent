import { PeerIcon } from '../../ui/icons';
/**
 * 站点会话导入向导（Cookie only）。
 * 不导入密码；不展示 Cookie value。
 */
import { type DragEvent, useCallback, useEffect, useMemo, useState } from 'react';
import { clientApi } from '../../clientApi';
import { Overlay } from '../../app/components/Overlay';
import { Checkbox } from '../../ui/boolean-controls';

const BRAND_LOGO_SRC = './logo.png';

export interface SessionImportWizardProps {
  readonly open: boolean;
  readonly isZh: boolean;
  readonly onClose: () => void;
  readonly onImported?: (result: {
    readonly ok: boolean;
    readonly added?: number;
    readonly status?: string;
  }) => void;
}

type ProfileOption = {
  readonly profileId: string;
  readonly displayName: string;
  readonly directory: string;
  readonly hasCookieDb: boolean;
  readonly browserName: string;
};

type PreflightCheck = {
  readonly id: string;
  readonly status: 'ok' | 'missing' | 'blocked' | 'warn' | 'unsupported' | 'info';
  readonly title: string;
  readonly detail: string;
  readonly action?: 'open_full_disk_access' | 'install_browser' | 'none';
  readonly path?: string;
};

type Preflight = {
  readonly ok: boolean;
  readonly ready?: boolean;
  readonly blocked?: boolean;
  readonly checks?: readonly PreflightCheck[];
  readonly openFullDiskAccessSupported?: boolean;
  readonly guidance?: { readonly fullDiskAccess?: string };
  readonly error?: string;
  readonly dragTarget?: {
    readonly ok: boolean;
    readonly appPath?: string;
    readonly displayName?: string;
    readonly kind?: string;
    readonly isPackagedApp?: boolean;
    readonly iconDataUrl?: string | null;
    readonly error?: string;
  };
};

type SiteOption = {
  readonly registrableDomain: string;
  readonly cookieCount: number;
  readonly hostCount: number;
};

type Step = 'sources' | 'sites' | 'confirm' | 'working' | 'done';

export function SessionImportWizard({
  open,
  isZh,
  onClose,
  onImported,
}: SessionImportWizardProps) {
  const [step, setStep] = useState<Step>('sources');
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [preflight, setPreflight] = useState<Preflight | null>(null);
  const [openingSettings, setOpeningSettings] = useState(false);
  const [profiles, setProfiles] = useState<ProfileOption[]>([]);
  const [profileId, setProfileId] = useState<string | null>(null);
  const [sites, setSites] = useState<SiteOption[]>([]);
  const [selectedDomains, setSelectedDomains] = useState<Set<string>>(new Set());
  const [resultSummary, setResultSummary] = useState<string | null>(null);

  const t = useMemo(
    () => ({
      title: isZh ? '导入站点会话' : 'Import site session',
      subtitle: isZh
        ? '仅导入 Cookie / 登录状态，不会导入密码。'
        : 'Imports cookies / login sessions only — not passwords.',
      close: isZh ? '关闭' : 'Close',
      back: isZh ? '上一步' : 'Back',
      next: isZh ? '下一步' : 'Next',
      import: isZh ? '确认导入' : 'Import',
      loadingSources: isZh ? '正在查找浏览器…' : 'Looking for browsers…',
      loadingSites: isZh ? '正在扫描站点…' : 'Scanning sites…',
      importing: isZh ? '正在导入…' : 'Importing…',
      noSources: isZh
        ? '未发现可用的 Chrome / Chromium Profile，或缺少磁盘访问权限。'
        : 'No Chrome / Chromium profiles found, or disk access is denied.',
      noSites: isZh ? '该 Profile 下没有可导入的站点 Cookie。' : 'No importable site cookies in this profile.',
      pickProfile: isZh ? '选择浏览器 Profile' : 'Choose a browser profile',
      pickSites: isZh ? '选择要导入的站点' : 'Choose sites to import',
      confirm: isZh ? '确认导入' : 'Confirm import',
      cookies: isZh ? '条 Cookie' : 'cookies',
      hosts: isZh ? '主机' : 'hosts',
      selected: isZh ? '已选' : 'Selected',
      doneOk: isZh ? '已写入 Peer Browser（cookies_applied）。请打开站点确认是否仍需 MFA。' : 'Written to Peer Browser (cookies_applied). Open the site to verify MFA if needed.',
      donePartial: isZh ? '部分 Cookie 写入成功。' : 'Some cookies were applied.',
      doneFail: isZh ? '导入失败' : 'Import failed',
      risk: isZh
        ? '导入后登录态对所有 Peer Browser 标签共享。不会导入密码库。'
        : 'Imported sessions are shared across all Peer Browser tabs. Password vault is not imported.',
    }),
    [isZh],
  );

  const reset = useCallback(() => {
    setStep('sources');
    setLoading(false);
    setError(null);
    setPreflight(null);
    setOpeningSettings(false);
    setProfiles([]);
    setProfileId(null);
    setSites([]);
    setSelectedDomains(new Set());
    setResultSummary(null);
  }, []);

  const loadSources = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const res = await clientApi.listBrowserSessionSources();
      if (res?.preflight) {
        setPreflight(res.preflight as Preflight);
      } else {
        try {
          const pf = await clientApi.getBrowserSessionImportPreflight?.();
          if (pf) setPreflight(pf as Preflight);
        } catch {
          // optional
        }
      }
      if (!res?.ok) {
        setError(res?.error || t.noSources);
        setProfiles([]);
        return;
      }
      const flat: ProfileOption[] = [];
      for (const src of res.sources || []) {
        for (const p of src.profiles || []) {
          flat.push({
            profileId: p.profileId,
            displayName: p.displayName,
            directory: p.directory,
            hasCookieDb: p.hasCookieDb,
            browserName: src.browserName,
          });
        }
      }
      setProfiles(flat);
      if (flat.length === 0) {
        setError(res.error || t.noSources);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, [t.noSources]);

  useEffect(() => {
    if (!open) {
      reset();
      return;
    }
    let cancelled = false;
    void (async () => {
      await loadSources();
      if (cancelled) return;
    })();
    return () => {
      cancelled = true;
    };
  }, [open, reset, loadSources]);

  const openFullDiskAccess = useCallback(async () => {
    setOpeningSettings(true);
    try {
      const res = await clientApi.openFullDiskAccessSettings?.();
      if (res && res.ok === false) {
        setError(res.error || (isZh ? '无法打开系统设置' : 'Failed to open System Settings'));
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setOpeningSettings(false);
    }
  }, [isZh]);

  // Codex 同类链路：在 dragstart 同步调用主进程 startDrag，把真实 App 路径拖进“完全磁盘访问”列表。
  const revealAppInFinder = useCallback(async () => {
    try {
      const target = preflight?.dragTarget;
      if (target?.ok && target.appPath) {
        await clientApi.openPath?.(target.appPath);
        return;
      }
      const fresh = await clientApi.getAppDragTarget?.();
      if (fresh?.ok && fresh.appPath) {
        await clientApi.openPath?.(fresh.appPath);
        return;
      }
      await clientApi.openPath?.('/Applications');
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [preflight?.dragTarget]);

  const onAppDragStart = useCallback((event: DragEvent<HTMLElement>) => {
    const target = preflight?.dragTarget;
    if (!target?.ok || !target.appPath) {
      event.preventDefault();
      return;
    }
    try {
      // 给系统一个可见的拖影；真正的 file path 由主进程 startDrag 注入。
      event.dataTransfer?.setData('text/plain', target.displayName || target.appPath);
      event.dataTransfer!.effectAllowed = 'copyMove';
    } catch {
      // ignore dataTransfer quirks
    }
    try {
      clientApi.startAppDrag?.({ appPath: target.appPath });
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [preflight?.dragTarget]);

  const statusLabel = useCallback((status: PreflightCheck['status']) => {
    if (isZh) {
      switch (status) {
        case 'ok': return '通过';
        case 'missing': return '缺失';
        case 'blocked': return '需授权';
        case 'warn': return '警告';
        case 'unsupported': return '不支持';
        default: return '说明';
      }
    }
    switch (status) {
      case 'ok': return 'OK';
      case 'missing': return 'Missing';
      case 'blocked': return 'Blocked';
      case 'warn': return 'Warn';
      case 'unsupported': return 'N/A';
      default: return 'Info';
    }
  }, [isZh]);

  const loadSites = useCallback(
    async (id: string) => {
      setLoading(true);
      setError(null);
      setSites([]);
      setSelectedDomains(new Set());
      try {
        const res = await clientApi.listBrowserSessionSites(id);
        if (!res?.ok) {
          setError(res?.error || t.noSites);
          return;
        }
        const list = (res.sites || []).map((s) => ({
          registrableDomain: s.registrableDomain,
          cookieCount: s.cookieCount,
          hostCount: s.hostCount,
        }));
        setSites(list);
        if (list.length === 0) setError(t.noSites);
        setStep('sites');
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setLoading(false);
      }
    },
    [t.noSites],
  );

  const toggleDomain = (domain: string) => {
    setSelectedDomains((prev) => {
      const next = new Set(prev);
      if (next.has(domain)) next.delete(domain);
      else next.add(domain);
      return next;
    });
  };

  const runImport = useCallback(async () => {
    if (!profileId || selectedDomains.size === 0) return;
    setStep('working');
    setLoading(true);
    setError(null);
    try {
      const res = await clientApi.importBrowserSiteSession({
        profileId,
        registrableDomains: [...selectedDomains],
        includeSubdomains: true,
      });
      if (!res?.ok) {
        setError(res?.error || t.doneFail);
        setStep('confirm');
        onImported?.({ ok: false });
        return;
      }
      const summary =
        res.status === 'cookies_applied'
          ? `${t.doneOk} (+${res.added ?? 0})`
          : `${t.donePartial} (+${res.added ?? 0}, fail ${res.failed ?? 0})`;
      setResultSummary(summary);
      setStep('done');
      onImported?.({ ok: true, added: res.added, status: res.status });
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setStep('confirm');
      onImported?.({ ok: false });
    } finally {
      setLoading(false);
    }
  }, [onImported, profileId, selectedDomains, t.doneFail, t.doneOk, t.donePartial]);

  if (!open) return null;

  const selectedProfile = profiles.find((p) => p.profileId === profileId) || null;

  return (
    <Overlay
      onClose={onClose}
      ariaLabel={t.title}
      backdropClassName="session-import-overlay"
      panelClassName="session-import-modal"
    >
      {({ requestClose }) => <>
        <header className="session-import-header">
          <div>
            <h2 className="session-import-title">{t.title}</h2>
            <p className="session-import-sub">{t.subtitle}</p>
          </div>
          <button type="button" className="session-import-close" onClick={requestClose}>
            {t.close}
          </button>
        </header>

        {error ? <div className="session-import-error" role="alert">
          {/permission|denied|access|keychain|授权/i.test(error) ? (isZh ? '请检查磁盘访问权限与钥匙串授权后重试。' : 'Check disk access and keychain permissions, then retry.')
            : /lock|busy/i.test(error) ? (isZh ? '来源浏览器正在使用数据，请退出浏览器后重试。' : 'Close the source browser and retry.')
            : (isZh ? '暂时无法读取来源，请重试或选择其他来源。' : 'The source could not be read. Retry or choose another source.')}
          <details><summary><PeerIcon name="chevronRight" size={14} />{isZh ? '诊断详情' : 'Diagnostics'}</summary><p>{error}</p></details>
          {step === 'confirm' && <button onClick={() => { setError(null); setStep('sources'); }}>{isZh ? '换个来源' : 'Change source'}</button>}
        </div> : null}

        {step === 'sources' || (step === 'sites' && !profileId) ? (
          <section className="session-import-body">
            <section className="session-import-preflight" aria-label={isZh ? '权限自检' : 'Permission checks'}>
              <div className="session-import-preflight-head">
                <h3 className="session-import-section-title">{isZh ? '权限自检' : 'Permission checks'}</h3>
                <div className="session-import-preflight-actions">
                  <button type="button" className="session-import-close" disabled={loading} onClick={() => void loadSources()}>
                    {isZh ? '重新检测' : 'Re-check'}
                  </button>
                  {preflight?.checks?.some((c) => c.action === 'open_full_disk_access') ? (
                    <button
                      type="button"
                      className="session-import-close"
                      disabled={openingSettings}
                      onClick={() => void openFullDiskAccess()}
                    >
                      {openingSettings
                        ? (isZh ? '打开中…' : 'Opening…')
                        : (isZh ? '打开完全磁盘访问权限' : 'Open Full Disk Access')}
                    </button>
                  ) : null}
                </div>
              </div>
              <p className="session-import-hint">
                {preflight?.guidance?.fullDiskAccess
                  || (isZh
                    ? '导入需读取浏览器用户数据目录。若系统拒绝，请授予完全磁盘访问权限并完全退出后重启 Peer Agent。'
                    : 'Import needs browser user-data access. If blocked, grant Full Disk Access and fully relaunch Peer Agent.')}
              </p>
              <div className="session-import-drag-card">
                {preflight?.dragTarget?.ok ? (
                  <button
                    type="button"
                    className="session-import-drag-handle"
                    draggable
                    onDragStart={onAppDragStart}
                    title={isZh ? '拖到“完全磁盘访问权限”列表' : 'Drag into Full Disk Access list'}
                  >
                    <img
                      className="session-import-drag-icon"
                      src={preflight.dragTarget.iconDataUrl || BRAND_LOGO_SRC}
                      alt="Peer Agent"
                      draggable={false}
                      onError={(e) => {
                        const img = e.currentTarget;
                        if (img.src.endsWith('/logo.png') || img.src.endsWith('./logo.png')) return;
                        img.src = BRAND_LOGO_SRC;
                      }}
                    />
                    <span className="session-import-drag-meta">
                      <strong>{preflight.dragTarget.displayName || 'Peer Agent'}</strong>
                      <span>
                        {isZh
                          ? '按住图标，拖到系统设置 → 完全磁盘访问权限列表中（列表不会自动出现 App，必须拖进去）'
                          : 'Drag this icon into System Settings → Full Disk Access (apps never auto-appear; drag is required)'}
                      </span>
                    </span>
                  </button>
                ) : (
                  <div className="session-import-drag-meta" style={{ padding: 6 }}>
                    <strong>{isZh ? '未识别到可拖拽的 App' : 'No draggable app detected'}</strong>
                    <span>
                      {isZh
                        ? '请点“在 Finder 中显示 App”，手动把 Peer Agent.app 拖进列表。'
                        : 'Use “Reveal app in Finder” and drag Peer Agent.app into the list manually.'}
                    </span>
                  </div>
                )}
                <div className="session-import-drag-steps">
                  <ol>
                    <li>{isZh ? '点击“打开完全磁盘访问权限”' : 'Open Full Disk Access settings'}</li>
                    <li>{isZh ? '把上方 App 图标拖进列表并打开开关' : 'Drag the app icon into the list and enable it'}</li>
                    <li>{isZh ? '完全退出并重启 Peer Agent，再点“重新检测”' : 'Fully quit & relaunch Peer Agent, then Re-check'}</li>
                  </ol>
                </div>
                <div style={{ marginTop: 8 }}>
                  <button type="button" className="session-import-close" onClick={() => void revealAppInFinder()}>
                    {isZh ? '在 Finder 中显示 App' : 'Reveal app in Finder'}
                  </button>
                </div>
              </div>
              <ul className="session-import-preflight-list">
                {(preflight?.checks || []).map((check) => (
                  <li key={check.id} className={`session-import-preflight-item is-${check.status}`}>
                    <div className="session-import-preflight-item-top">
                      <span className="session-import-preflight-status">{statusLabel(check.status)}</span>
                      <strong>{check.title}</strong>
                    </div>
                    <p>{check.detail}</p>
                  </li>
                ))}
                {!preflight?.checks?.length && !loading ? (
                  <li className="session-import-preflight-item is-info">
                    <p>{isZh ? '正在准备自检项…' : 'Preparing checks…'}</p>
                  </li>
                ) : null}
              </ul>
            </section>
            <h3 className="session-import-section-title">{t.pickProfile}</h3>
            {loading ? <p className="session-import-hint">{t.loadingSources}</p> : null}
            <ul className="session-import-list">
              {profiles.map((p) => (
                <li key={p.profileId}>
                  <button
                    type="button"
                    className="session-import-list-btn"
                    disabled={!p.hasCookieDb || loading}
                    onClick={() => {
                      setProfileId(p.profileId);
                      void loadSites(p.profileId);
                    }}
                  >
                    <span className="session-import-list-main">
                      {p.browserName} · {p.displayName}
                    </span>
                    <span className="session-import-list-meta">{p.directory}</span>
                  </button>
                </li>
              ))}
            </ul>
          </section>
        ) : null}

        {step === 'sites' && profileId ? (
          <section className="session-import-body">
            <h3 className="session-import-section-title">{t.pickSites}</h3>
            {loading ? <p className="session-import-hint">{t.loadingSites}</p> : null}
            <ul className="session-import-list session-import-list--check">
              {sites.map((s) => {
                const checked = selectedDomains.has(s.registrableDomain);
                return (
                  <li key={s.registrableDomain}>
                    <label className="session-import-check">
                      <Checkbox
                        checked={checked}
                        onChange={() => toggleDomain(s.registrableDomain)}
                        aria-label={`${s.registrableDomain} ${checked ? t.selected : ''}`.trim()}
                      />
                      <span className="session-import-list-main">{s.registrableDomain}</span>
                      <span className="session-import-list-meta">
                        {s.cookieCount} {t.cookies} · {s.hostCount} {t.hosts}
                      </span>
                    </label>
                  </li>
                );
              })}
            </ul>
            <footer className="session-import-footer">
              <button
                type="button"
                className="session-import-btn"
                onClick={() => {
                  setStep('sources');
                  setProfileId(null);
                  setSites([]);
                  setSelectedDomains(new Set());
                }}
              >
                {t.back}
              </button>
              <button
                type="button"
                className="session-import-btn session-import-btn--primary"
                disabled={selectedDomains.size === 0}
                onClick={() => setStep('confirm')}
              >
                {t.next} ({t.selected} {selectedDomains.size})
              </button>
            </footer>
          </section>
        ) : null}

        {step === 'confirm' || step === 'working' ? (
          <section className="session-import-body">
            <h3 className="session-import-section-title">{t.confirm}</h3>
            <p className="session-import-hint">
              {selectedProfile
                ? `${selectedProfile.browserName} · ${selectedProfile.displayName}`
                : profileId}
            </p>
            <ul className="session-import-list">
              {[...selectedDomains].map((d) => (
                <li key={d} className="session-import-static-item">
                  {d}
                </li>
              ))}
            </ul>
            <p className="session-import-risk">{t.risk}</p>
            <footer className="session-import-footer">
              <button
                type="button"
                className="session-import-btn"
                disabled={loading}
                onClick={() => setStep('sites')}
              >
                {t.back}
              </button>
              <button
                type="button"
                className="session-import-btn session-import-btn--primary"
                disabled={loading}
                onClick={() => void runImport()}
              >
                {loading ? t.importing : error ? (isZh ? '重试导入' : 'Retry import') : t.import}
              </button>
            </footer>
          </section>
        ) : null}

        {step === 'done' ? (
          <section className="session-import-body">
            <p className="session-import-hint">{resultSummary}</p>
            <footer className="session-import-footer">
              <button type="button" className="session-import-btn session-import-btn--primary" onClick={requestClose}>
                {t.close}
              </button>
            </footer>
          </section>
        ) : null}
      </>}
    </Overlay>
  );
}
