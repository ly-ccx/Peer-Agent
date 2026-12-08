import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const outputDir = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/screenshots-item230';

function installApi() {
  window.peerAgent = new Proxy({}, {
    get(_target, prop) {
      if (prop === 'projectMatter') return request => window.__projectMatter(request);
      if (prop === 'getShortcutStatus') return async () => { throw new Error('fixture shortcuts'); };
      if (prop === 'runtimeManifestsList') return async () => ({ manifests: [] });
      if (prop === 'runtimeInstancesList') return async () => ({ instances: [], discoveredInstances: [], revision: 1 });
      if (typeof prop === 'string' && prop.startsWith('on')) return () => () => {};
      return async () => ({ ok: true });
    },
  });
}

const fixture = `
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BotWorkPanel } from './renderer/src/project-agent/conversation/BotWorkPanel.tsx';
import { MatterSplit } from './renderer/src/project-agent/workspace/MatterSplit.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/persistent-workspace.css';
import './renderer/src/project-agent/styles/bot-matter.css';
const stamp = '2026-12-07T08:00:00.000Z';
const base = (matterId, number, title, extra) => ({
  matterId, number, title, status: 'pending', needsYou: false, revision: 1, briefRevision: 1,
  waitReason: null, cancelReason: null, cancelSettling: false, lastEffectiveChangeAt: stamp,
  pendingDecision: false, goal: title, origin: { kind: 'message', ref: 'input-1' },
  doneMeans: [{ id: 'done', text: '结果可以验收', status: 'open' }], deliveryHistory: [],
  externalLinks: [], needsYouDecision: null,
  actions: { send: true, comment: true, answer: false, export: true, cancel: true, reopen: false },
  ...extra,
});
const review = base('m3', 3, '把跑完的结果交给你验收', { runCount: 1, latestRunHostStatus: 'result_ready' });
const running = base('m2', 2, '正在推进的实现', { status: 'in_progress', runCount: 1, latestRunHostStatus: 'running' });
const idle = base('m1', 1, '刚建好还没派活', { runCount: 0, latestRunHostStatus: null });
const list = {
  ok: true, needsYou: [], active: [review, running, idle], delivered: [], cancelled: [],
  activeCount: 3, cancelledCount: 0, needsYouCursor: null, activeCursor: null, deliveredCursor: null, cancelledCursor: null,
};
const run = { sessionId: 'run-3', followUpEpoch: 0, role: 'worker', state: 'settled', hostStatus: 'result_ready' };
const detail = {
  ok: true, matter: review, runs: [run], activities: [], nextRunOffset: null, nextActivitySeq: null, lastActivitySeq: 0,
};
window.__projectMatter = async request => {
  if (request.method === 'list') return list;
  if (request.method === 'get') return detail;
  if (request.method === 'read_conversation') return { ok: true, messages: [] };
  return { ok: true };
};
const workIndex = { available: true, byId: new Map() };
const i18n = createI18n('zh-CN');
function Fixture() {
  const params = new URLSearchParams(location.search);
  const [phase, setPhase] = useState(params.get('view') === 'detail' ? 'detail' : params.get('view') === 'full' ? 'full' : 'overview');
  document.documentElement.dataset.theme = params.get('theme') === 'dark' ? 'dark' : 'light';
  const hosted = phase !== 'overview';
  return <section className="bot-main" data-matter-phase={phase} style={{ height: '100vh' }}>
    <header className="bot-main-head"><span className="bot-main-title">Peer</span></header>
    <div style={{ display: 'flex', flex: 1, minHeight: 0 }}>
      <BotWorkPanel workspaceId="desktop" viewing workIndex={workIndex} messages={[]} headerTarget={null} i18n={i18n}
        selectedMatterId={hosted ? 'm3' : null} onOpenMatter={() => setPhase('detail')}
        onOpenAutomations={() => {}} onRefreshWork={async () => {}} obligationGrants={[]}
        widePreference matterDetailFull={phase === 'full'}
        matterDetail={hosted ? <MatterSplit embedded target={{ workspaceId: 'desktop', matterId: 'm3' }} full={phase === 'full'} hidden={false}
          onBack={() => setPhase('overview')} onFull={() => setPhase(current => current === 'full' ? 'detail' : 'full')} onClose={() => setPhase('overview')}
          onRun={() => {}} onOrigin={() => {}} work={workIndex} i18n={i18n} botName="Peer" /> : undefined}>
        <div className="bot-convo" />
      </BotWorkPanel>
    </div>
  </section>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

test('Item 230 honest Matter states and shared right card', { timeout: 180_000 }, async t => {
  delete process.env.CI;
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  const { page, open } = await openCraftFixture(t, fixture, installApi, { width: 1440, height: 900 });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await mkdir(outputDir, { recursive: true });
  const shot = async name => {
    const file = path.join(outputDir, name);
    await page.screenshot({ path: file, animations: 'disabled' });
    return file;
  };
  const measure = () => page.evaluate(() => {
    const panel = document.querySelector('.bot-work-panel');
    const main = document.querySelector('.bot-main');
    const mainHead = document.querySelector('.bot-main-head');
    const matterHead = document.querySelector('.matter-ledger-bar');
    const buttons = [...document.querySelectorAll('.matter-ledger-bar button')].map(button => getComputedStyle(button).borderTopWidth);
    const grows = [...document.querySelectorAll('.matter-ledger-actions button, .matter-thin-actions button')].map(button => Number(getComputedStyle(button).flexGrow));
    const panelStyle = panel ? getComputedStyle(panel) : null;
    const viewStyle = document.querySelector('.bot-work-panel-view') ? getComputedStyle(document.querySelector('.bot-work-panel-view')) : null;
    const statuses = [...document.querySelectorAll('[data-status]')].map(node => ({
      status: node.getAttribute('data-status'),
      text: (node.textContent ?? '').replace(/\s+/g, ' ').trim(),
    }));
    return {
      panelBg: panelStyle?.backgroundColor ?? null,
      mainBg: main ? getComputedStyle(main).backgroundColor : null,
      mainHead: mainHead ? mainHead.getBoundingClientRect().height : null,
      matterHead: matterHead ? matterHead.getBoundingClientRect().height : null,
      buttonBorders: buttons,
      grows,
      panelDuration: panelStyle?.transitionDuration ?? null,
      viewDuration: viewStyle?.transitionDuration ?? null,
      statuses,
      panelConnected: Boolean(panel?.isConnected),
    };
  });

  await open('overview', 'light');
  const status = label => page.locator('.bot-work-panel [data-status]', { hasText: label }).first();
  await status('主 Bot 验收中').waitFor();
  await status('推进中').waitFor();
  await status('未启动').waitFor();
  const overviewLight = await measure();
  const panelHandle = await page.locator('.bot-work-panel').elementHandle();
  const files = [await shot('01-matter-overview-honest-states-paper.png')];
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  files.push(await shot('02-matter-overview-honest-states-obsidian.png'));
  await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
  await page.locator('[data-matter-row="m3"]').click();
  await page.locator('.matter-ledger-status[data-status="review"]').waitFor();
  await page.getByRole('button', { name: '验收结案…' }).waitFor();
  const sameNode = await page.evaluate(node => node === document.querySelector('.bot-work-panel') && node?.isConnected, panelHandle);
  const detailLight = await measure();
  files.push(await shot('03-matter-detail-unified-paper.png'));
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  const detailDark = await measure();
  files.push(await shot('04-matter-detail-unified-obsidian.png'));
  await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
  await page.getByRole('button', { name: '全宽' }).click();
  await page.locator('.bot-work-panel[data-matter-phase="full"]').waitFor();
  files.push(await shot('05-matter-detail-full-paper.png'));
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  files.push(await shot('06-matter-detail-full-obsidian.png'));

  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
  const reduced = await measure();
  await cdp.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }] });

  assert.equal(errors.join('\n'), '');
  assert.equal(sameNode, true);
  assert.equal(overviewLight.statuses.some(item => item.status === 'review' && item.text.includes('主 Bot 验收中')), true);
  assert.equal(overviewLight.statuses.some(item => item.status === 'running' && item.text.includes('推进中')), true);
  assert.equal(overviewLight.statuses.some(item => item.status === 'idle' && item.text.includes('未启动')), true);
  assert.equal(overviewLight.statuses.some(item => item.status === 'waiting' && item.text.includes('等待中')), false);
  assert.equal(detailLight.statuses.some(item => item.status === 'review' && item.text.includes('主 Bot 验收中')), true);
  assert.equal(detailLight.statuses.some(item => item.status === 'idle' && item.text.includes('未启动')), true);
  assert.equal(detailLight.panelBg, detailLight.mainBg);
  assert.equal(detailDark.panelBg, detailDark.mainBg);
  assert.ok(detailLight.buttonBorders.length >= 3 && detailLight.buttonBorders.every(value => value === '0px'));
  assert.ok(detailLight.mainHead != null && detailLight.matterHead != null && Math.abs(detailLight.mainHead - detailLight.matterHead) <= 1);
  assert.ok(detailLight.grows.every(value => value < 1));
  assert.match(detailLight.panelDuration ?? '', /0\.24s/);
  assert.match(detailLight.viewDuration ?? '', /0\.22s/);
  assert.equal(reduced.panelDuration?.split(',').every(part => part.trim() === '0s'), true);
  assert.equal(reduced.viewDuration?.split(',').every(part => part.trim() === '0s'), true);

  const hashes = {};
  for (const file of files) {
    const { readFile } = await import('node:fs/promises');
    hashes[path.basename(file)] = createHash('sha256').update(await readFile(file)).digest('hex');
  }
  const evidence = [
    '# Item 230 evidence',
    '',
    'Hidden, unfocused Electron. The right card is the real `.bot-work-panel`; the detail is the real `MatterSplit` mounted inside that same node.',
    '',
    '## Assertions',
    '',
    `- Same panel node across overview and detail: ${sameNode}`,
    `- Overview statuses: ${JSON.stringify(overviewLight.statuses)}`,
    `- Detail light background panel/main: ${detailLight.panelBg} / ${detailLight.mainBg}`,
    `- Detail dark background panel/main: ${detailDark.panelBg} / ${detailDark.mainBg}`,
    `- Detail header heights main/matter: ${detailLight.mainHead} / ${detailLight.matterHead}`,
    `- Detail button borderTopWidth: ${JSON.stringify(detailLight.buttonBorders)}`,
    `- Detail action flex-grow: ${JSON.stringify(detailLight.grows)}`,
    `- Panel transitionDuration: ${detailLight.panelDuration}`,
    `- View transitionDuration: ${detailLight.viewDuration}`,
    `- Reduced-motion panel/view: ${reduced.panelDuration} / ${reduced.viewDuration}`,
    '',
    '## SHA-256',
    '',
    ...Object.entries(hashes).map(([name, hash]) => `- ${name}: ${hash}`),
    '',
  ].join('\n');
  await writeFile(path.join(outputDir, 'evidence.md'), evidence);
});
