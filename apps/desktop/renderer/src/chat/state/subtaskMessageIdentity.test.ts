import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import {
  areTranscriptContextsEqual,
  classifySubtaskMessage,
  isSubagentProcessOnlyMessage,
  parseDelegatedTaskBrief,
  resolveSubtaskRoleLabel,
} from './subtaskMessageIdentity.ts';

describe('classifySubtaskMessage', () => {
  it('classifies all four explicit roles accurately', () => {
    assert.equal(
      classifySubtaskMessage({
        id: 'brief-sess-1',
        role: 'user',
        senderRole: 'parent_bot',
        senderKind: 'task_brief',
        content: 'Investigate login redirect',
      }),
      'parent_brief',
    );
    assert.equal(
      classifySubtaskMessage({
        id: 'worker-input-sess-1-1',
        role: 'user',
        senderRole: 'parent_bot',
        senderKind: 'parent_steer',
        content: 'Focus on the OAuth callback branch.',
      }),
      'parent_steer',
    );
    assert.equal(
      classifySubtaskMessage({
        id: 'worker-followup-sess-1-1',
        role: 'user',
        senderRole: 'user',
        senderKind: 'user_followup',
        content: 'Could you also verify dark mode?',
      }),
      'user_followup',
    );
    assert.equal(
      classifySubtaskMessage({
        id: 'a-1',
        role: 'assistant',
        content: 'Fixed and verified.',
      }),
      'subagent',
    );
    assert.equal(
      classifySubtaskMessage({
        id: 'sys-1',
        role: 'system',
        content: 'system note',
      }),
      null,
    );
  });

  it('infers parent_brief for historical sessions without senderRole/senderKind', () => {
    assert.equal(
      classifySubtaskMessage({
        id: 'brief-legacy-123',
        role: 'user',
        content: 'Carry out the Matter goal.',
      }),
      'parent_brief',
    );
    assert.equal(
      classifySubtaskMessage({
        id: 'message-legacy-456',
        role: 'user',
        content: 'Delegated Task: Audit CSS tokens\n\nObjective:\nCarry out the Matter goal.',
      }),
      'parent_brief',
    );
    assert.equal(
      classifySubtaskMessage({
        id: 'agent-answer-hash',
        role: 'user',
        content: 'Proceed with option A.',
      }),
      'parent_steer',
    );
  });

  it('does not misclassify an explicit user message quoting Delegated Task:', () => {
    assert.equal(
      classifySubtaskMessage({
        id: 'worker-input-sess-2-1',
        role: 'user',
        senderRole: 'user',
        senderKind: 'user_followup',
        content: 'Delegated Task: please explain why this string showed up',
      }),
      'user_followup',
    );
  });
});

describe('parseDelegatedTaskBrief', () => {
  it('parses Delegated Task template with generic placeholder objective without exposing raw template', () => {
    const parsed = parseDelegatedTaskBrief(
      'Delegated Task: 修复登录重定向问题\n\nObjective:\nCarry out the Matter goal.\n',
    );
    assert.equal(parsed.isTemplate, true);
    assert.equal(parsed.title, '修复登录重定向问题');
    assert.equal(parsed.isGenericObjective, true);
    assert.equal(parsed.objective, '');
    assert.equal(parsed.criteria.length, 0);
    assert.equal(parsed.turnBudget, null);
    assert.equal(parsed.isLong, false);
  });

  it('strips trailing Authoritative specification footer inside Delegated Task templates', () => {
    const parsed = parseDelegatedTaskBrief(
      'Delegated Task: Verify release\n\nObjective:\nCarry out the Matter goal.\n\nAuthoritative specification: spec.md\nsha256: abc\n',
    );
    assert.equal(parsed.isTemplate, true);
    assert.equal(parsed.title, 'Verify release');
    assert.equal(parsed.isGenericObjective, true);
    assert.equal(parsed.objective, '');
  });

  it('parses Objective, multiple Success Criteria, and Turn budget and marks long briefs collapsible', () => {
    const parsed = parseDelegatedTaskBrief([
      'Delegated Task: Refactor transcript roles',
      '',
      'Objective:',
      'Differentiate parent bot dispatch briefs, guidance steers, user follow-ups, and sub-agent answers.',
      '',
      'Success Criteria:',
      '- [command] cargo test -p peer-project-agent passes',
      '- [command] pnpm ui:check passes',
      '- [manual] Verified in Paper and Obsidian themes',
      '',
      'Turn budget: 12 turns.',
    ].join('\n'));
    assert.equal(parsed.isTemplate, true);
    assert.equal(parsed.title, 'Refactor transcript roles');
    assert.equal(parsed.isGenericObjective, false);
    assert.equal(
      parsed.objective,
      'Differentiate parent bot dispatch briefs, guidance steers, user follow-ups, and sub-agent answers.',
    );
    assert.deepEqual(parsed.criteria, [
      { kind: 'command', text: 'cargo test -p peer-project-agent passes' },
      { kind: 'command', text: 'pnpm ui:check passes' },
      { kind: 'manual', text: 'Verified in Paper and Obsidian themes' },
    ]);
    assert.equal(parsed.turnBudget, 12);
    assert.equal(parsed.isLong, true);
  });

  it('handles non-template Matter placeholder briefs with fallback taskTitle', () => {
    const parsed = parseDelegatedTaskBrief('Carry out the Matter goal.', '子任务角色视觉区分');
    assert.equal(parsed.isTemplate, false);
    assert.equal(parsed.title, '子任务角色视觉区分');
    assert.equal(parsed.isGenericObjective, true);
    assert.equal(parsed.objective, '');
    assert.equal(parsed.isLong, false);
  });

  it('marks long plain briefs collapsible with a bounded preview', () => {
    const longText = Array.from({ length: 8 }, (_, idx) => `Requirement line ${idx + 1}: verify transcript layout details.`).join('\n');
    const parsed = parseDelegatedTaskBrief(longText);
    assert.equal(parsed.isTemplate, false);
    assert.equal(parsed.isGenericObjective, false);
    assert.equal(parsed.isLong, true);
    assert.ok(parsed.previewText.endsWith('…'));
    assert.ok(parsed.previewText.length < longText.length);
  });
});

describe('isSubagentProcessOnlyMessage', () => {
  it('identifies tool-only / thinking-only assistant rows vs formal replies', () => {
    assert.equal(
      isSubagentProcessOnlyMessage({
        role: 'assistant',
        content: '',
        segments: [{ type: 'tool-call', tool: 'read_file', args: { path: 'a.ts' }, result: 'ok' }],
      }),
      true,
    );
    assert.equal(
      isSubagentProcessOnlyMessage({
        role: 'assistant',
        content: '',
        segments: [
          { type: 'tool-call', tool: 'read_file', args: { path: 'a.ts' }, result: 'ok' },
          { type: 'text', content: 'Found the root cause.' },
        ],
      }),
      false,
    );
    assert.equal(
      isSubagentProcessOnlyMessage({
        role: 'assistant',
        content: 'Final summary',
        segments: [{ type: 'tool-call', tool: 'read_file', args: { path: 'a.ts' }, result: 'ok' }],
      }),
      false,
    );
    assert.equal(
      isSubagentProcessOnlyMessage({
        role: 'assistant',
        content: '',
        segments: [],
      }),
      false,
    );
  });
});

describe('resolveSubtaskRoleLabel and context equality', () => {
  it('formats zh-CN and en-US labels for all 4 roles via i18n', () => {
    const zh = createI18n('zh-CN');
    const en = createI18n('en-US');
    const ctxZh = { kind: 'subtask' as const, leadBotName: '项目助手', workerLabel: '子 Agent · gpt-6.3-astra' };
    const ctxEn = { kind: 'subtask' as const, leadBotName: 'Project Bot', workerLabel: 'Sub-agent · gpt-6.3-astra' };

    assert.equal(resolveSubtaskRoleLabel('parent_brief', ctxZh, true, zh), '项目助手 · 派发任务');
    assert.equal(resolveSubtaskRoleLabel('parent_steer', ctxZh, true, zh), '项目助手 · 补充指引');
    assert.equal(resolveSubtaskRoleLabel('user_followup', ctxZh, true, zh), '你');
    assert.equal(resolveSubtaskRoleLabel('subagent', ctxZh, true, zh), '子 Agent · gpt-6.3-astra');

    assert.equal(resolveSubtaskRoleLabel('parent_brief', ctxEn, false, en), 'Project Bot · Dispatched task');
    assert.equal(resolveSubtaskRoleLabel('parent_steer', ctxEn, false, en), 'Project Bot · Guidance');
    assert.equal(resolveSubtaskRoleLabel('user_followup', ctxEn, false, en), 'You');
    assert.equal(resolveSubtaskRoleLabel('subagent', ctxEn, false, en), 'Sub-agent · gpt-6.3-astra');
  });

  it('compares transcript contexts structurally', () => {
    const a = { kind: 'subtask' as const, leadBotName: 'Bot', workerLabel: 'Sub-agent · opus', taskTitle: 'Task' };
    assert.equal(areTranscriptContextsEqual(a, { ...a }), true);
    assert.equal(areTranscriptContextsEqual(a, { ...a, workerLabel: 'Sub-agent' }), false);
    assert.equal(areTranscriptContextsEqual(a, undefined), false);
    assert.equal(areTranscriptContextsEqual(undefined, undefined), true);
  });
});
