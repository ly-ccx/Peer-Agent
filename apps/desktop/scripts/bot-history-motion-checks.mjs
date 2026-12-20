import { openWorkPanel, recordPanelMotion } from './bot-work-panel-checks.mjs';
import { openReplyDetails, closeReplyDetails, scrollToBotMessage, selectBotByName } from './bot-reply-details-checks.mjs';
import { BOT_DETAIL_SURFACE, BOT_DETAIL_CLOSE } from './bot-detail-surface-selectors.mjs';
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync, renameSync, mkdirSync, existsSync } from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { createFixtureConversationStore as createConversationStore } from './fixture-data-seeder.mjs';
import { disclosureHeightSnapped } from './disclosure-height-sample.mjs';
import { installMotionCapture } from './motion-capture.mjs';

/** Only disposable fixture history is written; production readers and continuation remain real. */
export function seedHistoryFixtures({ home, now = new Date() }) {
  assert.equal(JSON.parse(readFileSync(path.join(home, 'rc-fixture.json'), 'utf8')).fixture, true);
  const store = createConversationStore({ storeDir: path.join(home, 'conversations') });
  const titles = ['提交引用改动', '本机公证试包', '诊断继续按钮反复失败', '调整模型与推理强度',
    '提交空态标签栏改动', '实机验证思考档位', '首页工作台布局', '实测 MiMo 对话请求',
    '提交置顶条与浮层修复', '提交任务卡片改动', '核对历史记录与完成情况', '优化文件读取过程'];
  const rows = Array.from({ length: 48 }, (_, index) => {
    const meta = store.createConversation({ title: titles[index] ?? `历史讨论 ${index + 1}`, mode: 'chat' });
    store.appendMessage(meta.id, { id: `history-user-${index}`, role: 'user', content: '请保留之前的讨论，继续完善交互细节。' });
    store.appendMessage(meta.id, { id: `history-assistant-${index}`, role: 'assistant', content: '**下一步**\n\n先核对原有交互，再根据实机表现调整。这是隔离测试的历史预览。' });
    return meta;
  });
  return refreshHistoryFixtureDates({ home, rows, now });
}

/** Date the offline fixtures before Core snapshots the conversation index. */
export function refreshHistoryFixtureDates({ home, rows, now = new Date() }) {
  assert.equal(JSON.parse(readFileSync(path.join(home, 'rc-fixture.json'), 'utf8')).fixture, true);
  const dated = rows.map((row, index) => {
    const date = new Date(now); date.setDate(date.getDate() - (index < 2 ? 0 : index < 4 ? 1 : index < 12 ? 3 : 10)); date.setHours(14, 58 - index, 0, 0);
    return { ...row, updatedAt: date.toISOString() };
  });
  const file = path.join(home, 'conversations', 'index.jsonl');
  const fixtures = new Map(dated.map(row => [row.id, row]));
  const index = readFileSync(file, 'utf8').trim().split('\n').map(line => JSON.parse(line));
  writeFileSync(file, index.map(row => JSON.stringify({ ...row, ...(fixtures.has(row.id) ? { updatedAt: fixtures.get(row.id).updatedAt } : {}) })).join('\n') + '\n');
  return dated;
}

export function instrumentHistoryReads(source) {
  const seam = 'function listHistory(payload = {}) {';
  assert.equal(source.split(seam).length, 2, 'exact existing history projection seam required');
  return source.replace(seam, `function listHistory(payload = {}) {
    const rcHistoryMode = globalThis.rcHistoryReadMode;
    if (rcHistoryMode === 'unavailable') return { ok: false, code: 'NOT_FOUND' };
    if (rcHistoryMode === 'empty') return { ok: true, history: [], goals: [] };`);
}

// Item #342 removed the global settings tab. Exercise the retained production
// HistorySheet in isolation, with the same preload, stores and Core RPCs.
async function historyFixture(page, workspaceId) {
  const { build } = createRequire(createRequire(import.meta.url).resolve('vite'))('esbuild');
  const result = await build({
    stdin: { resolveDir: fileURLToPath(new URL('../renderer/src/', import.meta.url)), loader: 'tsx', contents: `
      import { createRoot } from 'react-dom/client';
      import { createI18n } from '@peer-agent/i18n';
      import { HistorySheet } from './project-agent/HistorySheet';
      const element = document.body.appendChild(document.createElement('div'));
      const root = createRoot(element);
      const opener = document.querySelector('.bot-settings-button');
      const close = () => { root.unmount(); element.remove(); };
      root.render(<HistorySheet open unscoped i18n={createI18n('zh-CN')} bots={window.rcHistoryChoices}
        restoreFocusRef={{current: opener}} onClose={close} onContinued={close} />);
    ` },
    write: false, bundle: true, format: 'iife', jsx: 'automatic', minify: true,
    loader: { '.css': 'empty', '.png': 'dataurl', '.svg': 'dataurl' },
    plugins: [{ name: 'vite-raw', setup(builder) {
      builder.onResolve({ filter: /\?raw$/ }, args => ({ path: path.resolve(args.resolveDir, args.path.slice(0, -4)), namespace: 'raw' }));
      builder.onLoad({ filter: /.*/, namespace: 'raw' }, args => ({ contents: readFileSync(args.path, 'utf8'), loader: 'text' }));
    } }],
    define: { 'process.env.NODE_ENV': '"production"' },
  });
  const code = result.outputFiles[0].text;
  return async () => {
    const hasTarget = await page.evaluate(async workspaceId => {
      const { items } = await window.peerAgent.projectAgentList();
      window.rcHistoryChoices = items.filter(item => item.profile.kind !== 'global').map(item => ({
        workspaceId: item.workspaceId, displayName: item.profile.displayName || item.path.split('/').at(-1),
      }));
      return window.rcHistoryChoices.some(item => item.workspaceId === workspaceId && item.displayName === 'project-000');
    }, workspaceId);
    assert.equal(hasTarget, true);
    await page.locator('.bot-settings-button').focus();
    await page.evaluate(code);
  };
}

export async function checkBotHistoryMotion({ page, until, report, captureDirectory, commandFile, fixtureRows, workspaceId, home, openLiveBot }) {
  const checks = report.historyMotion = [];
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  if (await page.locator(BOT_DETAIL_SURFACE).count()) await page.locator(BOT_DETAIL_CLOSE).click();
  const initial = JSON.parse(readFileSync(commandFile, 'utf8')); let seq = initial.seq;
  const changeHistory = async mode => {
    writeFileSync(commandFile + '.next', JSON.stringify({ ...initial, seq: ++seq, historyReadMode: mode }));
    renameSync(commandFile + '.next', commandFile);
    // The fixture observes the command before the next genuine UI read.
    await until(() => page.evaluate(() => window.peerAgent.projectAgentListHistory({ unscoped: true })), result => mode === 'unavailable' ? !result.ok : mode === 'empty' ? result.history?.length === 0 : result.history?.length === 48);
  };
  const settingsButton = page.locator('.bot-settings-button');
  await settingsButton.waitFor({ state: 'visible' });
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  await settingsButton.click();
  await page.locator('.settings-nav').waitFor();
  assert.equal(await page.locator('.settings-nav').getByRole('button', { name: '已归档与历史', exact: true }).count(), 0);
  await page.locator('.settings-nav-header button').click();
  await page.locator('.app-settings-page').waitFor({ state: 'detached' });
  const mountHistory = await historyFixture(page, workspaceId);
  const openHistory = async () => {
    await mountHistory();
    await page.locator('.bot-history-sheet').waitFor();
    await until(() => page.locator('.bot-history-sheet').evaluate(node => node.getAnimations().filter(animation => animation.playState === 'running').length), count => count === 0);
  };
  const closeHistory = async () => {
    await page.locator('.bot-history-sheet .bot-sheet-close').click();
    await page.locator('.bot-history-sheet').waitFor({ state: 'detached' });
  };
  await changeHistory('normal'); await openHistory();
  const sheet = page.locator('.bot-history-sheet'); const search = sheet.getByRole('searchbox');
  await until(() => sheet.locator('.bot-history-row').count(), count => count === 40);
  assert.equal(await search.evaluate(node => node === document.activeElement), true);
  assert.deepEqual(await sheet.locator('.bot-history-group h3').allTextContents(), ['今天', '昨天', '最近 7 天', '更早']);
  assert.equal(await sheet.locator('.bot-sheet-choice').count(), 0);
  assert.equal(await sheet.locator('.bot-history-row').first().evaluate(node => getComputedStyle(node).borderWidth), '0px');
  const headerTop = await page.locator('.bot-history-sheet .bot-sheet-head').evaluate(node => node.getBoundingClientRect().top);
  await sheet.locator('.bot-history-results').evaluate(node => { node.scrollTop = 700; });
  assert.equal(await page.locator('.bot-history-sheet .bot-sheet-head').evaluate(node => node.getBoundingClientRect().top), headerTop);
  await sheet.getByRole('button', { name: '显示更多对话', exact: true }).click();
  await until(() => sheet.locator('.bot-history-row').count(), count => count === 48);
  await sheet.locator('.bot-history-results').evaluate(node => { node.scrollTop = 0; });
  const theme = await page.evaluate(() => document.documentElement.dataset.theme);
  const palette = await page.evaluate(() => document.documentElement.dataset.palette);
  for (const value of ['dark', 'light']) {
    await page.evaluate(value => { document.documentElement.dataset.theme = value; document.documentElement.dataset.palette = 'frost'; }, value);
    await sheet.screenshot({ path: path.join(captureDirectory, `history-${value}.png`) });
  }
  checks.push('real history projection renders grouped compact rows, bounds 40 rows then reveals 48, and keeps the header stationary while scrolling');
  await search.fill('mimo');
  await until(() => sheet.locator('.bot-history-row').count(), count => count === 1);
  assert.match(await sheet.locator('.bot-history-row').textContent(), /MiMo/);
  await search.fill('不存在的对话标题'); assert.match(await sheet.locator('.bot-history-empty').innerText(), /没有匹配的对话标题/);
  await sheet.getByRole('button', { name: '清除搜索', exact: true }).click();
  assert.equal(await search.inputValue(), ''); assert.equal(await search.evaluate(node => node === document.activeElement), true);
  await search.fill('引用'); await search.press('ArrowDown');
  assert.equal(await sheet.locator('.bot-history-row').evaluate(node => node === document.activeElement), true);
  await page.keyboard.press('Enter');
  await until(() => sheet.locator('.bot-history-line').count(), count => count === 2);
  assert.deepEqual(await sheet.locator('.bot-history-line > span').allTextContents(), ['你', '机器人']);
  assert.equal(await sheet.locator('.bot-history-line[data-role="assistant"] strong').textContent(), '下一步');
  assert.equal(await sheet.locator('.bot-history-line').evaluateAll(nodes => nodes[0].getBoundingClientRect().right > nodes[1].getBoundingClientRect().left), true);
  await sheet.screenshot({ path: path.join(captureDirectory, 'history-preview.png') });
  await sheet.getByRole('button', { name: '返回历史列表', exact: true }).click();
  assert.equal(await search.inputValue(), '引用');
  assert.equal(await sheet.locator('.bot-history-row').evaluate(node => node === document.activeElement), true);
  checks.push('title search, honest no-match, SVG clear, keyboard opening and preview/back retain the query and selected-row focus');

  const viewport = page.viewportSize() ?? await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
  const font = await page.evaluate(() => document.documentElement.style.fontSize);
  await search.fill(''); await page.setViewportSize({ width: 390, height: 740 });
  await page.evaluate(() => { document.documentElement.style.fontSize = '20px'; });
  assert.equal(await sheet.evaluate(node => node.scrollWidth <= node.clientWidth), true);
  const rect = await sheet.boundingBox(); assert.ok(rect.x >= 0 && rect.x + rect.width <= 390);
  await sheet.screenshot({ path: path.join(captureDirectory, 'history-narrow-large.png') });
  await page.evaluate(font => { document.documentElement.style.fontSize = font; }, font); await page.setViewportSize(viewport);
  await closeHistory();
  assert.equal(await page.locator('.bot-settings-button').evaluate(node => node === document.activeElement), true);
  await changeHistory('unavailable'); await openHistory();
  await until(() => sheet.locator('.bot-history-empty').innerText(), text => text.includes('暂时无法读取历史对话'));
  assert.equal(await sheet.locator('.bot-history-row').count(), 0);
  await changeHistory('normal'); await sheet.getByRole('button', { name: '重试', exact: true }).click();
  await until(() => sheet.locator('.bot-history-row').count(), count => count === 40); await closeHistory();
  await changeHistory('empty'); await openHistory();
  await until(() => sheet.locator('.bot-history-empty').innerText(), text => text.includes('没有可继续的历史对话'));
  await page.keyboard.press('Escape'); await sheet.waitFor({ state: 'detached' });
  await changeHistory('normal');
  checks.push('light/dark and 390px large type fit; transient read failure can retry, true empty stays distinct, close/Escape restore the sidebar Settings focus');

  await page.evaluate(({ theme, palette }) => { document.documentElement.dataset.theme = theme; document.documentElement.dataset.palette = palette; }, { theme, palette });
  await page.setViewportSize({ width: 900, height: viewport.height });
  await page.waitForFunction(() => document.querySelector('.bot-work-layout').dataset.workPanelWide === 'false');
  await openWorkPanel(page);
  const panelToggle = page.locator('.bot-work-panel-toggle');
  const samples = report.disclosureFrames = {};
  const cast = await page.context().newCDPSession(page);
  const frameDir = path.join(captureDirectory, 'disclosure-cast'); mkdirSync(frameDir);
  let frameIndex = 0;
  const frameTimes = [];
  report.disclosureCaptureRect = await page.evaluate(() => ({ x: 0, y: 0, width: innerWidth, height: innerHeight }));
  cast.on('Page.screencastFrame', frame => {
    const file = `${String(frameIndex++).padStart(4, '0')}.png`;
    writeFileSync(path.join(frameDir, file), Buffer.from(frame.data, 'base64'));
    frameTimes.push({ file, timestamp: frame.metadata.timestamp });
    void cast.send('Page.screencastFrameAck', { sessionId: frame.sessionId }).catch(() => {});
  });
  await cast.send('Page.startScreencast', { format: 'png', everyNthFrame: 2 });
  const motionOptions = { scaleFactor: report.nativeDisplay.scaleFactor };
  samples.panelClose = await recordPanelMotion(page, panelToggle, false, motionOptions);
  samples.panelOpen = await recordPanelMotion(page, panelToggle, true, motionOptions);
  await recordPanelMotion(page, panelToggle, false, motionOptions);
  samples.panelReverse = await recordPanelMotion(page, panelToggle, true, { ...motionOptions, reverse: true });
  await page.setViewportSize(viewport);
  const workReply = page.locator('#bot-msg-rc-message-9999');
  await scrollToBotMessage(page, workReply); await openReplyDetails(page, workReply);
  const work = page.locator(BOT_DETAIL_SURFACE).locator('.bot-work-row').first();
  await recordDisclosure(work, true, false, capture => { samples.taskOpen = capture; });
  await recordDisclosure(work, false, false, capture => { samples.taskClose = capture; });
  await work.locator(':scope > summary').focus(); await page.keyboard.press('Tab');
  assert.equal(await work.locator('.bot-work-detail').evaluate(node => node.contains(document.activeElement)), false);
  await recordDisclosure(work, true, true, capture => { samples.taskReverse = capture; });
  await cast.send('Page.stopScreencast'); await cast.detach();
  report.disclosureCastFrames = frameIndex;
  writeFileSync(path.join(frameDir, 'timeline.json'), JSON.stringify(frameTimes));
  assert.equal(await work.getAttribute('open'), null);
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await work.locator(':scope > summary').focus(); await page.keyboard.press('Enter');
  assert.equal(await work.getAttribute('open'), '');
  assert.equal(await work.evaluate(node => getComputedStyle(node, '::details-content').transitionDuration), '0s');
  await page.keyboard.press('Enter'); assert.equal(await work.getAttribute('open'), null);
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  checks.push('work panel translates and fades with the scoped scrim, with real intermediate frames and interruptible reversal; task disclosure has intermediate height, SVG and closed Tab behavior; reduced motion switches directly');
  await closeReplyDetails(page);

  // ADR 163/164 history continuation writes to a registered v10 Bot workspace.
  const targetBot = openLiveBot ? await openLiveBot('Wave Five') : null;
  const targetWorkspaceId = targetBot?.workspaceId ?? workspaceId;
  const targetName = targetBot?.name ?? 'project-000';
  await openHistory(); await search.fill('引用'); await sheet.locator('.bot-history-row').click();
  await until(() => sheet.locator('.bot-history-line').count(), count => count === 2);
  const picker = sheet.getByRole('button', { name: '选择机器人', exact: true });
  await picker.click(); await page.getByRole('option', { name: targetName, exact: true }).click();
  const historyId = fixtureRows[0].id;
  const beforeCount = await page.evaluate(async ({ targetWorkspaceId, historyId }) => {
    const pageData = await window.peerAgent.projectAgentReadConversation({ workspaceId: targetWorkspaceId, latest: true });
    return (pageData.messages ?? []).filter(message => message.kind === 'user_input' && message.historyRef === historyId).length;
  }, { targetWorkspaceId, historyId });
  const original = await page.evaluate(id => window.peerAgent.conversationsGet({ id, full: true }), historyId);
  await sheet.getByRole('button', { name: '交给这个机器人继续', exact: true }).click();
  await until(async () => ({ confirmation: await sheet.locator('.bot-history-confirm').count(), shown: await sheet.count() }), state => state.confirmation === 1 || state.shown === 0);
  if (await sheet.count()) await sheet.getByRole('button', { name: '仍然继续', exact: true }).click();
  await sheet.waitFor({ state: 'detached' });
  const persisted = await until(
    () => page.evaluate(async ({ targetWorkspaceId, historyId }) => {
      const pageData = await window.peerAgent.projectAgentReadConversation({ workspaceId: targetWorkspaceId, latest: true });
      return (pageData.messages ?? []).filter(message => message.kind === 'user_input' && message.historyRef === historyId);
    }, { targetWorkspaceId, historyId }),
    rows => rows.length === beforeCount + 1,
  );
  const continued = persisted.at(-1);
  assert.equal(continued.historyRef, historyId);
  assert.ok(continued.historySnapshotId);
  const retained = await page.evaluate(id => window.peerAgent.conversationsGet({ id, full: true }), historyId);
  assert.deepEqual(retained.window, original.window);
  assert.equal(retained.meta.contentRevision, original.meta.contentRevision);
  if (targetBot) await selectBotByName(page, 'project-000');
  checks.push('preview bot picker uses SVG and the existing continuation IPC persists a canonical historical input in the selected bot; background confirmation remains governed');
  report.historyRegression = { grouping: true, search: true, preview: true, keyboard: true,
    errorRecovery: true, continuation: true, animations: true, reducedMotion: true };
}

export async function recordDisclosure(locator, open, reverse = false, observed, attempt = 0) {
  // Earlier scenarios can leave this same task open. Start from the opposite
  // state so this capture measures the requested action rather than toggling it away.
  const summary = locator.locator(':scope > summary');
  if (await locator.evaluate(node => node.open) === open) await summary.click({ force: true });
  await locator.evaluate(async node => {
    const deadline = performance.now() + 5000;
    // The content pseudo-element may still be closing before Chromium exposes
    // its transition through getAnimations. Start at a fully hidden endpoint.
    const settling = () => !node.open && getComputedStyle(node, '::details-content').contentVisibility !== 'hidden'
      || node.getAnimations({ subtree: true }).some(animation => animation instanceof CSSTransition
        && ['height', 'opacity', 'content-visibility'].includes(animation.transitionProperty) && animation.playState === 'running');
    while (settling()) {
      if (performance.now() >= deadline) throw new Error('disclosure transition did not settle');
      await new Promise(resolve => requestAnimationFrame(resolve));
    }
  });
  const expectedClicks = reverse ? 2 : 1;
  // Install before input, then sample a complete interval after the last real click.
  // Remote Playwright dispatch time must not consume the closing observation window.
  await locator.evaluate(installMotionCapture, { kind: 'disclosure', expectedClicks });
  await summary.click({ force: true });
  if (reverse) { await new Promise(resolve => setTimeout(resolve, 85)); await summary.click({ force: true }); }
  const capture = await locator.evaluate(node => node.__rcMotionCapture);
  await locator.evaluate(node => { delete node.__rcMotionCapture; });
  observed?.(capture);
  assert.equal(capture.timedOut, false, 'real disclosure input and observation complete within the bound');
  assert.equal(capture.clicks, expectedClicks, 'each intended native disclosure click occurred');
  const samples = capture.samples;
  const heights = samples.map(sample => sample.height), min = Math.min(...heights), max = Math.max(...heights);
  assert.ok(max - min > 8, 'native disclosure has a real size change');
  // A busy runner can sample only the endpoints of one transition. Measure that action again.
  if (attempt < 1 && !heights.some(height => height > min + 1 && height < max - 1)) return recordDisclosure(locator, open, reverse, observed, attempt + 1);
  assert.ok(heights.some(height => height > min + 1 && height < max - 1), 'height transition contains intermediate frames');
  assert.equal(disclosureHeightSnapped(samples), false, 'reversal and collapse never jump the entire content height in one frame');
  assert.equal(samples.at(-1).open, reverse ? false : open);
  if (!open || reverse) assert.equal(samples.at(-1).visibility, 'hidden');
  return samples;
}
