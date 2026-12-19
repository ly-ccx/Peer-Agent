import assert from 'node:assert/strict';
import test from 'node:test';
import {
  allowConversationHandoff,
  blankConversationLabel,
  capsuleEngineListed,
  engineMcpHint,
  handoffActionLabel,
  threadEngineEligible,
} from './globalPeerEngines.ts';

test('global Peer lists the same engines and handoff actions as a project Bot', () => {
  const engines = [
    { source: 'configured', category: 'builtin', id: 'peer-builtin', selectable: true },
    { source: 'configured', category: 'native_cli', id: 'codex-default', selectable: true },
    { source: 'configured', category: 'native_cli', id: 'claude-code-default', selectable: true },
    { source: 'catalog', category: 'native_cli', id: 'catalog-codex', selectable: false },
    { source: 'catalog', category: 'acp', id: 'catalog-acp', selectable: false },
  ];
  const listed = engines.filter(engine => capsuleEngineListed(engine.source, engine.category));
  assert.deepEqual(listed.map(engine => engine.id), [
    'peer-builtin', 'codex-default', 'claude-code-default', 'catalog-codex',
  ]);
  const eligible = engines.filter(engine => threadEngineEligible(
    engine.source, engine.selectable, engine.id, 'peer-builtin',
  ));
  assert.deepEqual(eligible.map(engine => engine.id), ['codex-default', 'claude-code-default']);
  assert.equal(allowConversationHandoff(true, false), true);
  assert.equal(blankConversationLabel(true), '使用其他引擎新开空白对话…');
  assert.equal(handoffActionLabel(false), 'Hand off context to another engine…');
  assert.equal(engineMcpHint('native_cli', false, true), '此引擎不支持 MCP，仅可对话与读写沙箱文件');
  assert.equal(engineMcpHint('builtin', false, true), '');
  assert.equal(engineMcpHint('native_cli', true, false), '');
});
