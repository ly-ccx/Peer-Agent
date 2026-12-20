import { randomUUID } from 'node:crypto';

export const BILLING_PARTITION = 'persist:provider-billing-google-ai';
export const AI_STUDIO_SPEND = 'https://aistudio.google.com/spend';
export const AI_STUDIO_LIMITS = 'https://aistudio.google.com/rate-limit';
const NAVIGATION_HOSTS = new Set(['aistudio.google.com', 'accounts.google.com', 'accounts.youtube.com']);
const READ_WORLD = 1012;

function secureUrl(value) {
  try {
    const url = new URL(value);
    return url.protocol === 'https:' && !url.username && !url.password && !url.port ? url : null;
  } catch { return null; }
}

export function isBillingNavigation(value) {
  return NAVIGATION_HOSTS.has(secureUrl(value)?.hostname);
}

export function isSpendPage(value) {
  const url = secureUrl(value);
  return url?.hostname === 'aistudio.google.com' &&
    (url.pathname === '/spend' || url.pathname.startsWith('/spend/'));
}

// Pass only the cap section's visible text. The page body never leaves its isolated world.
export function parseVisibleSpend(text) {
  const cap = /Monthly\s+spend\s+cap|每月支出上限|月度支出上限/iu;
  const marker = text.match(cap);
  if (!marker) return { ok: false, reason: 'cap_not_found' };
  const section = text.slice(marker.index, marker.index + 280);
  const dollars = '(?:US\\$|USD[ \\t]*|\\$)[ \\t]*(\\d{1,3}(?:,\\d{3})+(?:\\.\\d{1,8})?|\\d+(?:\\.\\d{1,8})?)(?![\\d.,])';
  const pair = section.match(new RegExp(dollars + '\\s*[/／]\\s*' + dollars, 'iu'));
  if (pair) {
    return { ok: true, spendUsd: pair[1].replaceAll(',', ''), limitUsd: pair[2].replaceAll(',', ''), currency: 'USD' };
  }
  const spend = section.match(new RegExp(dollars, 'iu'));
  if (spend && /no (?:spend )?(?:cap|limit)|unlimited|未设置(?:支出)?上限|无(?:支出)?上限|不限额/iu.test(section)) {
    return { ok: true, spendUsd: spend[1].replaceAll(',', ''), currency: 'USD' };
  }
  return { ok: false, reason: 'spend_unrecognized' };
}

// This read-only DOM function is serialized into the dedicated world. Its only
// output is a bounded label and a project-selection identity used locally on confirm.
function selectProject() {
  const clean = (value) => {
    const s = typeof value === 'string' ? value.trim() : '';
    return s.length <= 150 && s && !/[\u0000-\u001f\u007f@]/u.test(s) ? s : '';
  };
  const visible = (node) => node.getClientRects().length > 0 && getComputedStyle(node).visibility === 'visible';
  const controlLabel = /^(?:google cloud )?project\b|^项目/u;
  for (const control of document.querySelectorAll('select, [role="combobox"], button[aria-haspopup], [aria-label]')) {
    if (!visible(control)) continue;
    const label = control.getAttribute('aria-label') || control.labels?.[0]?.innerText ||
      document.getElementById(control.getAttribute('aria-labelledby') || '')?.innerText || '';
    const text = control.innerText?.trim() || '';
    if (!controlLabel.test(label.trim().toLowerCase()) && !controlLabel.test(text.toLowerCase())) continue;
    const selected = control.selectedOptions?.[0]?.label ||
      control.getAttribute('aria-valuetext') || control.value ||
      text.replace(/^(?:(?:Google Cloud )?Project|项目)\s*[:：]?\s*/iu, '');
    const name = clean(selected);
    if (name && !/^(?:select|choose)\b|^请选择|^选择项目$/iu.test(name)) {
      return { name, selectedValue: clean(control.value) || name };
    }
  }
  return null;
}

function readScript(projectOnly) {
  return `(() => {
    const project = (${selectProject.toString()})();
    if (${projectOnly}) return project ? project.selectedValue : null;
    const text = document.body?.innerText?.slice(0, 60000) || '';
    if (/This browser or app may not be secure|此浏览器或应用可能不安全/i.test(text)) {
      return { ok: false, reason: 'embedded_login_blocked' };
    }
    const parse = (${parseVisibleSpend.toString()});
    const marker = /^(?:Monthly\\s+spend\\s+cap|每月支出上限|月度支出上限)(?:\\s*[（(][^）)]+[）)])?$/iu;
    const headings = document.querySelectorAll('h1, h2, h3, h4, [role="heading"], span, div, p');
    let result = { ok: false, reason: 'cap_not_found' };
    for (const heading of Array.from(headings).slice(0, 3000)) {
      if (!marker.test(heading.textContent?.trim() || '') || !heading.getClientRects().length ||
        getComputedStyle(heading).visibility !== 'visible') continue;
      for (let card = heading, depth = 0; card && card !== document.body && depth < 4; card = card.parentElement, depth++) {
        const section = card.innerText || '';
        if (section.length > 420) break;
        result = parse(section);
        if (result.ok) {
          return project ? { ...result, projectLabel: project.name, selectedValue: project.selectedValue }
            : { ok: false, reason: 'project_unconfirmed' };
        }
      }
    }
    return result;
  })()`;
}

export function createProviderBillingSync({
  BrowserWindow, session, getProvider, readBudget, saveBudget, now = () => new Date(),
}) {
  let active = null;
  let operation = 0;
  let clearing = false;
  let billingSession;

  function partition() {
    if (billingSession) return billingSession;
    billingSession = session.fromPartition(BILLING_PARTITION);
    billingSession.setPermissionRequestHandler((_contents, _kind, respond) => respond(false));
    billingSession.setPermissionCheckHandler(() => false);
    billingSession.on('will-download', event => event.preventDefault());
    return billingSession;
  }

  function ownsContents(contents) {
    return !!billingSession && contents?.session === billingSession;
  }

  function discard() {
    const record = active;
    active = null;
    operation += 1;
    if (record && !record.window.isDestroyed()) record.window.destroy();
  }

  const fail = reason => ({ ok: false, reason });
  const owns = (caller, syncId) => active?.caller === caller && active.syncId === syncId &&
    !active.window.isDestroyed() ? active : null;

  async function open(caller, groupId) {
    if (clearing) return fail('clearing_session');
    const provider = await getProvider(groupId);
    if (provider?.channelId !== 'google-ai' || provider.authMethod !== 'api_key' ||
      secureUrl(provider.baseUrl)?.hostname !== 'generativelanguage.googleapis.com') return fail('unsupported_channel');
    discard();
    const openOperation = operation;
    let state;
    try { state = await readBudget({ groupId }); } catch { return fail('budget_unavailable'); }
    if (openOperation !== operation || caller.isDestroyed()) return fail('sync_expired');
    const window = new BrowserWindow({
      width: 940, height: 700, minWidth: 560, minHeight: 420,
      title: 'AI Studio · Spend',
      show: true,
      webPreferences: { session: partition(), sandbox: true, contextIsolation: true, nodeIntegration: false,
        webSecurity: true, webviewTag: false, devTools: false, navigateOnDragDrop: false },
    });
    const syncId = randomUUID();
    const record = { caller, groupId, syncId, window, state, epoch: 0, preview: null };
    active = record;
    const invalidate = () => {
      record.epoch += 1;
      if (record.preview && !caller.isDestroyed()) caller.send('billing-sync:invalidated', { syncId });
      record.preview = null;
    };
    const contents = window.webContents;
    const guard = (event, value) => {
      if (!isBillingNavigation(typeof value === 'string' ? value : event.url)) event.preventDefault();
    };
    contents.on('will-navigate', guard);
    contents.on('will-frame-navigate', guard);
    contents.on('will-redirect', guard);
    contents.on('will-attach-webview', event => event.preventDefault());
    contents.on('did-start-navigation', invalidate);
    contents.on('did-navigate-in-page', invalidate);
    contents.setWindowOpenHandler(() => ({ action: 'deny' }));
    const closer = () => { if (active === record) discard(); };
    caller.once('destroyed', closer);
    window.once('closed', () => {
      caller.removeListener('destroyed', closer);
      if (active === record) active = null;
      invalidate();
      if (!caller.isDestroyed()) caller.send('billing-sync:closed', { syncId });
    });
    window.loadURL(AI_STUDIO_SPEND).catch(() => {});
    return { ok: true, syncId };
  }

  async function read(caller, syncId) {
    const record = owns(caller, syncId);
    if (!record) return fail('sync_expired');
    record.preview = null;
    const epoch = ++record.epoch;
    const contents = record.window.webContents;
    const url = contents.getURL();
    if (!isSpendPage(url)) return fail('open_spend_page');
    if (!record.window.isVisible() || record.window.isMinimized()) return fail('show_spend_window');
    const observed = now().toISOString();
    try {
      const result = await contents.executeJavaScriptInIsolatedWorld(READ_WORLD, [{ code: readScript(false) }]);
      if (owns(caller, syncId) !== record || record.epoch !== epoch || contents.getURL() !== url) return fail('sync_expired');
      if (!result?.ok) return fail(result?.reason || 'spend_unrecognized');
      const current = await readBudget({ groupId: record.groupId, nowUtc: observed });
      if (owns(caller, syncId) !== record || record.epoch !== epoch || current.revision !== record.state.revision ||
          current.periodKey !== record.state.periodKey) return fail('sync_expired');
      const anchor = { periodKey: current.periodKey, amountUsd: result.spendUsd, monthlyLimitUsd: result.limitUsd,
        source: 'ai_studio_browser', projectLabel: result.projectLabel, capturedAtUtc: observed };
      const previewId = randomUUID();
      record.preview = { previewId, anchor, epoch, url, selectedValue: result.selectedValue };
      return { ok: true, previewId, anchor };
    } catch { return fail('spend_unrecognized'); }
  }

  async function confirm(caller, input) {
    const record = owns(caller, input?.syncId);
    const preview = record?.preview;
    if (!preview || preview.previewId !== input.previewId || record.saving) return fail('preview_expired');
    if (typeof input.amountUsd !== 'string' || input.amountUsd.length > 64 ||
        typeof input.projectLabel !== 'string' || !input.projectLabel.trim() || input.projectLabel.length > 150 ||
        input.monthlyLimitUsd !== undefined && (typeof input.monthlyLimitUsd !== 'string' || input.monthlyLimitUsd.length > 64)) {
      return fail('invalid_amount_or_project');
    }
    const contents = record.window.webContents;
    if (!isSpendPage(contents.getURL()) || contents.getURL() !== preview.url) return fail('preview_expired');
    record.saving = true;
    try {
      const selected = await contents.executeJavaScriptInIsolatedWorld(READ_WORLD, [{ code: readScript(true) }]);
      if (selected !== preview.selectedValue || owns(caller, input.syncId) !== record ||
          record.preview !== preview || record.epoch !== preview.epoch || contents.getURL() !== preview.url) {
        record.preview = null;
        return fail('preview_expired');
      }
      const anchor = { ...preview.anchor, amountUsd: input.amountUsd, monthlyLimitUsd: input.monthlyLimitUsd,
        projectLabel: input.projectLabel };
      const saved = await saveBudget({ groupId: record.groupId, revision: record.state.revision,
        config: { ...record.state.config, enabled: true, policy: 'warn_only', anchor } });
      record.preview = null;
      if (active === record) discard();
      return { ok: true, revision: saved.revision };
    } catch (error) {
      if (/VERSION_CHANGED|version_changed|revision/i.test(error?.message || '')) {
        record.preview = null;
        return fail('preview_expired');
      }
      return fail('save_failed');
    } finally { record.saving = false; }
  }

  async function clear() {
    if (clearing) return fail('clearing_session');
    discard();
    clearing = true;
    try {
      const ownSession = partition();
      await ownSession.clearStorageData();
      await ownSession.clearCache();
      await ownSession.clearAuthCache();
      return { ok: true };
    } catch { return fail('clear_failed'); }
    finally { clearing = false; }
  }

  return {
    ownsContents, open, read, confirm, clear,
    close(caller, syncId) { if (owns(caller, syncId)) discard(); return { ok: true }; },
    dispose: discard,
  };
}
