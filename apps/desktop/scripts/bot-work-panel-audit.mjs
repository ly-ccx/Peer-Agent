import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { botThemeOption } from './bot-theme-settings.mjs';
import { checkWorkPanelShortcut } from './bot-shell-accessibility-checks.mjs';
import { openWorkPanel, waitForWorkPanelMotion } from './bot-work-panel-checks.mjs';

const retryTitle = '修复分支面板循环刷新导致基线无法选择';
const ledgerTitle = '合并重复刷新并锁定基线选择';
export function seedUnifiedWork(home, bot) {
  const plans = path.join(home, 'goal-plans');
  mkdirSync(plans, { recursive: true });
  const closed = Array.from({ length: 178 }, (_, index) => ({
    id: `archive-${index}`, title: index < 3 ? retryTitle : `归档任务 ${index + 1}`,
    status: index < 3 ? 'failed' : 'completed', index,
  }));
  const records = closed.map(({ id, title, status, index }) => {
    const stamp = new Date(Date.now() - (index + 60) * 60_000).toISOString();
    const entry = { planId: `audit-plan-${id}`, conversationId: `audit-worker-${id}`, title, status, createdAt: stamp, updatedAt: stamp };
    const plan = { ...entry, goal: title, targetWorkspacePath: bot.path,
      delegationOrigin: { workspaceId: bot.workspaceId, sessionId: `audit-${id}`, parentConversationId: bot.conversationId,
        workerConversationId: entry.conversationId, phase: status,
        ...(index < 3 ? { workId: 'audit-legacy-retry-work', error: { code: 'WORKER_MODEL_UNAVAILABLE' } } : {}),
        ...(index > 0 && index < 3 ? { supersededBy: `audit-archive-${index - 1}` } : {}),
      },
      ...(status === 'completed' ? { resultAcceptance: { acceptedAt: stamp, acceptedBy: 'user' } } : {}),
    };
    writeFileSync(path.join(plans, `${entry.planId}.json`), JSON.stringify(plan));
    return entry;
  });
  writeFileSync(path.join(plans, 'index.jsonl'), records.map(entry => JSON.stringify(entry)).join('\n') + '\n');
}

async function selectAppearance(page, appearance) {
  if (await page.evaluate(() => document.documentElement.dataset.theme) === appearance) return;
  await page.locator('.bot-settings-button').click();
  await botThemeOption(page, appearance).click();
  await page.waitForFunction(theme => document.documentElement.dataset.theme === theme, appearance);
  await page.locator('.settings-nav-header button').click();
  await page.locator('.settings-nav-header').waitFor({ state: 'hidden' });
}

async function waitForCapturePaint(page, theme) {
  await page.waitForFunction(expected => document.documentElement.dataset.theme === expected, theme);
  await page.evaluate(async () => {
    // A committed theme attribute can precede paint in the hidden window.
    void getComputedStyle(document.body).backgroundColor;
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
}

function sampleCapturePixels(app, png) {
  return app.evaluate(({ nativeImage }, encoded) => {
    const image = nativeImage.createFromBuffer(Buffer.from(encoded, 'base64'));
    const { width, height } = image.getSize();
    const pixels = image.toBitmap();
    let samples = 0, opaqueSamples = 0, brightSamples = 0;
    let minBrightness = 255, maxBrightness = 0;
    for (let y = 16; y < height; y += 32) {
      for (let x = 16; x < width; x += 32) {
        samples++;
        const offset = (width * y + x) * 4;
        if (pixels[offset + 3] !== 255) continue;
        opaqueSamples++;
        const brightness = Math.min(pixels[offset], pixels[offset + 1], pixels[offset + 2]);
        minBrightness = Math.min(minBrightness, brightness);
        maxBrightness = Math.max(maxBrightness, brightness);
        if (brightness >= 180) brightSamples++;
      }
    }
    return { samples, opaqueSamples, brightSamples, minBrightness, maxBrightness };
  }, png.toString('base64'));
}

function seedLedgerLinks(home, workspaceId, matterId, activeId) {
  // These recorded attempts and the PR projection belong only to the isolated
  // fixture. The production Rust host reads the same tables used by a real Bot.
  const db = new DatabaseSync(path.join(home, 'project-runtime', 'matters.sqlite'));
  try {
    db.exec('PRAGMA busy_timeout = 5000');
    db.exec('BEGIN IMMEDIATE');
    const row = db.prepare('SELECT document FROM matters WHERE scope = ? AND matter_id = ?').get(workspaceId, matterId);
    const document = JSON.parse(row.document);
    const at = document.createdAt;
    const live = { sessionId: 'audit-active-run', followUpEpoch: 0, role: 'worker', state: 'running',
      executionMode: 'read_only_review', hostStatus: 'running', startedAt: at };
    db.prepare('INSERT INTO matter_session_owners (scope, session_id, matter_id) VALUES (?, ?, ?)').run(workspaceId, live.sessionId, activeId);
    db.prepare('INSERT INTO matter_runs (scope, session_id, matter_id, follow_up_epoch, document) VALUES (?, ?, ?, 0, ?)')
      .run(workspaceId, live.sessionId, activeId, JSON.stringify(live));
    for (const kind of ['codex', 'opencode']) {
      const sessionId = `audit-ledger-${kind}`;
      const run = { sessionId, followUpEpoch: 0, role: 'worker', state: 'settled', executionMode: 'read_only_review',
        startedAt: at, endedAt: at, hostStatus: 'accepted',
        runtimeIdentity: { runRuntimeKind: kind, runtimeInstanceId: `audit-${kind}`, runId: sessionId, attemptId: sessionId, turnId: sessionId } };
      const donor = JSON.parse(readFileSync(path.join(home, 'goal-plans', 'audit-plan-archive-4.json'), 'utf8'));
      const planId = `audit-plan-ledger-${kind}`;
      const title = kind === 'codex' ? '根因修复与并发去重' : '独立复现与验收检查';
      const indexFile = path.join(home, 'goal-plans', 'index.jsonl');
      const entry = { planId, conversationId: `audit-worker-ledger-${kind}`, title, status: 'completed', createdAt: at, updatedAt: at };
      donor.delegationOrigin = { ...donor.delegationOrigin, sessionId, workerConversationId: entry.conversationId };
      writeFileSync(path.join(home, 'goal-plans', `${planId}.json`), JSON.stringify({ ...donor, ...entry, goal: title }));
      writeFileSync(indexFile, readFileSync(indexFile, 'utf8') + JSON.stringify(entry) + '\n');
      db.prepare('INSERT INTO matter_session_owners (scope, session_id, matter_id) VALUES (?, ?, ?)').run(workspaceId, sessionId, matterId);
      db.prepare('INSERT INTO matter_runs (scope, session_id, matter_id, follow_up_epoch, document) VALUES (?, ?, ?, 0, ?)')
        .run(workspaceId, sessionId, matterId, JSON.stringify(run));
    }
    document.pullRequestLinks = [{ deliverableId: 'audit-pr', kind: 'pr', label: 'PR #544 · 分支面板刷新去重',
      sourceRef: { repository: 'fixture/peer-agent', observedState: 'draft', url: 'https://example.invalid/fixture/pull/544' },
      candidateVersion: null, runRef: null, validity: 'available' }];
    db.prepare('UPDATE matters SET document = ? WHERE scope = ? AND matter_id = ?').run(JSON.stringify(document), workspaceId, matterId);
    db.exec('COMMIT');
  } finally {
    db.close();
  }
}

async function checkContrast(page, selector) {
  const measured = await page.locator(selector).evaluate(el => {
    const rgb = value => value.match(/[\d.]+/g)?.map(Number) ?? [];
    const composite = (top, bottom) => [0, 1, 2].map(i => top[i] * (top[3] ?? 1) + bottom[i] * (1 - (top[3] ?? 1)));
    const luminance = value => value.map(c => c / 255).map(c => c <= .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4)
      .reduce((sum, component, i) => sum + component * [.2126, .7152, .0722][i], 0);
    const layers = [];
    for (let node = el; node; node = node.parentElement) {
      const color = rgb(getComputedStyle(node).backgroundColor);
      if (color.length) layers.unshift(color);
    }
    const background = layers.reduce((sum, layer) => composite(layer, sum), [255, 255, 255]);
    const text = composite(rgb(getComputedStyle(el).color), background);
    const a = luminance(background), b = luminance(text);
    return { text, background, ratio: (Math.max(a, b) + .05) / (Math.min(a, b) + .05) };
  });
  assert.ok(measured.ratio >= 4.5, `${selector}: ${measured.ratio}`);
  return measured;
}

/** Live Electron renderer and real Rust Bot Host, running against isolated records. */
export async function auditWorkPanel({ page, app, report, directory, home, workspaceId }) {
  mkdirSync(directory, { recursive: true });
  const nativeWindow = await app.browserWindow(page);
  const assertHidden = async () => assert.deepEqual(await nativeWindow.evaluate(window => ({
    visible: window.isVisible(), focused: window.isFocused(),
  })), { visible: false, focused: false });
  await assertHidden();
  const cdp = await page.context().newCDPSession(page);
  await nativeWindow.evaluate(window => window.setContentSize(1440, 900));
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 2, mobile: false });
  await page.waitForFunction(() => innerWidth === 1440 && innerHeight === 900);
  const audit = report.workPanelAudit = { captures: [], measurements: {} };
  const capture = async (name, theme = 'dark') => {
    const rejectedFrames = [];
    for (let attempt = 0; attempt < 2; attempt++) {
      await assertHidden();
      await waitForCapturePaint(page, theme);
      const png = await page.screenshot({ scale: 'device', animations: 'disabled' });
      assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [2880, 1800]);
      const pixels = await sampleCapturePixels(app, png);
      const visible = pixels.opaqueSamples > pixels.samples / 2 && pixels.maxBrightness - pixels.minBrightness >= 20;
      const lightSurface = theme !== 'light' || pixels.brightSamples > pixels.samples / 3;
      if (visible && lightSurface) {
        writeFileSync(path.join(directory, name), png);
        audit.captures.push({ name, theme, width: 2880, height: 1800, pixels, rejectedFrames,
          sha256: createHash('sha256').update(png).digest('hex') });
        return;
      }
      rejectedFrames.push(pixels);
    }
    assert.fail(`${name}: no usable ${theme} frame after retry (${JSON.stringify(rejectedFrames)})`);
  };
  await selectAppearance(page, 'dark');
  await checkWorkPanelShortcut({ page });
  await openWorkPanel(page);
  const header = page.locator('.bot-main-head');
  const actions = header.locator(':is(.bot-cap-trigger, .bot-work-panel-toggle, button[aria-label="工作区"])');
  assert.equal(await actions.count(), 3);
  assert.deepEqual(await actions.evaluateAll(nodes => nodes.map(node => node.matches('.bot-cap-trigger') ? 'capabilities'
    : node.matches('.bot-work-panel-toggle') ? 'workPanel' : 'workspace')), ['capabilities', 'workPanel', 'workspace']);
  assert.equal(await header.locator('[data-profile-drawer]').count(), 0);
  audit.measurements.headerActions = 3;
  const menu = await app.evaluate(({ Menu }) => Menu.getApplicationMenu()?.items.flatMap(item => item.submenu?.items ?? [])
    .filter(item => item.label === '工作现场').map(({ label, accelerator }) => ({ label, accelerator })));
  assert.deepEqual(menu, [{ label: '工作现场', accelerator: 'CommandOrControl+Shift+P' }]);
  audit.measurements.nativeMenu = menu[0];
  const panel = page.locator('.bot-work-panel');
  const archive = panel.locator('.bot-work-panel-archive');
  await panel.getByText('当前没有活跃任务书', { exact: true }).waitFor();
  assert.equal(await archive.evaluate(el => el.open), false);
  assert.equal(await archive.locator('[data-session-id]').count(), 0);
  await panel.locator('.bot-work-panel-history').click();
  await archive.getByRole('searchbox').fill(retryTitle);
  const chain = archive.locator('.bot-work-history-chain');
  await chain.getByText('已收拢 3 次尝试', { exact: false }).waitFor();
  assert.equal(await chain.count(), 1);
  await chain.locator('summary').click();
  assert.equal(await chain.locator('[data-session-id]').count(), 3);
  assert.equal(await chain.getByRole('button', { name: '恢复', exact: true }).count(), 0);
  audit.measurements.groupedAttempts = 3;
  const loadMore = archive.locator('button.bot-work-panel-more');
  for (let i = 0; i < 4 && await loadMore.count(); i++) {
    const oldCount = await archive.locator(':scope > summary').innerText();
    await loadMore.click();
    await page.waitForFunction(count => document.querySelector('.bot-work-panel-archive > summary').innerText !== count, oldCount);
  }
  await archive.getByRole('searchbox').fill('');
  await archive.locator(':scope > summary').click();
  assert.equal(await archive.locator(':scope > summary .bot-work-panel-group-count').innerText(), '178');
  audit.measurements.legacyRetryAndFiller = 178;
  audit.measurements.emptyContrast = await checkContrast(page, '.bot-work-panel-empty p');
  await capture('obsidian-workpanel-empty-178hist.png');
  await panel.locator('.bot-work-panel-history').click();
  await archive.getByRole('searchbox').fill(retryTitle);
  await chain.locator('summary').waitFor();
  await capture('obsidian-workpanel-hist-deduped.png');
  await archive.locator(':scope > summary').click();

  const receipt = await page.evaluate(async ({ workspaceId, ledgerTitle }) => {
    const rpc = window.peerAgent.projectMatter;
    const create = (operationId, title, doneMeans) => rpc({
      method: 'create', workspaceId, operationId, brief: { title, goal: '保持展开中的选择与读位。', doneMeans },
    });
    const active = await create('parallel-work', '核对双主题回归与旧数据恢复', [{ id: 'screens', text: '双主题实拍可回读' }]);
    if (!active.ok) return active;
    const item = await create('ledger-review', ledgerTitle, [
      { id: 'source', text: '定位刷新时覆盖基线的根因' },
      { id: 'snapshot', text: '合并并发刷新并保留当前选择' },
      { id: 'review', text: 'Paper 与 Obsidian 完成回归核对' },
    ]);
    if (!item.ok) return item;
    const receipt = await rpc({ method: 'update', workspaceId, matterId: item.matterId, revision: item.revision,
      briefRevision: item.briefRevision, operationId: 'ledger-decision',
      patch: { decision: { context: '窗口重新获得焦点时也会触发同一刷新通路。', question: '要同时收拢失焦恢复刷新吗？',
        options: [{ id: 'together', label: '一并收拢失焦恢复刷新', recommended: true, summary: '复用已定位的刷新入口' },
          { id: 'only', label: '先修复分支面板', summary: '把失焦恢复留给下一次修改' }] } } });
    return { ...receipt, activeId: active.matterId, activeRevision: active.revision };
  }, { workspaceId, ledgerTitle });
  assert.equal(receipt.ok, true, JSON.stringify(receipt));
  seedLedgerLinks(home, workspaceId, receipt.matterId, receipt.activeId);
  const running = await page.evaluate(({ workspaceId, matterId, revision }) => window.peerAgent.projectMatter({
    method: 'update', workspaceId, matterId, revision, operationId: 'fixture-active-ledger', patch: { status: 'in_progress' },
  }), { workspaceId, matterId: receipt.activeId, revision: receipt.activeRevision });
  assert.equal(running.ok, true, JSON.stringify(running));
  const note = await page.evaluate(({ workspaceId, matterId }) => window.peerAgent.projectMatter({
    method: 'comment', workspaceId, matterId, operationId: 'ledger-proof-milestone',
    body: '已复现下拉展开期间基线被覆盖。独立核查记录已挂到任务书。',
  }), { workspaceId, matterId: receipt.matterId });
  assert.equal(note.ok, true, JSON.stringify(note));
  const active = panel.locator('[data-work-matters] [data-matter-row]');
  await active.filter({ has: page.locator('.bot-work-status-dot[data-status="running"]') }).waitFor();
  await active.nth(1).waitFor();
  assert.equal(await active.locator('[data-crafted-kind="matter"]').count(), 2);
  await capture('obsidian-workpanel-active-matters.png');
  await active.filter({ hasText: ledgerTitle }).click();
  const detail = page.locator('.bot-work-panel .matter-detail, .ws-matter .matter-detail');
  await detail.locator('[data-matter-decision]').waitFor();
  await page.waitForFunction(() => document.activeElement?.hasAttribute('data-matter-decision'));
  await detail.locator('.matter-ledger-run').nth(1).waitFor();
  await detail.getByText('PR #544 · 分支面板刷新去重', { exact: true }).waitFor();
  assert.equal(await detail.locator('.matter-ledger-section').count(), 4);
  const dossierContrast = () => checkContrast(page, '.matter-ledger-cover h2');
  audit.measurements.obsidianDossierContrast = await dossierContrast();
  await detail.locator('.matter-ledger-feed li').first().waitFor();
  const viewportFit = await detail.locator('.matter-ledger-feed li').first().evaluate(node =>
    node.getBoundingClientRect().top < node.closest('.matter-detail-scroll').getBoundingClientRect().bottom);
  assert.equal(viewportFit, true, 'the dossier first view shows its first milestone');
  audit.measurements.milestoneVisible = viewportFit;
  await detail.locator('.matter-detail-scroll').evaluate(node => { node.scrollTop = 0; });
  await capture('obsidian-matter-dossier-thin.png');

  const composer = detail.locator('.matter-composer textarea');
  await composer.fill('保留分栏切换前的草稿');
  await page.getByRole('button', { name: '全宽', exact: true }).click();
  assert.equal(await page.locator('.matter-detail-layer, .ws-matter').first().getAttribute('data-full'), 'true');
  await page.getByRole('button', { name: '分栏', exact: true }).click();
  assert.equal(await composer.inputValue(), '保留分栏切换前的草稿');
  await composer.fill('');
  audit.measurements.fullWidthDraftRetained = true;
  const run = detail.locator('[data-matter-run]').first();
  const runKey = await run.getAttribute('data-matter-run');
  await run.click();
  await page.locator('.bot-task-workspace').waitFor();
  await page.locator('.matter-breadcrumb-button').last().click();
  await page.waitForFunction(id => document.activeElement?.getAttribute('data-matter-run') === id, runKey);
  await detail.locator('.matter-detail-scroll').evaluate(node => { node.scrollTop = 0; });
  await selectAppearance(page, 'light');
  audit.measurements.paperDossierContrast = await dossierContrast();
  await capture('paper-matter-dossier-thin.png', 'light');
  await selectAppearance(page, 'dark');
  await detail.getByRole('button', { name: '静默备注', exact: true }).click();
  await composer.fill('只记录此条备注。');
  await detail.getByRole('button', { name: '发送', exact: true }).click();
  await detail.getByText('只记录此条备注。', { exact: true }).waitFor();
  audit.measurements.noteRecorded = true;
  await page.getByRole('button', { name: '关闭任务书', exact: true }).click();
  await waitForWorkPanelMotion(page);
  await page.evaluate(id => localStorage.setItem(`peer.projectAgent.drawer.${id}`, JSON.stringify({ tab: 'tasks' })), workspaceId);
  await page.locator('.bot-row').filter({ hasText: 'project-001' }).click();
  await page.waitForFunction(() => document.querySelector('.bot-main-title')?.textContent === 'project-001');
  await page.locator('.bot-row').filter({ hasText: 'project-000' }).click();
  await page.waitForFunction(() => document.querySelector('.bot-main-title')?.textContent === 'project-000');
  await header.getByRole('button', { name: '机器人设置', exact: true }).click();
  const tabs = page.locator('.bot-drawer-tabs');
  await tabs.getByRole('tab', { selected: true, name: '通用', exact: true }).waitFor();
  await page.locator('.bot-settings-tab').getByText('正在读取设置…', { exact: true }).waitFor({ state: 'hidden' });
  assert.equal(await tabs.getByRole('tab').count(), 4);
  assert.equal(await tabs.getByRole('tab', { selected: true }).count(), 1);
  audit.measurements.settingsTabs = { total: 4, selected: 1 };
  await capture('obsidian-bot-settings-clean.png');
  await header.getByRole('button', { name: '机器人设置', exact: true }).click();
  await page.getByRole('option', { name: /Peer，全局助手，已置顶/ }).click();
  await header.getByRole('button', { name: '新开对话', exact: true }).waitFor();
  assert.equal(await header.locator('.bot-main-identification').getByRole('button', { name: '新开对话', exact: true }).count(), 1);
  assert.deepEqual(await actions.evaluateAll(nodes => nodes.map(node => node.matches('.bot-cap-trigger') ? 'capabilities'
    : node.matches('.bot-work-panel-toggle') ? 'workPanel' : 'workspace')), ['capabilities', 'workPanel', 'workspace']);
  audit.measurements.globalPeerActions = 3;
  audit.localCapture = { platform: process.platform, window: 'hidden and unfocused', data: 'isolated fixture driven by native Core' };
  assert.ok(readFileSync(path.join(directory, audit.captures[0].name)).length > 0);
}
