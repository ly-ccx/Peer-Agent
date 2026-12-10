import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import { accountAdmissionMessage, agentFailurePresentation, isRetiredRecovery, stoppedReplyMessage } from './recoveryPresentation.ts';

test('an empty ACP reply or a refused tool is not an unavailable engine', () => {
  const zh = createI18n('zh-CN');
  const permission = agentFailurePresentation({
    cardId: 'permission', kind: 'agent_unavailable',
    content: '工具未获权限，这一轮被中断。已完成的步骤已保留，可以继续尝试。',
    meta: { errorCode: 'acp_permission_interrupted' },
  });
  const empty = agentFailurePresentation({
    cardId: 'empty', kind: 'agent_unavailable',
    content: '模型本轮未返回正文。已有进展已保留，可以继续尝试。',
    meta: { errorCode: 'acp_empty_reply' },
  });
  assert.equal(permission.messageKey, 'projectAgent.chat.acpPermissionInterrupted');
  assert.equal(empty.messageKey, 'projectAgent.chat.acpEmptyReply');
  assert.equal(permission.retryAllowed, true);
  assert.equal(empty.retryAllowed, true);
  for (const key of [permission.messageKey, empty.messageKey]) {
    assert.doesNotMatch(zh.t(key), /ACP 暂时不可用/);
    assert.doesNotMatch(zh.t(key), /empty_model_response/);
  }
});

test('only explicit host retirement folds interruption records', () => {
  const retired = { cardId: 'old', kind: 'agent_unavailable', content: 'old error', resolvedState: 'resolved' as const };
  assert.equal(isRetiredRecovery([retired]), true);
  assert.equal(isRetiredRecovery([]), false);
  assert.equal(isRetiredRecovery([{ ...retired, resolvedState: 'open' }]), false);
  assert.equal(isRetiredRecovery([{ ...retired, kind: 'approval' }]), false);
  assert.equal(isRetiredRecovery([{ ...retired, kind: 'agent_stopped' }]), false);
  assert.equal(isRetiredRecovery([retired, { ...retired, cardId: 'current', resolvedState: 'open' }]), false);
});

test('empty provider content and incompatible continuation have distinct user-facing reasons', () => {
  const card = { cardId: 'failure', kind: 'agent_unavailable', content: '代理暂时不可用：empty_model_response: no output' };
  assert.equal(agentFailurePresentation(card).messageKey, 'projectAgent.chat.recoveryEmptyResponse');
  assert.equal(agentFailurePresentation(card).retryAllowed, true);
  const nativeEmpty = { cardId: 'failure-native', kind: 'agent_unavailable', content: '代理暂时不可用：model_empty_response' };
  assert.equal(agentFailurePresentation(nativeEmpty).messageKey, 'projectAgent.chat.recoveryEmptyResponse');
  assert.equal(agentFailurePresentation(nativeEmpty).retryAllowed, true);
  const changed = { ...card, content: '代理暂时不可用：continuity_model_changed' };
  assert.equal(agentFailurePresentation(changed).messageKey, 'projectAgent.chat.recoveryModelChanged');
  assert.equal(agentFailurePresentation(changed).retryAllowed, false);
  assert.equal(agentFailurePresentation({ ...changed, resolvedState: 'resolved' }).messageKey, 'projectAgent.chat.recoveryEarlierReply');
});

test('folded history distinguishes actual recovery from a superseded reply', () => {
  const base = { cardId: 'old', kind: 'agent_unavailable', content: 'old failure', resolvedState: 'resolved' as const };
  const status = { phase: 'recovered' as const, turnKind: 'user' as const, activeSessionIds: [] };
  assert.equal(isRetiredRecovery([{ ...base, failureStatus: { ...status, phase: 'current' } }]), false);
  assert.equal(agentFailurePresentation({ ...base, failureStatus: status }).messageKey, 'projectAgent.chat.recoveryEnded');
  assert.equal(agentFailurePresentation({ ...base, failureStatus: { ...status, phase: 'superseded' } }).messageKey, 'projectAgent.chat.recoveryEarlierReply');
});

test('a known host effort rejection names the configuration problem without exposing arbitrary diagnostics', () => {
  const card = { cardId: 'failure', kind: 'agent_unavailable', content: '代理暂时不可用：所选模型不支持该推理强度' };
  assert.equal(agentFailurePresentation(card).messageKey, 'projectAgent.chat.recoveryReasoning');
  assert.equal(agentFailurePresentation({ ...card, recoveryAction: { canContinue: false } }).retryAllowed, false);
  assert.equal(agentFailurePresentation({ ...card, resolvedState: 'resolved' }).messageKey, 'projectAgent.chat.recoveryEarlierReply');
  assert.equal(agentFailurePresentation({ ...card, content: 'PRIVATE_DIAGNOSTIC 所选模型不支持该推理强度' }).messageKey, 'projectAgent.chat.unavailable');
});

test('stopped copy offers retry only with a ready host action', () => {
  const card = { cardId: 'card:agent_stopped:turn-1', kind: 'agent_stopped', content: '',
    actions: [{ id: 'retry', channel: 'project-agent:retry', payload: { turnId: 'turn-1' } }] };
  assert.equal(stoppedReplyMessage(card, true), 'projectAgent.chat.stoppedWithRetry');
  assert.equal(stoppedReplyMessage(card, false), 'projectAgent.chat.stoppedReply');
  assert.equal(stoppedReplyMessage({ ...card, resolvedState: 'resolved' }, true), 'projectAgent.chat.stoppedReply');
  assert.equal(stoppedReplyMessage({ ...card, actions: [] }, true), 'projectAgent.chat.stoppedReply');
});

test('rust mid-stream and transport failures stay recoverable instead of a generic unfinished reply', () => {
  const midstream = {
    cardId: 'failure', kind: 'agent_unavailable',
    content: '代理暂时不可用：model_timeout [failure_phase=MidStream, http_status=200, attempts_used=2]',
  };
  assert.equal(agentFailurePresentation(midstream).messageKey, 'projectAgent.chat.recoveryExhausted');
  assert.equal(agentFailurePresentation(midstream).retryAllowed, true);
  const headers = { ...midstream, content: '代理暂时不可用：model_timeout [failure_phase=Headers, http_status=200, attempts_used=2]' };
  assert.equal(agentFailurePresentation(headers).messageKey, 'projectAgent.chat.recoveryExhausted');
  const transport = { ...midstream, content: '代理暂时不可用：model_transport_failed [failure_phase=Connect, attempts_used=2]' };
  assert.equal(agentFailurePresentation(transport).messageKey, 'projectAgent.chat.recoveryExhausted');
  assert.equal(agentFailurePresentation(transport).retryAllowed, true);
});

test('admission blockers expose only known reason-specific copy and use factual retry actions', () => {
  const card = { cardId: 'held', kind: 'agent_unavailable', content: 'private diagnostic',
    refs: { errorCode: 'config_lock_busy' } };
  assert.equal(agentFailurePresentation(card).messageKey, 'projectAgent.delivery.configLockBusy');
  assert.equal(agentFailurePresentation(card).retryAllowed, false);
  assert.equal(accountAdmissionMessage('account_db_busy'), 'projectAgent.delivery.accountDbBusy');
  assert.equal(accountAdmissionMessage('account_version_changed'), 'projectAgent.delivery.accountVersionChanged');
  assert.equal(accountAdmissionMessage('private diagnostic'), undefined);
});

test('a circuit-wrapped HTTP 400 and structured meta stay an invalid request', () => {
  const wrapped = {
    cardId: 'wrapped', kind: 'agent_unavailable',
    content: '代理连续失败，已暂停自动推进。十分钟后再试，也可以现在手动重试。（HTTP 400 (model_http_rejected) [failure_phase=Terminal, http_status=400, provider_code=invalid_request_error, attempts_used=1]）',
  };
  assert.equal(agentFailurePresentation(wrapped).messageKey, 'projectAgent.chat.recoveryInvalidRequest');
  const plain = { cardId: 'plain', kind: 'agent_unavailable', content: '代理暂时不可用：HTTP 400 (model_http_rejected) [failure_phase=Terminal, http_status=400, provider_code=invalid_request_error, attempts_used=1]' };
  assert.equal(agentFailurePresentation(plain).messageKey, 'projectAgent.chat.recoveryInvalidRequest');
  const fromMeta = {
    cardId: 'meta', kind: 'agent_unavailable', content: '主机器人本次回复未完成',
    meta: { errorCode: 'model_http_rejected', httpStatus: 400, providerCode: 'invalid_request_error', providerParam: 'reasoning_effort', httpDetail: 'chat_tools_reasoning_unsupported' },
  };
  assert.equal(agentFailurePresentation(fromMeta).messageKey, 'projectAgent.chat.recoveryInvalidRequest');
});
