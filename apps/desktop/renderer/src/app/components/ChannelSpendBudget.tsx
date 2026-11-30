import { useEffect, useRef, useState } from 'react';
import type { ChannelBudgetView, ChannelSpendAnchor, ChannelSpendBudgetConfig } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { budgetMoney, budgetOrigin, budgetReset, budgetSummary } from './accountUsagePresentation';

const spendPage = 'https://aistudio.google.com/spend';

type Draft = { limit: string; amount: string; project: string; anchorLimit: string; warning: string; critical: string; shared: string };
const emptyDraft: Draft = { limit: '', amount: '', project: '', anchorLimit: '', warning: '80', critical: '95', shared: '' };

function manualDraft(view: ChannelBudgetView): Draft {
  return {
    ...emptyDraft,
    limit: view.config?.monthlyLimitUsd ?? '',
    warning: String((view.config?.warnThresholds?.[0] ?? 0.8) * 100),
    critical: String((view.config?.warnThresholds?.[1] ?? 0.95) * 100),
    shared: view.config?.sharedProjectKey ?? '',
    project: view.localBudget?.anchor?.projectLabel ?? '',
  };
}

export function ChannelSpendBudget({ groupId, selectedGroup, onSelectGroup, gemini, view, zh, reload }: {
  groupId: string;
  selectedGroup: string | null;
  onSelectGroup: (id: string) => void;
  gemini: boolean;
  view?: ChannelBudgetView;
  zh: boolean;
  reload: (id: string) => Promise<ChannelBudgetView>;
}) {
  const [mode, setMode] = useState<'manual' | 'browser' | null>(null);
  const [draft, setDraft] = useState(emptyDraft);
  const [preview, setPreview] = useState<{ previewId: string; anchor: ChannelSpendAnchor } | null>(null);
  const sync = useRef<string | null>(null);
  const openRevision = useRef<string | undefined>(undefined);
  const manualBase = useRef<{ view: ChannelBudgetView; draft: Draft } | null>(null);
  const currentGroup = useRef(selectedGroup);
  currentGroup.current = selectedGroup;
  const mounted = useRef(true);
  const start = useRef<HTMLButtonElement>(null);
  const manual = useRef<HTMLButtonElement>(null);
  const lock = useRef(false);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState('');
  const [confirmClear, setConfirmClear] = useState(false);
  const current = view?.localBudget;
  const manualConflict = mode === 'manual' && manualBase.current && view &&
    manualBase.current.view.revision !== view.revision;

  useEffect(() => {
    mounted.current = true;
    const invalidated = clientApi.onBillingSyncInvalidated(({ syncId }) => {
      if (sync.current !== syncId) return;
      setPreview(null);
      setNotice(zh ? '页面已变化，请重新读取。' : 'The page changed. Read it again.');
    });
    const closed = clientApi.onBillingSyncClosed(({ syncId }) => {
      if (sync.current !== syncId) return;
      sync.current = null;
      setPreview(null);
      setMode(null);
      start.current?.focus();
    });
    return () => {
      mounted.current = false;
      invalidated();
      closed();
      if (sync.current) void clientApi.llmCloseBillingSync({ syncId: sync.current }).catch(() => {});
      sync.current = null;
    };
  }, [zh]);

  useEffect(() => {
    if (sync.current && (selectedGroup !== groupId ||
      (openRevision.current && view?.revision && openRevision.current !== view.revision))) {
      const syncId = sync.current;
      sync.current = null;
      setPreview(null);
      setMode(null);
      setNotice(zh ? '预览已失效，请重新同步。' : 'The preview expired. Start a new sync.');
      void clientApi.llmCloseBillingSync({ syncId }).catch(() => {});
    }
  }, [groupId, selectedGroup, view?.revision, zh]);

  const run = async (operation: () => Promise<void>) => {
    if (lock.current) return;
    lock.current = true;
    setBusy(true);
    setNotice('');
    try { await operation(); }
    catch (error) {
      if (mounted.current) {
        const conflict = /version_changed|revision/i.test(String(error));
        setNotice(conflict
          ? (zh ? '配置已更新。请检查输入后重试。' : 'The configuration changed. Review your entries and retry.')
          : (zh ? '操作失败。请检查金额、项目关联或服务状态后重试。' : 'The action failed. Check the amounts, project link, or service status and retry.'));
        await reload(groupId).catch(() => {});
      }
    } finally {
      lock.current = false;
      if (mounted.current) setBusy(false);
    }
  };
  const close = () => {
    const id = sync.current;
    sync.current = null;
    manualBase.current = null;
    setPreview(null);
    setMode(null);
    setNotice('');
    if (id) void clientApi.llmCloseBillingSync({ syncId: id }).catch(() => {});
    (id ? start : manual).current?.focus();
  };
  const openManual = () => void run(async () => {
    onSelectGroup(groupId);
    close();
    const loaded = view ?? await reload(groupId);
    if (!mounted.current) return;
    const initial = manualDraft(loaded);
    manualBase.current = { view: loaded, draft: initial };
    setDraft(initial);
    setMode('manual');
  });
  const reviewManualChange = () => void run(async () => {
    const base = manualBase.current;
    const loaded = await reload(groupId);
    if (!base || manualBase.current !== base) return;
    const incoming = manualDraft(loaded);
    setDraft(previous => {
      const merged = { ...incoming };
      for (const key of Object.keys(merged) as (keyof Draft)[]) {
        if (previous[key] !== base.draft[key]) merged[key] = previous[key];
      }
      return merged;
    });
    manualBase.current = { view: loaded, draft: incoming };
    setNotice(zh ? '已载入最新配置并保留你的输入，请核对后保存。'
      : 'Latest settings loaded. Your edits are preserved for review.');
  });
  const openBrowser = () => void run(async () => {
    onSelectGroup(groupId);
    currentGroup.current = groupId;
    openRevision.current = view?.revision;
    const result = await clientApi.llmOpenBillingSync({ groupId });
    if (!result.ok) { setNotice(reasonCopy(result.reason, zh)); return; }
    if (!mounted.current || currentGroup.current !== groupId) { await clientApi.llmCloseBillingSync({ syncId: result.syncId }); return; }
    sync.current = result.syncId;
    setMode('browser');
    setPreview(null);
  });
  const read = () => void run(async () => {
    const syncId = sync.current;
    if (!syncId) return;
    const result = await clientApi.llmReadBillingSync({ syncId });
    if (sync.current !== syncId) return;
    if (!result.ok) { setPreview(null); setNotice(reasonCopy(result.reason, zh)); return; }
    setPreview(result);
    setDraft({ ...emptyDraft, amount: result.anchor.amountUsd, anchorLimit: result.anchor.monthlyLimitUsd ?? '',
      project: result.anchor.projectLabel ?? '' });
  });
  const save = () => void run(async () => {
    if (preview && sync.current) {
      const result = await clientApi.llmConfirmBillingSync({ syncId: sync.current, previewId: preview.previewId,
        amountUsd: draft.amount.trim(), monthlyLimitUsd: draft.anchorLimit.trim() || undefined, projectLabel: draft.project.trim() });
      if (!result.ok) {
        if (result.reason === 'preview_expired') setPreview(null);
        setNotice(reasonCopy(result.reason, zh));
        return;
      }
    } else {
      const base = manualBase.current?.view;
      if (!base) return;
      const observed = new Date().toISOString();
      const anchor: ChannelSpendAnchor | undefined = draft.amount.trim() ? {
        periodKey: base.periodKey,
        amountUsd: draft.amount.trim(),
        source: 'manual',
        capturedAtUtc: observed,
        projectLabel: draft.project.trim() || undefined,
      } : base.config?.anchor;
      const sharedProjectKey = draft.shared.trim() || undefined;
      const config: ChannelSpendBudgetConfig = {
        ...base.config,
        enabled: Boolean(draft.limit.trim() || anchor || sharedProjectKey),
        monthlyLimitUsd: draft.limit.trim() || undefined,
        policy: 'warn_only',
        warnThresholds: [Number(draft.warning) / 100, Number(draft.critical) / 100],
        sharedProjectKey,
        anchor,
      };
      await clientApi.llmSaveSpendBudget({ groupId, revision: base.revision, config });
    }
    close();
    await reload(groupId);
    setNotice(zh ? '已保存预算。' : 'Budget saved.');
  });
  const clear = () => void run(async () => {
    const result = await clientApi.llmClearBillingSyncSession();
    setConfirmClear(false);
    setNotice(result.ok ? (zh ? '已清除 Google 账单登录态。' : 'Google billing sign-in cleared.')
      : reasonCopy(result.reason, zh));
  });
  const field = (key: keyof Draft, label: string, decimal = false) => (
    <label>{label}<input className="ui-input" value={draft[key]} maxLength={decimal ? 64 : 150}
      inputMode={decimal ? 'decimal' : undefined}
      onChange={event => setDraft(value => ({ ...value, [key]: event.target.value }))} /></label>
  );

  return <section className="channel-spend" aria-label={zh ? '月度支出预算' : 'Monthly spend budget'}>
    <div className="account-usage-section-heading">
      <h4>{zh ? '月度支出预算' : 'Monthly spend budget'}</h4>
      {current && <span className="account-usage-badge">{current.periodKey}</span>}
    </div>
    {current && <div className="channel-spend-amounts" data-alert={current.alertLevel}>
      <strong>{budgetSummary(current, zh)}</strong>
      {current.percentUsed != null && <div className="account-usage-track channel-spend-track" role="progressbar"
        aria-label={zh ? '本月预算已用比例' : 'Monthly budget used'} aria-valuemin={0} aria-valuemax={100}
        aria-valuenow={Math.max(0, Math.min(100, current.percentUsed))} aria-valuetext={budgetSummary(current, zh)}>
        <span style={{ transform: `scaleX(${Math.max(0, Math.min(100, current.percentUsed)) / 100})` }} />
      </div>}
      <p>{budgetOrigin(current, zh)} · {current.scopeLabel === 'shared_project' ? (zh ? '共享项目' : 'Shared project')
        : (zh ? '当前渠道组' : 'Current channel group')}</p>
      {current.anchor && <p>{zh ? '校准于' : 'Calibrated'} {budgetReset(current.anchor.capturedAtUtc, current.resetTimezone, zh)}
        {current.anchor.projectLabel ? ` · ${current.anchor.projectLabel}` : ''}</p>}
      <p>{zh ? '下次重置' : 'Next reset'} {budgetReset(current.nextResetAtUtc, current.resetTimezone, zh)} · {current.resetTimezone}</p>
      {current.anchorExpired && <p>{zh ? '上期锚点已到期。' : 'The previous anchor has expired.'}</p>}
      {current.coverage !== 'complete' && <p>{zh
        ? `本地用量覆盖${current.coverage === 'none' ? '未知' : '不完整'}，未定价请求 ${current.unpricedRequestCount}${current.truncated ? '（扫描已截断）' : ''}。`
        : `Local coverage is ${current.coverage === 'none' ? 'unknown' : 'partial'}. Unpriced requests: ${current.unpricedRequestCount}${current.truncated ? ' (scan truncated)' : ''}.`}</p>}
      {current.anchorActive && <p>{zh ? '官方读数可能延迟。应用外费用须再次校准。' : 'Official figures can lag. Recalibrate for spending outside Peer Agent.'}</p>}
    </div>}
    <div className="channel-spend-actions">
      {gemini && <button ref={start} className="account-usage-refresh" type="button" disabled={busy} onClick={openBrowser}>
        {zh ? '同步 AI Studio 支出' : 'Sync AI Studio spend'}</button>}
      <button ref={manual} className="account-usage-refresh" type="button" disabled={busy} onClick={openManual}>
        {zh ? '校准 / 设置上限' : 'Calibrate / set limit'}</button>
      {gemini && <>
        <button className="account-usage-refresh" type="button" onClick={() => void run(async () => { await clientApi.openBrowserExternal(spendPage); })}>
          {zh ? '打开 AI Studio 支出页' : 'Open AI Studio Spend'}</button>
        <button className="account-usage-refresh" type="button" disabled={busy} onClick={() => setConfirmClear(!confirmClear)}>
          {zh ? '清除账单登录态' : 'Clear billing sign-in'}</button>
      </>}
    </div>
    {confirmClear && <div className="channel-spend-actions">
      <span>{zh ? '清除隔离窗口的 Google 登录态？' : 'Clear the Google sign-in in the billing window?'}</span>
      <button className="account-usage-refresh" type="button" disabled={busy} onClick={clear}>{zh ? '确认清除' : 'Confirm clear'}</button>
      <button className="account-usage-refresh" type="button" onClick={() => setConfirmClear(false)}>{zh ? '取消' : 'Cancel'}</button>
    </div>}
    {mode && <div className="channel-spend-editor">
      {mode === 'browser' && !preview && <p>{zh ? '在独立窗口完成登录和项目选择后，读取支出页。' : 'Sign in and select the project in the billing window, then read the Spend page.'}</p>}
      {preview && <p>{zh ? '观察到' : 'Observed'} {preview.anchor.projectLabel} · {preview.anchor.periodKey} · {budgetMoney(preview.anchor.amountUsd, zh)}
        {preview.anchor.monthlyLimitUsd && ` / ${budgetMoney(preview.anchor.monthlyLimitUsd, zh)}`}
        {' · '}{budgetReset(preview.anchor.capturedAtUtc, current?.resetTimezone ?? 'America/Los_Angeles', zh)}</p>}
      {preview && (draft.amount.trim() !== preview.anchor.amountUsd ||
        draft.anchorLimit.trim() !== (preview.anchor.monthlyLimitUsd ?? '') ||
        draft.project.trim() !== (preview.anchor.projectLabel ?? '')) &&
        <p>{zh ? '已调整预览值，将按表单内容保存。' : 'This preview was edited. The form values will be saved.'}</p>}
      {(mode === 'manual' || preview) && <div className="channel-spend-fields">
        {mode === 'manual' ? field('limit', zh ? '每月上限（USD）' : 'Monthly limit (USD)', true)
          : field('anchorLimit', zh ? '观察到的上限（USD）' : 'Observed limit (USD)', true)}
        {field('amount', zh ? '官方已用（USD）' : 'Official spend (USD)', true)}
        {field('project', zh ? '项目名称' : 'Project name')}
        {mode === 'manual' && <>
          {field('warning', zh ? '预警（%）' : 'Warning (%)', true)}
          {field('critical', zh ? '高风险预警（%）' : 'Critical (%)', true)}
          {field('shared', zh ? '共享项目标识（可选）' : 'Shared project identifier (optional)')}
        </>}
      </div>}
      <div className="channel-spend-actions">
        {mode === 'browser' && <button className="account-usage-refresh" type="button" disabled={busy} onClick={read}>
          {zh ? '读取当前页面数值' : 'Read current page'}</button>}
        {manualConflict && <button className="account-usage-refresh" type="button" disabled={busy} onClick={reviewManualChange}>
          {zh ? '载入最新配置' : 'Load latest settings'}</button>}
        {(preview || mode === 'manual') && <button className="account-usage-refresh" type="button" disabled={busy || Boolean(manualConflict)} onClick={save}>
          {zh ? '确认保存' : 'Confirm and save'}</button>}
        <button className="account-usage-refresh" type="button" onClick={close}>{zh ? '取消' : 'Cancel'}</button>
      </div>
    </div>}
    <p className="channel-spend-notice" role="status" aria-live="polite" aria-busy={busy}>
      {manualConflict ? (zh ? '配置已更新。载入最新配置以保留输入并核对改动。'
        : 'Settings changed. Load the latest version to keep your edits and review the changes.') : notice}
    </p>
  </section>;
}

function reasonCopy(reason: string, zh: boolean): string {
  switch (reason) {
    case 'preview_expired': case 'sync_expired':
      return zh ? '预览已失效，请重新同步。' : 'The preview expired. Start a new sync.';
    case 'clear_failed':
      return zh ? '登录态未能完全清除，请重试。' : 'Sign-in data could not be fully cleared. Try again.';
    case 'save_failed': case 'invalid_amount_or_project':
      return zh ? '保存失败。请检查金额和项目名称后重试。' : 'Unable to save. Check the amounts and project name, then retry.';
    case 'open_spend_page':
      return zh ? '请登录并切换到 AI Studio 支出页。登录遇阻时，可在系统浏览器打开并手动校准。'
        : 'Sign in and return to AI Studio Spend. If sign-in is blocked, open the system browser and calibrate manually.';
    case 'embedded_login_blocked':
      return zh ? 'Google 阻止了内置浏览器登录。请在系统浏览器打开并手动校准。'
        : 'Google blocked embedded sign-in. Open the system browser and calibrate manually.';
    case 'project_unconfirmed':
      return zh ? '未读到已选项目。请核对支出页的项目选择，或手动校准。'
        : 'The selected project is unreadable. Check the project selector or calibrate manually.';
    case 'show_spend_window':
      return zh ? '请显示支出窗口后重试。' : 'Show the Spend window and retry.';
    default:
      return zh ? '无法读取支出。你可以在系统浏览器查看后手动校准。' : 'Unable to read spend. Open the system browser and calibrate manually.';
  }
}
