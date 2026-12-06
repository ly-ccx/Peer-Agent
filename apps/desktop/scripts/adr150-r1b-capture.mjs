// Run against a built Desktop and an isolated synthetic data home.
import assert from 'node:assert/strict';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome } from './seed-bot-shell-home.mjs';

assert.equal(process.env.PEER_ELECTRON_SHOW_WINDOW, '0');
const output = path.resolve(process.argv[2]);
const baseline = process.argv[3];
mkdirSync(output, { recursive: true });
const desktop = fileURLToPath(new URL('..', import.meta.url));
const temp = mkdtempSync(path.join(os.tmpdir(), 'peer-r1b-'));
const seed = path.join(temp, 'seed');
const { bots } = seedBotShellHome({ home: seed, scale: { bots: 3, messages: 2, inboxEvents: 0, memories: 0 } });
for (const [i, bot] of bots.entries()) {
  const file = path.join(seed, 'projects', bot.workspaceId, 'profile.json');
  const profile = JSON.parse(readFileSync(file));
  profile.displayName = ['项目助手', '代码助手', '文档助手'][i];
  profile.avatar = { kind: 'generated', shape: ['circle', 'square', 'pill'][i], color: ['#475569', '#0891b2', '#d97706'][i], variant: 0 };
  if (i === 1) profile.runtimeBinding = { kind: 'codex' };
  writeFileSync(file, JSON.stringify(profile));
}
const evidence = {};
// Only this isolated Electron's IPC responders are replaced by observation fixtures.
function fixture(channel, payload, next) {
  const instances = [{ kind: 'peer', instanceId: 'local:peer', protocol: 'peer', default: true },
    { kind: 'codex', instanceId: 'local:codex', protocol: 'codex_app_server' }, { kind: 'claude_code', instanceId: 'local:claude', protocol: 'claude_stream_json' }];
  const provider = { id: 'fixture-model', groupId: 'fixture-channel', name: '测试订阅', model: 'Fixture', provider: 'openai', apiKeyConfigured: true, authMethod: 'api_key', enabled: true };
  if (channel === 'llm:list') return [provider];
  if (channel === 'runtime:list') return { schemaVersion: 1, kinds: instances.map(i => i.kind), instances };
  if (channel === 'runtime:probe') {
    globalThis.probeCalls.push(payload.kind);
    const instance = instances.find(i => i.kind === payload.kind);
    if (payload.kind === 'claude_code') return { kind: instance.kind, admitted: false, capabilities: null, diagnostic: 'runtime_not_installed', admissionBlockers: [] };
    if (payload.kind === 'peer') return { ...instance, admitted: true, capabilities: { models: [], efforts: [], quotaSource: 'api_ledger' }, diagnostic: null, admissionBlockers: [] };
    return { ...instance, admitted: false, version: '0.174.0', capabilities: { models: [], efforts: [], quotaSource: 'subscription' }, diagnostic: null,
      admissionBlockers: [{ code: 'runtime_hard_round_limit_unverified', missingCapability: 'pre_dispatch_round_limit', reason: 'Hard round limit unverified.' },
        { code: 'runtime_tree_containment_unverified', missingCapability: 'process_tree_containment', reason: 'Containment unverified.' }] };
  }
  if (channel === 'project-agent:update-profile' && payload.runtimeBinding) return { ok: false, code: 'runtime_hard_round_limit_unverified' };
  if (channel === 'usage:snapshot') {
    if (globalThis.coreUnavailable) throw Error('Peer Core daemon exited early');
    const official = payload.refreshSubscription && payload.filters.groupId;
    const observedAt = '2026-12-05T08:00:00Z';
    const l1 = { status: 'observed', source: 'peer', observedAt, freshness: 'current', unit: 'tokens',
      page: { rows: [], nextOffset: null, totals: { observations: 16, inputTokens: 12480, outputTokens: 3620, cacheReadTokens: 2048, cacheWriteTokens: 960, turns: 14, providerRequestCount: 20, unknownRequestCounts: 1, missingPrices: 2 } } };
    return { schemaVersion: 1, observedAt, account: null, l1, l2: (payload.localLogs || []).map(source => ({ source,
      observation: { ...l1, source, status: 'partial', coverage: { partial: true, files: 4, scannedBytes: 14336, damagedLines: 1, gaps: 2 } } })),
      l3: official ? { status: 'observed', source: 'official_subscription', windows: [{ window: { window: '5h', remainingPercent: 12, resetsAt: '2026-12-05T11:00:00Z' },
        burnRate: { kind: 'prediction', estimatedLimitAt: 1796462100, sampleStart: 1796456700, sampleEnd: 1796457600 } }] } : { status: 'unavailable', missingReason: 'refresh_not_requested' },
      l4: official ? { status: 'observed', warning: 'local_budget_warning', budget: { localBudget: { percentUsed: 86, estimatedSpendUsd: '86', effectiveLimitUsd: '100' } },
        vendor: { status: 'observed', balances: [{ currency: 'USD', total: '31.20' }, { currency: 'CNY', total: '138.00' }] } } : { status: 'unavailable', missingReason: 'channel_required' },
      interruptions: official ? [{ kind: 'rate_limited', runtimeIdentity: { attemptId: 'attempt-1' }, conversationId: '对话 08', matterId: 'Matter 12', observedAt, retryAfterMs: 60000, resumePolicy: 'reconcile_attempt' }] : [] };
  }
  return next();
}
async function capture(root, variant, theme) {
  const home = path.join(temp, variant + theme);
  cpSync(seed, home, { recursive: true });
  const settingsFile = path.join(home, 'settings.json');
  const settings = JSON.parse(readFileSync(settingsFile));
  settings.theme = theme;
  writeFileSync(settingsFile, JSON.stringify(settings));
  const entry = path.join(temp, variant + theme + '.mjs');
  writeFileSync(entry, `
    import { app, ipcMain } from 'electron';
    app.setPath('userData', ${JSON.stringify(home + '-chromium')});
    app.setPath('home', ${JSON.stringify(home)});
    app.commandLine.appendSwitch('force-device-scale-factor','2');
    app.getVersion = () => '0.1.0-rc.51';
    globalThis.probeCalls = [];
    const fixture = ${fixture.toString()};
    const handle = ipcMain.handle.bind(ipcMain);
    ipcMain.handle = (channel, fn) => handle(channel,(event,payload) => fixture(channel,payload,()=>fn(event,payload)));
    await import(${JSON.stringify(pathToFileURL(path.join(root, 'electron/main/main.mjs')).href)});`);
  const app = await launchElectronTest({ args: [entry], cwd: root, env: { ...process.env, CI: 'false', PEER_AGENT_HOME: home,
    PEER_WORKSPACE_ROOT: bots[0].path, PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1' } });
  let page;
  try {
    const main = p => p.url().endsWith('/dist/index.html');
    page = app.windows().find(main) ?? await app.waitForEvent('window', { predicate: main, timeout: 30000 });
    page.setDefaultTimeout(12000);
    page.on('pageerror', e => console.error(e.message));
    const win = await app.browserWindow(page);
    await win.evaluate(w => w.setContentSize(1440, 900));
    await page.setViewportSize({width:1440,height:900});
    await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: theme });
    await page.locator('.bot-settings-button').waitFor();
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Emulation.setDeviceMetricsOverride',{ width:1440,height:900,deviceScaleFactor:2,mobile:false });
    // Freeze the presentation frame for a bytewise comparison of the existing shell and cat.
    await page.addStyleTag({ content: '*,*::before,*::after { animation-play-state:paused!important; caret-color:transparent!important; }' });
    const roster = page.locator('[data-entry]').filter({has:page.getByText('项目助手',{exact:true})}).first();
    await roster.waitFor();
    await roster.focus(); await page.keyboard.press('Enter'); await page.mouse.move(1400, 890);
    const avatar = roster.locator('[data-avatar-shape]').first();
    await avatar.waitFor();
    await page.getByText('合成验收消息 1 ordinary', { exact: true }).last().waitFor();
    await roster.locator('.bot-unread').waitFor({ state: 'hidden' });
    await page.evaluate(async () => {
      await document.fonts.ready;
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
    async function shot(name, rect = { x: 0, y: 0, width: 1440, height: 900 }) {
      const { data } = await cdp.send('Page.captureScreenshot', { format: 'png', fromSurface: true,
        captureBeyondViewport: true, clip: { ...rect, scale: 1 } });
      const png = Buffer.from(data, 'base64');
      assert.equal(png.readUInt32BE(16), Math.round(rect.width * 2));
      assert.equal(png.readUInt32BE(20), Math.round(rect.height * 2));
      writeFileSync(path.join(output, name+'-'+theme+'.png'), png);
      return data;
    }
    const measured = await page.evaluate(() => ({
      theme:document.documentElement.dataset.theme, width:innerWidth,height:innerHeight,dpr:devicePixelRatio,
      reduce:matchMedia('(prefers-reduced-motion: reduce)').matches,
      shell:['.bot-column','.bot-main','.bot-main-head','.bot-main-stage-convo','.bot-main-title','.bot-settings-button','.bot-composer'].map(sel=>{
        const el=document.querySelector(sel); if (!el) return [sel,null]; const {x,y,width,height}=el.getBoundingClientRect();return [sel,{x,y,width,height}];
      }),
    }));
    assert.equal(measured.theme,theme); assert.equal(measured.dpr,2); assert.ok(measured.reduce);
    const bounds = await avatar.boundingBox();
    const frame = await shot(variant === 'base' ? 'base-shell' : '01-shell-avatars');
    for (const [subject, rect] of [['peer-cat', bounds], ['shell-header', { x: 0, y: 0, width: 1440, height: 52 }]]) {
      const pixels = Object.fromEntries(Object.entries(rect).map(([key,value]) => [key, Math.floor(value * 2)]));
      const crop = await app.evaluate(({ nativeImage }, { frame, pixels }) =>
        nativeImage.createFromBuffer(Buffer.from(frame, 'base64')).crop(pixels).toPNG().toString('base64'), { frame, pixels });
      writeFileSync(path.join(output, variant+'-'+subject+'-'+theme+'.png'), Buffer.from(crop, 'base64'));
    }
    evidence[variant+theme]={...measured,cat:bounds};
    if (variant === 'base') return;
    if (baseline) {
      assert.deepEqual(measured.shell, evidence['base'+theme].shell);
      assert.deepEqual(bounds, evidence['base'+theme].cat);
    }
    assert.equal(await roster.locator('.bot-avatar-executor').count(),0);
    const external = page.locator('[data-entry]').filter({has:page.getByText('代码助手',{exact:true})}).first().locator('[data-executor-kind=codex]');
    const badge = await external.boundingBox();
    assert.equal(badge.width,14);assert.equal(badge.height,14);
    evidence[variant+theme].badge=badge;
    await page.locator('.bot-settings-button').click();
    await page.locator('[data-settings-section="providers"]').click();
    await page.getByRole('heading', { name: '模型提供商', exact: true }).waitFor();
    assert.equal(await page.locator('.llm-runtime-engines, .llm-runtime-card').count(), 0);
    await page.locator('[data-settings-section="runtimes"]').click();
    const engines=page.locator('.llm-runtime-engines');
    await engines.locator('article').last().waitFor();
    assert.deepEqual(await app.evaluate(()=>globalThis.probeCalls),[]);
    await engines.locator('article').filter({hasText:'Codex CLI'}).getByRole('button').click();
    await engines.getByRole('status').filter({hasText:'仅探针'}).waitFor();
    await engines.getByRole('button',{name:'检测全部'}).click();
    await engines.getByRole('status').filter({hasText:'未检测到 CLI'}).waitFor();
    assert.deepEqual(await app.evaluate(()=>globalThis.probeCalls), ['codex','peer','codex','claude_code']);
    await shot('02-settings-engines');
    evidence[variant+theme].card=await engines.locator('article').first().evaluate(el=>({padding:getComputedStyle(el).padding,border:getComputedStyle(el).borderWidth,background:getComputedStyle(el).backgroundColor}));
    await page.locator('.settings-nav-header button').click();
    if (!await page.getByRole('tab',{name:'大脑与能力'}).isVisible()) await page.locator('.bot-main-title').click();
    await page.getByRole('tab',{name:'大脑与能力'}).click();
    const binding=page.locator('.bot-runtime-binding-row').getByRole('button');
    await binding.focus();await page.keyboard.press('Shift+Tab');await page.keyboard.press('Tab');
    assert.ok(await binding.evaluate(node => node === document.activeElement));
    await page.keyboard.press('Enter');
    assert.equal(await binding.getAttribute('aria-expanded'),'true');
    assert.equal(await page.getByRole('listbox',{name:'执行引擎',exact:true}).getByRole('option',{selected:true}).count(),1);
    await page.keyboard.press('Escape');
    await page.waitForFunction(()=>document.activeElement?.closest('.bot-runtime-binding-row'));
    await binding.click();await page.getByRole('option',{name:/Codex CLI/}).click();
    const alert=page.locator('.bot-runtime-rejection');await alert.waitFor();
    assert.match(await binding.innerText(),/Codex/);
    await shot('03-bot-drawer-runtime');
    await alert.getByRole('button').click();assert.match(await binding.innerText(),/Peer/);
    await page.locator('.bot-settings-button').click();
    await page.getByRole('button',{name:'使用统计',exact:true}).click();
    const band=page.locator('.usage-unified');
    await band.locator('.usage-layer').last().waitFor();
    assert.equal(await band.getByRole('switch',{checked:true}).count(),0);
    await band.getByRole('switch',{name:'Codex 本机日志'}).click();
    await band.getByRole('button',{name:'渠道',exact:true}).click();
    await page.getByRole('option',{name:/测试订阅/}).click();
    await band.getByRole('button',{name:'刷新官方配额'}).click();
    await band.locator('.usage-interruptions').waitFor();
    for(const text of ['预测触顶时间','剩余额度较低','部分覆盖','USD 31.20','CNY 138.00']) assert.ok((await band.innerText()).includes(text));
    const columns = await band.locator('.usage-layers-grid').evaluate(el => getComputedStyle(el).gridTemplateColumns.split(' ').length);
    assert.equal(columns, 2);
    evidence[variant+theme].usageColumns = columns;
    await shot('04-usage-4layer');
    await app.evaluate(()=>{globalThis.coreUnavailable=true;});
    await band.getByRole('button',{name:'刷新官方配额'}).click();
    await band.getByRole('status').filter({hasText:'陈旧'}).waitFor();
    evidence[variant+theme].stale=await band.getByRole('status').innerText();
    evidence[variant+theme].keyboard='Enter opens, aria-selected identifies saved choice, Escape restores trigger focus';
  } catch (error) {
    if(page) console.error((await page.locator('body').innerText()).slice(0,3500));
    throw error;
  } finally { await app.close(); }
}
for(const theme of ['light','dark']) {
  if(baseline) await capture(path.resolve(baseline),'base',theme);
  await capture(desktop,'head',theme);
}
writeFileSync(path.join(output,'dom.json'),JSON.stringify(evidence,null,2));
