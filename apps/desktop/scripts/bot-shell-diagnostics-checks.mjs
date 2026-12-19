import assert from 'node:assert/strict';
import { readFileSync, existsSync, copyFileSync } from 'node:fs';
import path from 'node:path';

/** Actual UI, preload, IPC and save adapter; the native destination is controlled in this isolated fixture. */
export async function checkBotShellDiagnostics({ page, app, report, exportFile, fixture, liveBot = null, artifactDirectory }) {
  const before = await page.evaluate(() => window.peerAgent.projectAgentDiagnostics({ action: 'read' }));
  const catalog = await page.evaluate(() => window.peerAgent.projectAgentList());
  const projects = catalog.items.filter(item => item.profile.kind !== 'global');
  const expectedIds = [...fixture.bots.map(bot => bot.workspaceId), ...(liveBot ? [liveBot.workspaceId] : [])].sort();
  assert.deepEqual(projects.map(item => item.workspaceId).sort(), expectedIds);
  assert.equal(catalog.items.length, projects.length + 1);
  assert.equal(before.ok, true);
  assert.equal(before.report.bots.length, catalog.items.length);
  const invalid = await page.evaluate(() => window.peerAgent.projectAgentDiagnostics({ action: 'export', filePath: '/untrusted/destination' }));
  assert.deepEqual(invalid, { ok: false, code: 'INVALID_INPUT' }); assert.equal(existsSync(exportFile), false);
  await page.locator('.bot-settings-button').click();
  await page.locator('.settings-nav').getByRole('button', { name: '更新与关于', exact: true }).click();
  const row = page.locator('.settings-diagnostics-export');
  await row.getByRole('heading', { name: '导出脱敏诊断报告', exact: true }).waitFor();
  const exportButton = row.getByRole('button', { name: '导出 JSON', exact: true });
  await exportButton.click();
  await row.getByRole('status').filter({ hasText: '已取消导出' }).waitFor();
  assert.equal(existsSync(exportFile), false);
  await exportButton.click();
  await row.getByRole('alert').filter({ hasText: '导出失败' }).waitFor();
  assert.equal(existsSync(exportFile), false);
  await exportButton.click();
  await row.getByRole('status').filter({ hasText: '诊断已导出' }).waitFor();
  const calls = await app.evaluate(() => globalThis.rcDiagnosticDialogs);
  assert.equal(calls.length, 3);
  for (const { parent, options } of calls) {
    assert.equal(parent, true);
    assert.equal(options.defaultPath, 'peer-agent-diagnostics.json');
    assert.deepEqual(options.filters, [{ name: 'JSON', extensions: ['json'] }]);
  }
  const saved = JSON.parse(readFileSync(exportFile, 'utf8')), body = JSON.stringify(saved);
  assert.equal(saved.schemaVersion, 1); assert.equal(saved.bots.length, catalog.items.length);
  assert.equal(saved.errors.length, 0); assert.ok(saved.bots.every(bot => bot.errors.length === 0));
  assert.ok(saved.bots.some(bot => bot.turns.some(turn => turn.outcome === 'done' && turn.durationMs >= 0)));
  assert.ok(saved.bots.every(bot => bot.inbox.events.length <= 200 && bot.turns.length <= 20 && bot.workspace === '.'));
  const privateFields = ['/Users/', '/private/', 'RC_UI_RECEIPT', 'RC scripted reply', fixture.bots[0].workspaceId, fixture.bots[0].path];
  if (liveBot?.workspaceId) privateFields.push(liveBot.workspaceId);
  if (liveBot?.path) privateFields.push(liveBot.path);
  for (const text of privateFields) {
    assert.equal(body.includes(text), false, `private field escaped: ${text}`);
  }
  assert.equal(body.includes('unique-needle'), false);
  if (artifactDirectory) copyFileSync(exportFile, path.join(artifactDirectory, 'bot-shell-diagnostics.json'));
  report.diagnostics = { bots: saved.bots.length, bytes: Buffer.byteLength(body), errors: 0,
    scope: 'Real source Electron UI/preload/IPC/atomic export; native save destination controlled in isolated fixture; OS dialog interaction is an owner check',
    checks: ['read actual stores', 'reject renderer destination', 'export through Updates & About', 'window-parented JSON save dialog contract', 'cancel and failed destination leave no output', 'save redacted JSON after retry', 'bounded events/turns', 'actual turn timing', 'no absolute paths, IDs or message text'] };
}
