import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync, unlinkSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { BOT_DETAIL_SURFACE, BOT_DETAIL_CLOSE } from './bot-detail-surface-selectors.mjs';

export async function checkBotMemoryPolicy({ page, until, report, captureDirectory, home, bot, nativeCore, open = false }) {
  if (!open) {
    await page.getByRole('button', { name: '机器人设置', exact: true }).click();
    await page.locator(BOT_DETAIL_SURFACE).waitFor();
  }
  await page.getByRole('tab', { name: '记忆', exact: true }).click();
  const controls = page.locator('.bot-memory-controls');
  const panel = controls.locator('.bot-memory-policy');
  const global = panel.getByRole('switch', { name: '全局记忆', exact: true });
  const project = panel.getByRole('switch', { name: '当前项目记忆', exact: true });
  await until(() => panel.locator('.peer-switch').count(), count => count === 4);
  if (!await controls.evaluate(node => node.open)) await controls.locator(':scope > summary').press('Enter');
  await global.waitFor();
  assert.equal(await panel.getByRole('switch').count(), 4);
  const original = await global.getAttribute('aria-checked');
  const originalView = await page.evaluate(() => ({
    theme: document.documentElement.dataset.theme,
    palette: document.documentElement.dataset.palette,
    fontSize: document.documentElement.style.fontSize,
    forcedColors: matchMedia('(forced-colors: active)').matches,
    reducedMotion: matchMedia('(prefers-reduced-motion: reduce)').matches,
  }));
  const originalMedia = {
    forcedColors: originalView.forcedColors ? 'active' : 'none',
    reducedMotion: originalView.reducedMotion ? 'reduce' : 'no-preference',
  };
  const step = async (checked, key) => {
    await global.press(key);
    await until(() => global.getAttribute('aria-checked'), value => value === String(checked));
    await until(() => panel.locator('.bot-memory-settings-card').getAttribute('aria-busy'), value => value === 'false');
    assert.equal(await global.evaluate(node => node === document.activeElement), true, 'switch retains keyboard focus');
    assert.equal(JSON.parse(readFileSync(path.join(home, 'settings.json'), 'utf8')).memory.enabled, checked);
  };
  const snapshots = [];
  try {
    if (original === 'false') await step(true, 'Space');
    await page.locator('.bot-memory-list li').first().waitFor();
    await global.focus();
    await page.keyboard.press('Tab');
    assert.equal(await project.evaluate(node => node === document.activeElement), true);
    const target = await project.boundingBox();
    assert.ok(target.width >= 24 && target.height >= 24, `switch target: ${JSON.stringify(target)}`);
    const before = await page.evaluate(workspaceId => window.peerAgent.projectMemoryPolicy({ workspaceId }), bot.workspaceId);
    const listed = await page.evaluate(workspaceId => window.peerAgent.projectMemoryList({ workspaceId }), bot.workspaceId);
    assert.equal(listed.items.length > 0, true);
    const openCapture = path.join(captureDirectory, 'adr140-memory-policy-enabled.png');
    await controls.screenshot({ path: openCapture, animations: 'disabled' });
    snapshots.push(openCapture);
    await step(false, 'Enter');
    assert.equal(await page.locator('.bot-memory-list li').count(), 0);
    assert.match(await panel.innerText(), /全局记忆关闭/);
    const after = await page.evaluate(workspaceId => window.peerAgent.projectMemoryPolicy({ workspaceId }), bot.workspaceId);
    assert.equal(after.policy.useMemory, false);
    assert.ok(after.policy.policyEpoch > before.policy.policyEpoch);
    const native = JSON.parse(execFileSync(nativeCore,
      ['bots', 'memory-policy', '--workspace', bot.workspaceId, '--standalone', '--json'],
      { env: { ...process.env, PEER_AGENT_HOME: home }, encoding: 'utf8' }));
    assert.deepEqual(native, after.policy);
    const hits = await page.evaluate(workspaceId => window.peerAgent.projectAgentSearch({ query: 'Synthetic memory', workspaceId }), bot.workspaceId);
    assert.equal(hits.hits.some(hit => hit.kind === 'memory'), false);
    for (const theme of ['dark', 'light']) {
      // The switches own a settings.json revision. Changing preferences for a screenshot
      // would invalidate that revision while the drawer is open.
      await page.evaluate(theme => {
        document.documentElement.dataset.theme = theme;
        document.documentElement.dataset.palette = 'frost';
      }, theme);
      assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), theme);
      const file = path.join(captureDirectory, `adr140-memory-policy-${theme}.png`);
      await controls.screenshot({ path: file, animations: 'disabled' });
      snapshots.push(file);
    }
    await page.emulateMedia({ forcedColors: 'active', reducedMotion: 'reduce' });
    await page.evaluate(() => { document.documentElement.style.fontSize = '200%'; });
    await global.focus();
    await page.keyboard.press('Tab');
    assert.equal(await project.evaluate(node => node === document.activeElement), true);
    const accessible = await panel.ariaSnapshot();
    assert.match(accessible, /switch "全局记忆"/);
    assert.match(accessible, /switch "当前项目记忆".*\[checked\]/);
    const thumb = async control => control.evaluate(node => {
      const dot = node.querySelector('.peer-switch-thumb');
      return { color: getComputedStyle(dot).backgroundColor, inset: dot.getBoundingClientRect().left - node.getBoundingClientRect().left };
    });
    const offThumb = await thumb(global);
    const onThumb = await thumb(project);
    assert.notEqual(offThumb.color, 'rgba(0, 0, 0, 0)');
    assert.equal(onThumb.color, offThumb.color, 'both thumb states use the system foreground color');
    assert.ok(onThumb.inset > offThumb.inset, 'forced-colors switch states retain distinct thumb positions');
    const forced = path.join(captureDirectory, 'adr140-memory-policy-forced-colors.png');
    await controls.screenshot({ path: forced, animations: 'disabled' });
    snapshots.push(forced);
    await step(true, 'Space');
    await page.locator('.bot-memory-list li').first().waitFor();
    await page.emulateMedia(originalMedia);
    await page.evaluate(fontSize => { document.documentElement.style.fontSize = fontSize; }, originalView.fontSize);
    const settingsFile = path.join(home, 'settings.json');
    const stableSettings = readFileSync(settingsFile, 'utf8');
    const malformed = JSON.parse(stableSettings);
    malformed.memory.enabled = 'false';
    const corrupt = JSON.stringify(malformed);
    writeFileSync(settingsFile, corrupt);
    try {
      await until(() => panel.innerText(), text => text.includes('无法读取全局记忆设置'));
      assert.equal(await global.count(), 0);
      assert.equal(await page.locator('.bot-memory-list li').count(), 0);
      assert.equal(readFileSync(settingsFile, 'utf8'), corrupt);
      const file = path.join(captureDirectory, 'adr140-memory-policy-invalid.png');
      await controls.screenshot({ path: file, animations: 'disabled' });
      snapshots.push(file);
    } finally {
      writeFileSync(settingsFile, stableSettings);
    }
    await global.waitFor();
    const marker = path.join(home, 'project-runtime', 'memory-format.json');
    writeFileSync(marker, JSON.stringify({ writerFloor: 17 }));
    try {
      await until(() => panel.innerText(), text => text.includes('记忆档案需要更新版本'));
      assert.equal(await page.locator('.bot-memory-list li').count(), 0);
      const file = path.join(captureDirectory, 'adr140-memory-policy-read-only.png');
      await controls.screenshot({ path: file, animations: 'disabled' });
      snapshots.push(file);
    } finally {
      unlinkSync(marker);
    }
    await until(() => panel.innerText(), text => !text.includes('记忆档案需要更新版本'));
    report.memoryPolicy = { before: before.policy, disabled: after.policy, native, snapshots, accessible };
    report.checks.push('ADR 140 UX-06/10 applies Native Core policy and hides ordinary memory with keyboard and both Frost themes');
    if (original === 'false') await step(false, 'Space');
  } finally {
    await page.emulateMedia(originalMedia);
    await page.evaluate(original => {
      document.documentElement.style.fontSize = original.fontSize;
      for (const key of ['theme', 'palette']) {
        if (original[key] == null) delete document.documentElement.dataset[key];
        else document.documentElement.dataset[key] = original[key];
      }
    }, originalView);
    if (!open) await page.locator(BOT_DETAIL_CLOSE).click();
  }
}
