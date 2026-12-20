import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import { normalizeBotMessage, visibleBotMessages } from './botConversationState.ts';
import { matterFailureCopy, matterFailureReasonKeys, readMatterFailureDiagnostic } from './matterFailurePresentation.ts';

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

test('each failure code is shown once in both languages, including projected delivery reasons', () => {
  for (const locale of ['zh-CN', 'en-US'] as const) {
    const i18n = createI18n(locale);
    const wrapped = (code: string) => locale === 'zh-CN' ? `（${code}）` : `(${code})`;
    for (const failureCode of Object.keys(matterFailureReasonKeys)) {
      const copy = matterFailureCopy(i18n, { failureCode });
      assert.equal(copy.reason.split(wrapped(failureCode)).length, 2, `${locale} ${failureCode}`);
    }
    for (const deliveryReasonCode of Object.keys(matterFailureReasonKeys)
      .filter(code => code.startsWith('matter_delivery_') && code !== 'matter_delivery_persist_failed')) {
      const diagnostic = readMatterFailureDiagnostic({ deliveryReasonCode, deliveryReportBytes: 123 });
      assert.equal(diagnostic.deliveryReportBytes, 123);
      const receipt = normalizeBotMessage({
        id: 'delivery-failure', role: 'assistant', kind: 'system_card', content: '',
        cards: [{ cardId: 'delivery-failure', kind: 'matter_run_failure', matterId: 'm-12', number: 12,
          title: 'Repair', transition: 'failed', failureStage: 'execution',
          failureCode: 'matter_delivery_persist_failed', ...diagnostic }],
      });
      assert.ok(receipt);
      const fact = visibleBotMessages([receipt])[0]?.cards[0]?.matterRunFailure;
      assert.equal(fact?.deliveryReasonCode, deliveryReasonCode);
      const copy = matterFailureCopy(i18n, fact);
      assert.equal(copy.reason.split(wrapped(deliveryReasonCode)).length, 2, `${locale} ${deliveryReasonCode}`);
      assert.doesNotMatch(copy.reason, /matter_delivery_persist_failed/);
    }
  }
});

test('conversation receipts explain blockers without exposing diagnostic codes', () => {
  for (const [failureCode, expected] of [
    ['execution_stalled', /多次受阻.*自动停止/],
    ['permission_denied', /权限未通过/],
    ['protected_tool_target_denied', /受保护路径/],
    ['timeout', /响应超时/],
    ['runtime_protocol_timeout', /响应超时/],
    ['unknown_worker_error', /打开任务书查看过程记录/],
  ] as const) {
    for (const locale of ['zh-CN', 'en-US'] as const) {
      const copy = matterFailureCopy(createI18n(locale), { failureCode }, 'failed', 'receipt');
      if (locale === 'zh-CN') assert.match(copy.reason, expected);
      assert.ok(!copy.reason.includes(failureCode));
    }
  }
});

test('coordination failure explains the binding without exposing the internal code', () => {
  const copy = matterFailureCopy(createI18n('zh-CN'), { failureCode: 'coordination_binding_invalid' });
  assert.equal(copy.reason, '任务协调会话绑定异常。');
  assert.equal(copy.displayedCode, undefined);
});
