import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import { acpDenialCardDetail, accountAdmissionMessage, agentFailureDetail, agentFailurePresentation, isRetiredRecovery, stoppedReplyMessage } from './recoveryPresentation.ts';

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

test('external engine failure codes map to clear bilingual copy without generic fallback or raw codes', () => {
  const zh = createI18n('zh-CN');
  const en = createI18n('en-US');
  const cases = [
    ['codex_unauthorized', 'projectAgent.chat.runtimeAuthRequired', true],
    ['claude_unauthorized', 'projectAgent.chat.runtimeAuthRequired', true],
    ['runtime_acp_auth_required', 'projectAgent.chat.runtimeAuthRequired', true],
    ['codex_usage_limit', 'projectAgent.chat.runtimeUsageLimit', false],
    ['claude_usage_limit', 'projectAgent.chat.runtimeUsageLimit', false],
    ['codex_rate_limit', 'projectAgent.chat.runtimeRateLimited', true],
    ['claude_rate_limit', 'projectAgent.chat.runtimeRateLimited', true],
    ['runtime_turn_timeout', 'projectAgent.chat.runtimeTurnTimeout', true],
    ['runtime_protocol_timeout', 'projectAgent.chat.runtimeTurnTimeout', true],
    ['runtime_acp_transport_unavailable', 'projectAgent.chat.runtimeTransportUnavailable', true],
    ['runtime_disconnected', 'projectAgent.chat.runtimeTransportUnavailable', true],
    ['runtime_model_unavailable', 'projectAgent.chat.runtimeModelUnavailable', true],
    ['frozen_runtime_unavailable', 'projectAgent.chat.runtimeModelUnavailable', true],
    ['runtime_attempt_effect_unknown', 'projectAgent.chat.recoveryUnknownOutcome', false],
    ['acp_turn_incomplete', 'projectAgent.chat.acpTurnIncomplete', true],
    ['codex_turn_failed', 'projectAgent.chat.codexTurnFailed', true],
    ['claude_turn_failed', 'projectAgent.chat.claudeTurnFailed', true],
    ['runtime_acp_session_missing', 'projectAgent.chat.runtimeSessionMissing', true],
    ['runtime_authority_changed', 'projectAgent.chat.runtimeAuthorityChanged', true],
  ] as const;
  for (const [errorCode, expectedKey, retryAllowed] of cases) {
    const presentation = agentFailurePresentation({
      cardId: `card-${errorCode}`,
      kind: 'agent_unavailable',
      content: `代理暂时不可用：${errorCode}`,
      meta: { errorCode },
    });
    assert.equal(presentation.messageKey, expectedKey, errorCode);
    assert.equal(presentation.retryAllowed, retryAllowed, errorCode);
    assert.notEqual(zh.t(presentation.messageKey), zh.t('projectAgent.chat.unavailable'), errorCode);
    assert.notEqual(en.t(presentation.messageKey), en.t('projectAgent.chat.unavailable'), errorCode);
    assert.doesNotMatch(zh.t(presentation.messageKey), /\b[a-z]+_[a-z_]+\b/, errorCode);
    assert.doesNotMatch(en.t(presentation.messageKey), /\b[a-z]+_[a-z_]+\b/, errorCode);
  }
});

test('agentFailureDetail suppresses raw error codes and duplicates while keeping sanitized detail', () => {
  const title = '外部引擎尚未完成登录或凭据已失效，请重新登录并检查引擎凭据后再试。';
  assert.equal(agentFailureDetail({ content: '代理暂时不可用：codex_unauthorized' }, title), null);
  assert.equal(agentFailureDetail({ content: 'INPUT_EXECUTION_FAILED' }, title), null);
  assert.equal(agentFailureDetail({ content: 'HTTP 401 (model_auth_rejected) [failure_phase=Headers]' }, title), null);
  assert.equal(agentFailureDetail({ content: 'execution_outcome_unknown: fixture result not recorded' }, title), null);
  assert.equal(agentFailureDetail({ content: title }, title), null);
  assert.equal(agentFailureDetail({ content: '主机器人本次回复未完成' }, title), null);
  const path = '无法读取 apps/desktop/task-workspace-panel-view.tsx';
  assert.equal(agentFailureDetail({ content: path }, title), path);
  assert.equal(agentFailureDetail({ content: 'Bearer sk-1234567890abcdef' }, title), null);
  assert.equal(
    agentFailureDetail({ content: '请先在终端运行登录命令，再回到这里重试。' }, title),
    '请先在终端运行登录命令，再回到这里重试。',
  );
});

test('managed worktree denials are localized from host facts with an actionable detail', () => {
  const card = {
    cardId: 'managed-worktree-denial', kind: 'agent_unavailable', content: 'permission denied: /private/fixture',
    meta: { errorCode: 'acp_permission_interrupted', diagnostic: {
      denialReasonCode: 'managed_worktree_write_denied', deniedTool: 'file_edit', upstreamRpcCode: -32042,
    } },
  } as const;
  const result = agentFailurePresentation(card);
  assert.equal(result.messageKey, 'projectAgent.chat.acpManagedWorktreeDenied');
  assert.equal(result.detailKey, 'projectAgent.chat.acpManagedWorktreeDetail');
  assert.equal(agentFailureDetail(card, createI18n('zh-CN').t(result.messageKey)), null);
  for (const [locale, title, guidance] of [
    ['zh-CN', /受管工作树/, /通过任务书与其执行者继续协作/],
    ['en-US', /managed worktree/, /through the task brief and its worker/],
  ] as const) {
    const i18n = createI18n(locale);
    assert.match(i18n.t(result.messageKey), title);
    assert.match(i18n.t(result.detailKey), guidance);
  }
  assert.equal(agentFailureDetail({ content: '代理暂时无法处理这条消息，请重试。' }, '主机器人本次回复未完成。'), null);
});

test('all ACP denial codes have distinct localized reasons and display the safe tool', () => {
  const denials = [
    ['protected_payload_denied', /高置信凭据/, /appears to contain a credential/],
    ['protected_tool_target_denied', /受保护的位置/, /target is protected/],
    ['protected_command_denied', /命令触发/, /command was blocked/],
    ['managed_worktree_write_denied', /任务书/, /task brief/],
    ['read_only_tool_denied', /只读/, /read.only/i],
    ['runtime_policy_denied', /运行时策略/, /runtime policy/],
    ['approval_denied', /未获批准/, /Approval was denied/],
  ] as const;
  for (const [denialReasonCode, zh, en] of denials) {
    const diagnostic = { denialReasonCode, deniedToolName: 'write_file', deniedTargetCategory: 'workspace_file',
      deniedTargetSummary: 'docs/guide.md' } as const;
    for (const [locale, reason] of [['zh-CN', zh], ['en-US', en]] as const) {
      const detail = acpDenialCardDetail(diagnostic, createI18n(locale));
      assert.match(detail, reason);
      assert.match(detail, /write_file/);
      assert.match(detail, /docs\/guide\.md/);
      assert.ok(!detail.includes(denialReasonCode));
    }
  }
});
