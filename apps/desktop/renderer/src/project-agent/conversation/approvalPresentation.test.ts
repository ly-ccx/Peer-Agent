import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import { approvalPresentation } from './approvalPresentation.ts';

const zh = createI18n('zh-CN');
const project = (capability: string, review: object, worktree?: string) =>
  approvalPresentation(capability, JSON.stringify(review), zh, { worktreePath: worktree });

test('browser previews distinguish local requests, submissions and the target of a redirect', () => {
  const click = project('local.browser.interact', {
    tool: 'browser_interact', arguments: { action: 'click', localPreview: true, origin: 'http://localhost:60752' },
    riskLevel: 'L3_external_write',
  });
  assert.equal(click.title, '在本地预览页执行点击');
  assert.deepEqual([click.prefix, click.target, click.action], ['http://', 'localhost:60752', '点击元素']);
  assert.deepEqual(click.badges, [{ label: '本地预览', tone: 'warning' }]);

  const type = project('local.browser.interact', { arguments: { action: 'type', localPreview: true } });
  assert.equal(type.title, '在本地预览页输入内容');

  const submit = project('local.browser.interact', {
    arguments: { action: 'type', submit: true, localPreview: true, origin: 'https://example.test/review' },
    approvalScope: { browserOrigin: { host: 'example.test' }, localPreview: false },
  });
  assert.equal(submit.title, '在外部站点提交内容');
  assert.equal(submit.tone, 'danger');
  assert.equal(submit.target, 'example.test/review');
  assert.ok(submit.metadata.includes('嵌入页面或重定向站点'));
  assert.equal(submit.badges.some(badge => badge.label === '本地预览'), false);

  assert.equal(project('local.browser.navigate', { arguments: { origin: 'https://example.test' } }).title, '访问外部页面');
});

test('shell review preserves the resolved directory, line breaks and host supplied details', () => {
  const review = {
    tool: 'bash', arguments: { command: 'printf hello\npwd', cwd: '/work/task/subdir', timeoutMs: 1200 },
    riskLevel: 'L1_local_read', reasonCode: 'approval_required_no_os_sandbox',
  };
  const shell = project('local.shell.exec', review, '/work/task');
  assert.equal(shell.title, '运行本地终端命令');
  assert.equal(shell.prefix, '$ ');
  assert.equal(shell.target, 'printf hello\npwd');
  assert.deepEqual(shell.badges.map(badge => badge.label), ['无 OS 沙箱', '工作树内']);
  assert.deepEqual(shell.metadata, ['目录：/work/task/subdir']);
  assert.deepEqual(JSON.parse(shell.parameters.slice(shell.parameters.indexOf('\n') + 1)), review);
  const high = project('local.shell.exec', { ...review, riskLevel: 'L5_destructive' }, '/work/task-other');
  assert.equal(high.tone, 'danger');
  assert.deepEqual(high.badges.map(badge => badge.label), ['高风险', '无 OS 沙箱']);
});

test('file and fallback intent labels keep capability IDs in the disclosure', () => {
  const write = project('local.fs.write', { arguments: { path: '/work/other/config', mode: 'append' } }, '/work/active');
  assert.equal(write.title, '写入工作区外文件');
  assert.equal(write.tone, 'info');
  assert.deepEqual(write.metadata, ['在文件末尾追加内容']);
  assert.equal(project('local.file.edit', { reasonCode: 'protected_path' }).title, '修改受保护文件');
  assert.equal(project('local.file.write', { arguments: { path: '/work/active/config' } }, '/work/active').title, '写入文件');

  const unknown = project('local.mcp.example.make_summary', { tool: 'mcp__Example__Make_Summary', arguments: { format: 'text' } });
  assert.equal(unknown.title, '执行工具操作');
  assert.equal(unknown.subtitle, 'Example Make Summary');
  assert.match(unknown.parameters, /^Capability: local\.mcp\.example\.make_summary/);
  const exact = '{ "arguments": { "id": 9007199254740993 }, "tool": "future_action" }';
  assert.equal(approvalPresentation('future.action', exact, zh).parameters, 'Capability: future.action\n' + exact);
  assert.equal(approvalPresentation('future.action', 'legacy content', createI18n('en-US')).parameters,
    'Capability: future.action\nlegacy content');
});
