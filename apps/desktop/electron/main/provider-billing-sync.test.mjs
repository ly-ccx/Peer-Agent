import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { AI_STUDIO_SPEND, BILLING_PARTITION, createProviderBillingSync, isBillingNavigation,
  isSpendPage, parseVisibleSpend } from './provider-billing-sync.mjs';

test('the Spend parser only returns USD values paired with the monthly cap', () => {
  const zh = parseVisibleSpend('28 天总费用 US$7.21\n每月支出上限（实验性）\nUS$102.58 / US$200.00');
  assert.deepEqual(zh, { ok: true, spendUsd: '102.58', limitUsd: '200.00', currency: 'USD' });
  assert.deepEqual(parseVisibleSpend('Monthly spend cap\n$1,234.56 / $12,345.67'),
    { ok: true, spendUsd: '1234.56', limitUsd: '12345.67', currency: 'USD' });
  assert.deepEqual(parseVisibleSpend('Monthly spend cap\nUSD 102.58 / Unlimited'),
    { ok: true, spendUsd: '102.58', currency: 'USD' });
  assert.equal(parseVisibleSpend('Total spend\n$102.58 / $200.00').reason, 'cap_not_found');
  assert.equal(parseVisibleSpend('Monthly spend cap\n¥102.58 / ¥200.00').reason, 'spend_unrecognized');
});

test('top-level Spend selection and Google login navigation have different scopes', () => {
  for (const url of [AI_STUDIO_SPEND, AI_STUDIO_SPEND + '/detail', AI_STUDIO_SPEND + '?project=sample']) {
    assert.equal(isSpendPage(url), true);
  }
  for (const url of ['https://aistudio.google.com/spending', 'https://accounts.google.com/spend',
    'https://aistudio.google.com.evil.test/spend', 'http://aistudio.google.com/spend',
    'https://aistudio.google.com:1234/spend', 'https://name@aistudio.google.com/spend']) {
    assert.equal(isSpendPage(url), false);
  }
  assert.equal(isBillingNavigation('https://accounts.google.com/signin'), true);
  assert.equal(isBillingNavigation('https://accounts.youtube.com/signin'), true);
  assert.equal(isBillingNavigation('https://example.test/'), false);
});

function fixture() {
  const notices = [], calls = [], saved = [], windows = [];
  let revision = 'rev1';
  const partition = new EventEmitter();
  partition.setPermissionRequestHandler = handler => { partition.permission = handler; };
  partition.setPermissionCheckHandler = handler => { partition.check = handler; };
  for (const name of ['clearStorageData', 'clearCache', 'clearAuthCache']) {
    partition[name] = async () => { calls.push(name); };
  }
  class Window extends EventEmitter {
    constructor(options) {
      super();
      this.options = options;
      this.webContents = new EventEmitter();
      this.webContents.session = options.webPreferences.session;
      this.webContents.getURL = () => this.url;
      this.webContents.setWindowOpenHandler = handler => { this.openChild = handler; };
      this.webContents.executeJavaScriptInIsolatedWorld = async (world, [{ code }]) => {
        assert.equal(world, 1012);
        assert.match(code, /selectedValue/);
        calls.push('read');
        return this.reader.shift();
      };
      this.reader = [];
      windows.push(this);
    }
    isDestroyed() { return this.destroyed === true; }
    isVisible() { return this.options.show; }
    isMinimized() { return false; }
    async loadURL(url) { this.url = url; }
    destroy() { this.destroyed = true; calls.push('closed'); this.emit('closed'); }
  }
  const owner = Object.assign(new EventEmitter(), { send: (...args) => notices.push(args), isDestroyed: () => false });
  const service = createProviderBillingSync({
    BrowserWindow: Window,
    session: { fromPartition: name => { assert.equal(name, BILLING_PARTITION); return partition; } },
    getProvider: id => id === 'gemini' || id === 'next' ? { channelId: 'google-ai', authMethod: 'api_key',
      baseUrl: 'https://generativelanguage.googleapis.com' } : null,
    readBudget: async () => ({ revision, periodKey: '2026-11', config: { monthlyLimitUsd: '200' } }),
    saveBudget: async value => {
      if (value.revision !== revision) throw new Error('BACKGROUND_VERSION_CHANGED');
      saved.push(value);
      revision = 'rev2';
      return { revision };
    },
    now: () => new Date('2026-11-25T12:00:00Z'),
  });
  return { service, owner, windows, notices, saved, calls, partition, changeRevision: () => { revision = 'external'; } };
}

const pageResult = { ok: true, spendUsd: '102.58', limitUsd: '200.00', currency: 'USD',
  projectLabel: 'Gemini API', selectedValue: 'example-project' };

test('visible billing window isolates privileges and only a valid preview can be saved', async () => {
  const { service, owner, windows, saved, calls, partition } = fixture();
  const { syncId } = await service.open(owner, 'gemini');
  const [window] = windows;
  const prefs = window.options.webPreferences;
  assert.equal(window.options.show, true);
  assert.equal(window.url, AI_STUDIO_SPEND);
  assert.deepEqual(Object.fromEntries(['sandbox', 'contextIsolation', 'nodeIntegration', 'webSecurity', 'webviewTag', 'devTools']
    .map(key => [key, prefs[key]])), { sandbox: true, contextIsolation: true, nodeIntegration: false,
    webSecurity: true, webviewTag: false, devTools: false });
  assert.equal('preload' in prefs, false);
  assert.equal(service.ownsContents(window.webContents), true);
  assert.equal(service.ownsContents({ session: {} }), false);
  assert.equal(partition.check(), false);
  partition.permission(null, 'media', allowed => assert.equal(allowed, false));
  let blocked = false;
  window.webContents.emit('will-frame-navigate', { url: 'https://example.test', preventDefault() { blocked = true; } });
  assert.equal(blocked, true);
  assert.deepEqual(window.openChild({ url: AI_STUDIO_SPEND }), { action: 'deny' });
  assert.equal((await service.read({}, syncId)).reason, 'sync_expired');
  window.url = 'https://accounts.google.com/signin';
  assert.equal((await service.read(owner, syncId)).reason, 'open_spend_page');
  assert.deepEqual(calls, []);
  window.url = AI_STUDIO_SPEND;
  window.reader.push(pageResult, 'example-project');
  const preview = await service.read(owner, syncId);
  assert.deepEqual(preview.anchor, { projectLabel: 'Gemini API', amountUsd: '102.58', monthlyLimitUsd: '200.00',
    periodKey: '2026-11', capturedAtUtc: '2026-11-25T12:00:00.000Z', source: 'ai_studio_browser' });
  assert.equal(saved.length, 0);
  assert.equal((await service.confirm(owner, { syncId, previewId: 'fake' })).reason, 'preview_expired');
  const receipt = await service.confirm(owner, { syncId, previewId: preview.previewId, amountUsd: '103.50',
    projectLabel: 'Gemini API', monthlyLimitUsd: '200.00' });
  assert.deepEqual(receipt, { ok: true, revision: 'rev2' });
  assert.equal(saved[0].config.anchor.amountUsd, '103.50');
  assert.equal(saved[0].config.monthlyLimitUsd, '200');
  assert.equal(window.isDestroyed(), true);
});

test('navigation, group changes, revision changes and clearing invalidate previews', async () => {
  const { service, owner, windows, notices, calls, saved, changeRevision } = fixture();
  const first = await service.open(owner, 'gemini');
  windows[0].reader.push(pageResult);
  const preview = await service.read(owner, first.syncId);
  windows[0].webContents.emit('did-navigate-in-page');
  assert.deepEqual(notices.at(-1), ['billing-sync:invalidated', { syncId: first.syncId }]);
  assert.equal((await service.confirm(owner, { ...first, previewId: preview.previewId })).reason, 'preview_expired');
  const second = await service.open(owner, 'next');
  assert.equal(windows[0].isDestroyed(), true);
  windows[1].reader.push(pageResult, 'example-project');
  const stale = await service.read(owner, second.syncId);
  changeRevision();
  const rejected = await service.confirm(owner, { syncId: second.syncId, previewId: stale.previewId,
    amountUsd: '102.58', projectLabel: 'Gemini API' });
  assert.equal(rejected.reason, 'preview_expired');
  assert.deepEqual(await service.clear(), { ok: true });
  assert.deepEqual(calls.slice(-4), ['closed', 'clearStorageData', 'clearCache', 'clearAuthCache']);
  assert.equal(saved.length, 0);
});
