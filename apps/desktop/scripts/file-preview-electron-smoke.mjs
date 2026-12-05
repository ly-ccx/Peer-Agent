import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { launchElectronTest } from './electron-test-launch.mjs';
import { createConversationStore } from '@peer-agent/conversation-store';
import { createBotLifecycle, createGoalPlanStore, createMemoryStore, createProjectRegistry } from '@peer-agent/runtime-node';
import { assertIsolatedHome, writeBotShellHistory } from './seed-bot-shell-home.mjs';
import { createOwnedProcessRegistry } from './lab-process-identity.mjs';
import { captureDocumentFrost, measureFrostPanel, assertFrostTheme } from './file-preview-frost-capture.mjs';

function seedBotFilePreview({ root, home, workspace, conversationId, messages }) {
  const report = path.join(root, 'Documents', 'Peer-Agent-remote-branch-resume-audit-2026-12-01-final.json');
  const notes = path.join(root, 'report.md');
  const restricted = path.join(root, 'Documents', 'follow-up.md');
  const protectedPath = path.join(root, '.ssh', 'id_rsa.json');
  mkdirSync(path.dirname(protectedPath), { recursive: true });
  writeFileSync(protectedPath, 'SENSITIVE_MUST_NOT_RENDER');
  for (const name of ['Peer-Agent', 'Peer-Knowledge', 'Peer-Site', 'Peer-Plugins', 'Peer-Games']) {
    execFileSync('git', ['init', '--quiet', path.join(workspace, name)], { windowsHide: true });
  }
  const document = path.join(workspace, 'docs', '验收记录.md');
  const git = (...args) => execFileSync('git', ['-C', workspace, ...args], { windowsHide: true }).toString().trim();
  const markdown = [
    '# 抽屉导航验收记录', '',
    '本次验收核对了从回复依据下钻到证据文件标签的完整单向返回路径，确保各个视图都能回到正确的阅读位置。', '',
    '- 新标签页只显示标签与窗口控制。',
    '- 证据文件激活时，顶栏右侧显示紧凑的 `返回依据` 入口。',
    '- 点击返回后回到根视图「回复详情」，并消费本次返回记录。', '',
    '> 420px 默认抽屉和宽展阅读视图均纳入本次验收。', '',
    '## 关联核验项', '',
    '切换到其他文档标签时隐藏返回入口。重新打开证据后，仍可回到对应的回复详情。', '',
  ].join('\n');
  mkdirSync(path.dirname(document), { recursive: true });
  git('init', '--quiet');
  writeFileSync(document, markdown.replace('- 新标签页只显示标签与窗口控制。', '- 新标签页仍显示旧的返回入口。')
    .replace('- 点击返回后回到根视图「回复详情」，并消费本次返回记录。\n', ''));
  git('add', '--', 'docs/验收记录.md');
  git('-c', 'user.name=Preview Fixture', '-c', 'user.email=preview@example.invalid', 'commit', '--quiet', '-m', 'Preview fixture baseline');
  const commit = git('rev-parse', 'HEAD');
  writeFileSync(document, markdown);
  const evidenceRef = 'tool-result://document-frost-fixture';
  createGoalPlanStore({ storeDir: path.join(home, 'goal-plans') }).recordEvidenceRefs({
    evidenceRefs: [evidenceRef], conversationId, capabilityId: 'local.file.read', toolName: 'read_file',
    bodyPreview: { kind: 'file', text: '已核对标签切换、证据返回与工作区外预览。' },
    userArtifacts: [{ kind: 'file', ref: pathToFileURL(document).href, path: document, label: '验收记录.md' }],
  });
  writeFileSync(report, JSON.stringify({
    report: 'Peer Agent remote branch resume audit',
    verifiedBranches: 144,
    status: 'READ_ONLY_PREVIEW_OK',
    summary: { retained: 114, cleaned: 30, unresolved: 0 },
    results: [{ branch: 'PeerAgent/dev/0.1.0', result: 'retained' }, { branch: 'fix/branch-audit-sample', result: 'cleaned' }],
  }));
  writeFileSync(notes, '# 清理摘要\n\n已完成逐条核对。\n');
  writeFileSync(restricted, '# 确认后已打开\n\n该文件的正文来自隔离测试目录。\n');
  messages.push({ id: 'preview-input', role: 'user', kind: 'user_input', content: '核对远端分支，并把逐条结果和清理摘要发给我。', createdAt: new Date().toISOString() });
  const markdownPath = value => value.split(path.sep).join('/');
  messages.push({ id: 'preview-reply', role: 'assistant', kind: 'agent_reply', createdAt: new Date().toISOString(),
    replyTo: ['preview-input'], meta: { evidenceRefs: [evidenceRef] }, content: '已核对 144 条远端分支。完整报告包含每条分支的原提交号和处理结果。\n\n'
      + `[查看 144 条分支的完整名称、原提交号和逐条结果](<${markdownPath(report)}>) · [查看清理摘要](<${markdownPath(notes)}>)\n\n`
      + `[查看后续记录](<${markdownPath(restricted)}>) · [验证受保护路径](<${markdownPath(protectedPath)}>)` });
  return { report: markdownPath(report), restricted: markdownPath(restricted), commit };
}

async function checkBotFilePreview({ page, until, fixture, bot, report, captureDirectory, auditPath }) {
  const reply = page.locator('#bot-msg-preview-reply');
  const activeDocument = page.locator('.resource-document[data-active="true"]');
  const original = await page.evaluate(() => window.peerAgent.getSettings());
  const changeMode = async accessLevel => {
    const result = await page.evaluate(async ({ workspaceId, accessLevel }) => {
      const current = await window.peerAgent.projectAgentReadAccessPolicy({ workspaceId });
      return window.peerAgent.projectAgentUpdateAccessPolicy({ workspaceId, expectedRevision: current.policy.revision, accessLevel });
    }, { workspaceId: bot.workspaceId, accessLevel });
    assert.equal(result.ok, true, JSON.stringify(result));
    assert.equal(result.policy.accessLevel, accessLevel);
  };
  const theme = async mode => {
    await page.emulateMedia({ colorScheme: mode === 'system' ? null : mode });
    if (mode !== 'system') await until(() => page.locator('html').getAttribute('data-theme'), value => value === mode);
  };
  const panel = page.locator('.resource-workspace');
  const shot = filename => panel.screenshot({ path: path.join(captureDirectory, filename), animations: 'disabled', scale: 'css' });
  mkdirSync(captureDirectory, { recursive: true });
  const audit = { sourceHead: report.sourceHead, sourceDirty: report.sourceDirty };
  const open = text => reply.getByRole('link', { name: text, exact: true }).click();
  const jsonLink = '查看 144 条分支的完整名称、原提交号和逐条结果';
  const selectMode = name => activeDocument.getByRole('tab', { name, exact: true }).click();

  await page.setViewportSize({ width: 1480, height: 880 });
  await changeMode('full_local');
  await theme('light');
  const unsolicited = await page.evaluate(({ workspaceId, conversationId, path }) => window.peerAgent.requestDocumentPreview({
    reference: { workspaceId, path }, conversationId,
  }), { ...bot, path: fixture.report });
  assert.equal(unsolicited.status, 'scope_denied', 'background requests cannot mint a preview');
  const scopedBackground = await page.evaluate(({ workspaceId, path }) => window.peerAgent.readFile('', undefined, undefined, { workspaceId, path }),
    { workspaceId: bot.workspaceId, path: fixture.report });
  assert.equal(scopedBackground.status, 'scope_denied', 'plain scoped reads stay bounded even in full mode');
  await open(jsonLink);
  await activeDocument.getByText('READ_ONLY_PREVIEW_OK', { exact: false }).waitFor();
  await activeDocument.getByText('工作区外 · 只读', { exact: true }).waitFor();
  await selectMode('源码');
  await activeDocument.getByText('READ_ONLY_PREVIEW_OK', { exact: false }).waitFor();
  await selectMode('正文');
  await captureDocumentFrost({ page, reply, panel, activeDocument, theme, selectMode, shot, audit, commit: fixture.commit });
  await open(jsonLink);
  await activeDocument.getByText('READ_ONLY_PREVIEW_OK', { exact: false }).waitFor();
  await activeDocument.getByText('工作区外 · 只读', { exact: true }).waitFor();
  assert.equal(await activeDocument.locator('.resource-document-actions button').count(), 1, 'external files only expose refresh');
  await activeDocument.locator('.hljs-attr').first().waitFor();
  audit.darkExternalJson = await measureFrostPanel(panel);
  assert.equal(audit.darkExternalJson.sourceGutterWidth, 38);
  await shot('05-dark-external-json.png');
  await open('查看清理摘要');
  await activeDocument.getByRole('heading', { name: '清理摘要', exact: true }).waitFor();

  await changeMode('ask_before_local');
  await open('查看后续记录');
  const gate = activeDocument.getByRole('button', { name: '仅只读预览此文件', exact: true });
  await gate.waitFor();
  await activeDocument.getByText('该文件位于当前工作区外', { exact: true }).waitFor();
  await activeDocument.locator('.resource-preview-gate-card code').filter({ hasText: 'follow-up.md' }).waitFor();
  assert.equal(await activeDocument.getByRole('heading', { name: '确认后已打开' }).count(), 0);
  audit.darkGate = await measureFrostPanel(panel);
  assertFrostTheme(audit.darkGate, 'dark');
  assert.equal(audit.darkGate.shieldWidth, 32);
  assert.equal(audit.darkGate.shieldHeight, 32);
  assert.ok(audit.darkGate.gateWidth <= 348);
  assert.ok(await gate.getAttribute('data-document-preview-confirm'));
  await shot('06-dark-restricted-gate.png');
  await theme('light');
  audit.lightGate = await measureFrostPanel(panel);
  assertFrostTheme(audit.lightGate, 'light');
  await theme('dark');
  await gate.click();
  await activeDocument.getByRole('heading', { name: '确认后已打开', exact: true }).waitFor();
  await selectMode('源码');
  await activeDocument.getByText('确认后已打开', { exact: false }).waitFor();
  await selectMode('Diff');
  await activeDocument.getByText('暂时无法读取差异', { exact: true }).waitFor();
  await open('验证受保护路径');
  await activeDocument.getByText('此路径受保护，无法在应用内预览。', { exact: true }).waitFor();
  assert.equal(await gate.count(), 0);
  await theme(original.appearance?.mode ?? 'light');
  await page.setViewportSize({ width: 1280, height: 800 });
  mkdirSync(path.dirname(auditPath), { recursive: true });
  writeFileSync(auditPath, JSON.stringify(audit, null, 2) + '\n');
  report.visualAudit = auditPath;
  report.checks.push('trusted Electron reply gestures open JSON and Markdown outside peer-dev, restricted mode confirms an exact file, sensitive files stay denied');
}

const source = fileURLToPath(new URL('../../..', import.meta.url));
const root = mkdtempSync(path.join(os.tmpdir(), 'peer-file-preview-'));
const home = assertIsolatedHome(path.join(root, 'data'));
const workspace = path.join(root, 'Documents', 'Develop', 'peer-dev');
const nativeCore = path.join(source, 'target/release/peer-native');
const fixtureVault = path.join(source, 'target/debug/examples/vault-fixture');
assert.ok(existsSync(nativeCore) && existsSync(fixtureVault), 'Build the L1 native binary and vault fixture first.');
mkdirSync(home, { recursive: true });
mkdirSync(workspace, { recursive: true });
const registry = createProjectRegistry({ filePath: path.join(home, 'projects/registry.json') });
const conversations = createConversationStore({ storeDir: path.join(home, 'conversations') });
const memories = createMemoryStore({ rootDir: home });
const lifecycle = createBotLifecycle({ rootDir: home, registry, conversationStore: conversations, memoryStore: memories });
const { workspaceId } = registry.ensureForPath(workspace);
const { ok, profile } = lifecycle.ensureBot(workspaceId);
assert.equal(ok, true);
const conversationId = profile.agentConversationId;
const history = [];
const fixture = seedBotFilePreview({ root, home, workspace, conversationId, messages: history });
writeBotShellHistory(home, conversationId, history);
writeFileSync(path.join(home, 'settings.json'), JSON.stringify({
  schemaVersion: 3, locale: 'zh-CN', appearance: { mode: 'system' }, memory: { enabled: false },
  projectAgent: { shell: 'bots', shellIntroDismissed: true },
  workspaces: [{ id: workspaceId, path: workspace, name: 'peer-dev' }], activeWorkspace: workspace,
}));
writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 17), { mode: 0o600 });
const entry = path.join(root, 'entry.mjs');
writeFileSync(entry, `import { app } from 'electron';
app.setPath('userData', ${JSON.stringify(path.join(root, 'chromium'))});
`
  + `await import(${JSON.stringify(pathToFileURL(path.join(source, 'apps/desktop/electron/main/main.mjs')).href)});
`);
const env = { ...process.env, PEER_AGENT_HOME: home, PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
  PEER_CORE_ENGINE: 'rust', PEER_CORE_CLASSIC: '1', PEER_CORE_DAEMON: '0', PEER_CORE_BINARY_PATH: nativeCore,
  PEER_CREDENTIAL_HELPER_PATH: fixtureVault, PEER_WORKSPACE_ROOT: workspace };
for (const key of ['ELECTRON_RUN_AS_NODE', 'VITE_DEV_SERVER_URL', 'PEER_KNOWLEDGE_ROOT', 'PEER_MODEL_API_KEY', 'PEER_MODEL_ID', 'PEER_MODEL_BASE_URL']) delete env[key];
const until = async (read, predicate) => {
  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    const value = await read();
    if (predicate(value)) return value;
    await new Promise(resolve => setTimeout(resolve, 50));
  }
  throw new Error(`Timed out waiting for focused preview state: ${read}`);
};

const report = { root, sourceHead: execFileSync('git', ['rev-parse', 'HEAD'], { cwd: source, encoding: 'utf8' }).trim(),
  sourceDirty: Boolean(execFileSync('git', ['status', '--porcelain'], { cwd: source, encoding: 'utf8' }).trim()),
  platform: process.platform, checks: [], pageErrors: [] };
const owned = createOwnedProcessRegistry();
const logs = [];
let page, handle;
try {
  const app = await launchElectronTest({ args: [entry], env, cwd: path.join(source, 'apps/desktop'), timeout: 30000 });
  handle = owned.register({ process: app.process(), close: () => app.close() });
  for (const stream of [app.process().stdout, app.process().stderr]) stream.on('data', data => logs.push(String(data)));
  page = await until(() => app.windows().find(window => window.url().includes('/dist/index.html') && !window.url().includes('window=')), Boolean);
  page.setDefaultTimeout(15_000);
  page.on('pageerror', error => report.pageErrors.push(error.message));
  await page.locator('.bot-row').filter({ has: page.getByText('peer-dev', { exact: true }) }).click();
  await page.locator('.bot-composer textarea').waitFor();
  await checkBotFilePreview({ page, until, fixture, bot: { workspaceId, conversationId }, report,
    captureDirectory: process.env.PEER_FILE_PREVIEW_SCREENSHOTS || path.join(root, 'screenshots'),
    auditPath: process.env.PEER_FILE_PREVIEW_AUDIT || path.join(root, 'visual-audit.json') });
  assert.deepEqual(report.pageErrors, []);
  report.ok = true;
} catch (error) {
  report.ok = false;
  report.error = String(error.stack || error);
  process.exitCode = 1;
  if (page) await page.screenshot({ path: path.join(root, 'failure.png') }).catch(() => {});
} finally {
  if (handle) {
    report.ownedStop = await owned.stop({ handleId: handle, reason: 'owned' });
    if (!report.ownedStop.ok) { report.ok = false; process.exitCode = 1; }
  }
  writeFileSync(path.join(root, 'electron.log'), logs.join(''));
  writeFileSync(path.join(root, 'report.json'), JSON.stringify(report, null, 2));
  console.log(JSON.stringify(report));
}
