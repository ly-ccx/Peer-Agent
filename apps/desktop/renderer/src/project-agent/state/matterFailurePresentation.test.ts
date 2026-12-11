import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import { normalizeBotMessage, visibleBotMessages } from './botConversationState.ts';
import { matterFailureCopy } from './matterFailurePresentation.ts';

test('distinguishes preflight, execution, verification, unknown and historical failures in both locales', () => {
  const zh = createI18n('zh-CN');
  const en = createI18n('en-US');
  const cases = [
    { failureStage:'preflight', failureCode:'runtime_checkout_unverified', failureReasonCode:'parent_conversation_owner_mismatch' },
    { failureStage:'launch' },
    { failureStage:'execution', failureCode:'runtime_turn_failed' },
    { hostStatus:'verification_failed' },
    { failureStage:'outcome_unknown', failureCode:'execution_outcome_unknown' },
    { hostStatus:'interrupted' },
    { hostStatus:'failed' },
  ] as const;
  assert.deepEqual(cases.map(fact => matterFailureCopy(zh, fact).title), [
    '执行启动失败', '执行启动失败', '上次执行失败', '验收未通过', '上次执行在确认完成前中断', '上次执行在确认完成前中断', '上次执行失败',
  ]);
  assert.deepEqual(cases.map(fact => matterFailureCopy(en, fact).title), [
    'Execution failed to start', 'Execution failed to start', 'Last run failed', 'Verification failed',
    'The last run stopped before completion', 'The last run stopped before completion', 'Last run failed',
  ]);
  assert.match(matterFailureCopy(zh, cases[0]).reason, /派发会话归属校验未通过.*runtime_checkout_unverified/);
  assert.doesNotMatch(matterFailureCopy(zh, cases.at(-1)).reason, /undefined/);
});

test('host failure receipt survives conversation projection with a Matter navigation target', () => {
  const msg = normalizeBotMessage({
    id:'failure', role:'assistant', kind:'system_card', content:'',
    cards:[{ cardId:'failure', kind:'matter_run_failure', matterId:'m-10', number:10,
      title:'Repair', transition:'failed', failureStage:'preflight', failureCode:'runtime_checkout_unverified' }],
  });
  assert.ok(msg);
  const [visible] = visibleBotMessages([msg]);
  assert.equal(visible?.cards[0]?.matterRunFailure?.matterId, 'm-10');
  assert.equal(visible?.cards[0]?.matterRunFailure?.number, 10);
});

test('a worker denial remains localized after projecting the host receipt and detail', () => {
  const msg = normalizeBotMessage({
    id: 'denial', role: 'assistant', kind: 'system_card', content: '',
    cards: [{ cardId: 'denial', kind: 'matter_run_failure', matterId: 'm-11', number: 11,
      title: 'Repair', transition: 'failed', failureStage: 'execution', failureCode: 'permission_denied',
      workerDenial: { deniedTool: 'file_read', denialReasonCode: 'protected_tool_target_denied' } }],
  });
  assert.ok(msg);
  const receipt = visibleBotMessages([msg])[0]?.cards[0]?.matterRunFailure;
  assert.ok(receipt);
  const detail = matterFailureCopy(createI18n('zh-CN'), { ...receipt, hostStatus: 'failed' });
  assert.match(detail.reason, /文件读取.*受保护/);
  assert.equal(detail.reason.split('permission_denied').length, 2);
});
