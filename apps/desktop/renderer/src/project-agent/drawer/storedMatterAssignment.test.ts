import assert from 'node:assert/strict';
import test from 'node:test';
import { projectStoredMatterAssignment, projectStoredMatterUserMessage } from './storedMatterAssignment.ts';

test('legacy handoff bubbles only expose the readable assignment', () => {
  const prefix = 'Continue from the stored Matter files.\n';
  const explanation = 'Continue with the stored Matter specification.';
  const pack = JSON.stringify({ spec: { absolutePath: '/Users/example/.peer-agent/spec.md' }, brief: 'Run the tests.' });
  assert.equal(projectStoredMatterAssignment(prefix + pack, explanation), 'Run the tests.\n\n' + explanation);
  assert.equal(projectStoredMatterAssignment(prefix + pack.slice(0, 66), explanation), explanation);
  assert.equal(projectStoredMatterAssignment(prefix + '{"brief":"Read /Users/example/.peer-agent/spec.md"}', explanation), explanation);
  assert.equal(projectStoredMatterAssignment('Run the tests.', explanation), 'Run the tests.');
});

test('same-run follow-up bubbles strip host run/spec trailers verbatim from Round 22 screenshot', () => {
  const explanation = '请按已存的任务书说明继续执行。';
  const round22 = [
    '把顶部突兀的协同记录栏也顺手清理掉，确保工作台可以正常滚动。',
    '',
    'Matter a9f64220-4187-4bb8-bf49-162758ac3652 run c4199434-0d43-47bd-b92b-ea7bb81c40e4. Continue in this same run and worktree.',
    'eventId: e40384c80b09d8b35cead',
    '',
    'Authoritative specification: spec.md',
    'Use the mounted Matter reader for spec.md and report.md if applicable.',
  ].join('\n');
  const projected = projectStoredMatterUserMessage(round22, explanation);
  assert.equal(projected, '把顶部突兀的协同记录栏也顺手清理掉，确保工作台可以正常滚动。');
  assert.doesNotMatch(projected, /Authoritative specification:|Continue in this same run and worktree|eventId:|\.peer-agent/);
});

test('same-run follow-up preserves real non-duplicate mustFix items and strips legacy absolutePath tails', () => {
  const explanation = 'Continue with the stored Matter specification.';
  const withMustFix = [
    '请修复滚动链路。',
    '',
    'Matter m-1 run r-2. Continue in this same run and worktree.',
    'mustFix:',
    '- 补齐 .chat-surface-shell 的 flex 高度约束',
    '- 请修复滚动链路。',
    '- Read /Users/example/.peer-agent/spec.md',
    'eventId: ev-123',
    '',
    'Authoritative specification: spec.md',
    'Use the mounted Matter reader for spec.md and report.md if applicable.',
  ].join('\n');
  assert.equal(
    projectStoredMatterUserMessage(withMustFix, explanation, '需修复项'),
    '请修复滚动链路。\n\n需修复项：\n- 补齐 .chat-surface-shell 的 flex 高度约束',
  );

  const legacyAbsolute = '继续跑测试\n\nMatter id run id. Continue in this same run and worktree. Read spec.md and the latest report.md with read_file. spec absolutePath /Users/example/.peer-agent/spec.md';
  assert.equal(projectStoredMatterUserMessage(legacyAbsolute, explanation), '继续跑测试');

  const standaloneFooter = '检查发布说明\n\nAuthoritative specification: spec.md\nabsolutePath: /Users/example/.peer-agent/spec.md\nsha256: abc123\nRead that file with read_file.';
  assert.equal(projectStoredMatterUserMessage(standaloneFooter, explanation), '检查发布说明');
  assert.equal(projectStoredMatterAssignment(standaloneFooter, explanation), '检查发布说明');

  const emptyAfterStrip = 'Matter m-1 run r-2. Continue in this same run and worktree.\neventId: ev-999\n\nAuthoritative specification: spec.md';
  assert.equal(projectStoredMatterUserMessage(emptyAfterStrip, explanation), explanation);
});

test('ordinary user follow-ups remain completely untouched', () => {
  const explanation = 'Continue with the stored Matter specification.';
  const ordinary = '请顺便核对一下 README 和 spec.md 里的版本号是否一致，不用改动接口。';
  assert.equal(projectStoredMatterUserMessage(ordinary, explanation), ordinary);
});
