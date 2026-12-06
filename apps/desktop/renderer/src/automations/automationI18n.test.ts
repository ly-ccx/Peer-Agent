import assert from 'node:assert/strict';
import { readFile, readdir } from 'node:fs/promises';
import test from 'node:test';
import ts from 'typescript';
import { automationCopy, getAutomationCopy } from './automationI18n.ts';
import { formatDateTime, runStatusLabel, scheduleLabel } from './automationPresentation.ts';

test('Automation English and Chinese dictionaries expose the same complete key set', () => {
  assert.deepEqual(Object.keys(automationCopy.zh).sort(), Object.keys(automationCopy.en).sort());
  assert.equal(getAutomationCopy(false).automations, 'Automation tasks');
  assert.equal(getAutomationCopy(true).automations, '自动化任务');
  assert.equal(getAutomationCopy(true).createAutomation, '创建自动化任务');
  assert.equal(getAutomationCopy(true).immutableReceipt, '只读运行记录');
});

test('Automation schedule, dates and run statuses follow the selected locale', () => {
  const schedule = { kind: 'daily' as const, timezone: 'Asia/Shanghai', hour: 9, minute: 5 };
  assert.equal(scheduleLabel(schedule, 'en'), 'Daily · 09:05');
  assert.equal(scheduleLabel(schedule, 'zh'), '每天 · 09:05');
  assert.equal(runStatusLabel('waiting_permission', 'en'), 'Waiting for permission');
  assert.equal(runStatusLabel('waiting_permission', 'zh'), '等待授权');
  assert.match(formatDateTime('2026-01-02T03:04:00.000Z', 'en'), /2026/);
  assert.match(formatDateTime('2026-01-02T03:04:00.000Z', 'zh'), /2026/);
});

test('Bot Shell wires session isZh into Automation Center and visible copy stays centralized', async () => {
  const app = await readFile(new URL('../App.tsx', import.meta.url), 'utf8');
  const center = await readFile(new URL('./AutomationCenter.tsx', import.meta.url), 'utf8');

  assert.match(app, /<BotListShell[\s\S]*?isZh=\{isZh\}/);
  const shell = await readFile(new URL('../project-agent/BotListShell.tsx', import.meta.url), 'utf8');
  assert.match(shell, /<AutomationCenter[\s\S]*?isZh=\{isZh\}/);
  assert.match(center, /const copy = getAutomationCopy\(isZh\)/);

  const forbiddenVisibleEnglish = [
    '>Automation tasks<', '>New automation<', '>Pause all<', '>Create automation<',
    '>No runs yet<', '>Immutable result receipt<', '>Open conversation<',
    'placeholder="Search automations"', 'label="Next run"', 'label="Workspace"',
  ];
  for (const value of forbiddenVisibleEnglish) {
    assert.equal(center.includes(value), false, `AutomationCenter must not hard-code visible copy: ${value}`);
  }
});

test('automation and shared non-channel copy use Peer branding', async () => {
  const automation = await readFile(new URL('./automationI18n.ts', import.meta.url), 'utf8');
  const root = new URL('../../../../../packages/i18n/src/', import.meta.url);
  const competitor = /\b(?:ChatGPT|OpenAI|Claude|Anthropic|Gemini|Grok|Copilot)\b/i;
  assert.doesNotMatch(automation, competitor);
  for (const name of await readdir(root)) {
    if (!name.endsWith('.ts') || name.endsWith('.test.ts')) continue;
    const file = ts.createSourceFile(name, await readFile(new URL(name, root), 'utf8'), ts.ScriptTarget.Latest, true);
    function check(node: ts.Node) {
      if (ts.isPropertyAssignment(node) && node.name.getText(file).replace(/['"]/g, '') === 'modelRouting.fastUnsupported') return;
      if (ts.isStringLiteralLike(node) || ts.isTemplateHead(node) || ts.isTemplateMiddle(node) || ts.isTemplateTail(node)) {
        assert.doesNotMatch(node.text, competitor, name + ' line ' + (file.getLineAndCharacterOfPosition(node.getStart(file)).line + 1));
      }
      ts.forEachChild(node, check);
    }
    check(file);
  }
  assert.equal(automationCopy.zh.chatDraftTemplate, '帮我设置一个定时任务。请先说明 Peer 会如何运行，再问我想做什么、什么时候做。');
});
