import assert from 'node:assert/strict';
import test from 'node:test';
import { readAcpDenialDiagnostic, projectAgentFailureKind, classifyProjectAgentFailure } from './project-agent-failure.ts';

test('classifies host exhaustion codes and legacy cards without matching provider error bodies', () => {
  for (const reason of ['agent_tool_budget_exhausted', 'agent_loop_exhausted: limit',
    '代理暂时不可用：agent_tool_budget_exhausted: 本轮工具调用额度已用完']) {
    assert.equal(projectAgentFailureKind(reason), 'budget_exhausted');
  }
  for (const reason of [null, '', 'agent_tool_budget_exhausted_other',
    '代理暂时不可用：HTTP 400: {"message":"agent_tool_budget_exhausted"}']) {
    assert.equal(projectAgentFailureKind(reason), 'unavailable');
  }
});

test('classifies recoverable host diagnostics and keeps terminal gates closed', () => {
  for (const [reason, kind, retryable] of [
    ['connect timeout after 20000ms (ConnectTimeoutError)', 'response_headers_timeout', true],
    ['provider_stream_idle_timeout: no data', 'stream_interrupted', true],
    ['HTTP 503: service unavailable', 'provider_transient', true],
    ['HTTP 429: slow down', 'rate_limited', true],
    ['fetch failed', 'network', true],
    ['UND_ERR_SOCKET', 'network', true],
    ['net::ERR_PROXY_CONNECTION_FAILED', 'network', true],
    ['ERR_NETWORK_CHANGED net::ERR_NETWORK_CHANGED', 'network', true],
    ['DEPTH_ZERO_SELF_SIGNED_CERT', 'configuration', false],
    ['HTTP 401: login', 'authentication', false],
    ['HTTP 400: {"message":"execution_outcome_unknown"}', 'invalid_request', false],
    ['execution_outcome_unknown', 'execution_outcome_unknown', false],
    ['permission_revoked', 'permission', false],
    ['work_budget_limited', 'budget_exhausted', false],
    ['work_execution_stopped', 'cancelled', false],
    ['ERR_CERT_AUTHORITY_INVALID', 'configuration', false],
    ['unknown error', 'fatal', false],
  ] as const) assert.deepEqual(classifyProjectAgentFailure(reason), { kind, retryable });
});

test('classifies Rust model diagnostics, including bracketed failure phases', () => {
  const midstream = '代理暂时不可用：model_timeout [failure_phase=MidStream, http_status=200, attempts_used=2]';
  assert.deepEqual(classifyProjectAgentFailure(midstream), { kind: 'stream_interrupted', retryable: true });
  assert.deepEqual(classifyProjectAgentFailure('Assistant temporarily unavailable: model_timeout [failure_phase=MidStream, http_status=200, attempts_used=2]'),
    { kind: 'stream_interrupted', retryable: true });
  for (const phase of ['Headers', 'Connect', 'FirstByte']) {
    assert.deepEqual(classifyProjectAgentFailure(`model_timeout [failure_phase=${phase}, http_status=200, attempts_used=2]`),
      { kind: 'response_headers_timeout', retryable: true });
  }
  assert.deepEqual(classifyProjectAgentFailure('model_timeout'), { kind: 'response_headers_timeout', retryable: true });
  assert.deepEqual(classifyProjectAgentFailure('model_timeout: stalled before headers'), { kind: 'response_headers_timeout', retryable: true });
  assert.deepEqual(classifyProjectAgentFailure('model_stream_interrupted [failure_phase=MidStream, http_status=200]'),
    { kind: 'stream_interrupted', retryable: true });
  assert.deepEqual(classifyProjectAgentFailure('model_transport_failed [failure_phase=Connect, attempts_used=2]'),
    { kind: 'network', retryable: true });
  assert.deepEqual(classifyProjectAgentFailure('model_auth_rejected [failure_phase=Headers, http_status=401, attempts_used=1]'),
    { kind: 'authentication', retryable: false });
  assert.deepEqual(classifyProjectAgentFailure('model_request_invalid [failure_phase=Connect]'),
    { kind: 'invalid_request', retryable: false });
  assert.deepEqual(classifyProjectAgentFailure('gemini_rate_limited [failure_phase=Terminal, http_status=429]'),
    { kind: 'rate_limited', retryable: true });
  assert.deepEqual(classifyProjectAgentFailure('model_timeout_not_a_code'), { kind: 'fatal', retryable: false });
  assert.deepEqual(classifyProjectAgentFailure('not_model_timeout'), { kind: 'fatal', retryable: false });
});

test('typed host metadata takes precedence without making terminal failures retryable', () => {
  assert.deepEqual(classifyProjectAgentFailure('opaque provider body', { kind: 'network', retryable: true }), { kind: 'network', retryable: true });
  assert.deepEqual(classifyProjectAgentFailure('fetch failed', { kind: 'permission', retryable: true }), { kind: 'permission', retryable: false });
  assert.deepEqual(classifyProjectAgentFailure('fetch failed', { kind: 'network', retryable: false }), { kind: 'network', retryable: false });
  assert.deepEqual(classifyProjectAgentFailure('fetch failed', { kind: 'invented', retryable: true }), { kind: 'network', retryable: true });
});

test('classifies a bare 400 and a circuit-wrapped 400 as invalid_request', () => {
  const bare = '代理暂时不可用：HTTP 400 (model_http_rejected) [failure_phase=Terminal, http_status=400, provider_code=invalid_request_error, attempts_used=1]';
  const wrapped = '代理连续失败，已暂停自动推进。十分钟后再试，也可以现在手动重试。（HTTP 400 (model_http_rejected) [failure_phase=Terminal, http_status=400, provider_code=invalid_request_error, attempts_used=1]）';
  assert.deepEqual(classifyProjectAgentFailure(bare), { kind: 'invalid_request', retryable: false });
  assert.deepEqual(classifyProjectAgentFailure(wrapped), { kind: 'invalid_request', retryable: false });
  const wrappedServer = '代理连续失败，已暂停自动推进。十分钟后再试，也可以现在手动重试。（HTTP 503 (model_http_rejected) [failure_phase=Terminal, http_status=503, provider_code=server_error, attempts_used=1]）';
  assert.deepEqual(classifyProjectAgentFailure(wrappedServer), { kind: 'provider_transient', retryable: true });
  assert.deepEqual(classifyProjectAgentFailure('opaque card', undefined, {
    errorCode: 'model_http_rejected', httpStatus: 400, providerCode: 'invalid_request_error', providerParam: 'reasoning_effort', httpDetail: 'chat_tools_reasoning_unsupported',
  }), { kind: 'invalid_request', retryable: false });
  assert.deepEqual(classifyProjectAgentFailure('opaque card', undefined, {
    errorCode: 'model_request_invalid', httpStatus: 400,
  }), { kind: 'invalid_request', retryable: false });
  assert.deepEqual(classifyProjectAgentFailure('代理暂时不可用：model_auth_rejected', undefined, {
    errorCode: 'model_auth_rejected', httpStatus: 401, providerCode: 'invalid_api_key',
  }), { kind: 'authentication', retryable: false });
  assert.deepEqual(classifyProjectAgentFailure('HTTP 429: slow down', undefined, {
    httpStatus: 429, providerCode: 'insufficient_quota',
  }), { kind: 'rate_limited', retryable: true });
});

test('classifies structured external engine error codes accurately from facts and diagnostics', () => {
  const cases = [
    ['codex_unauthorized', 'authentication', false],
    ['claude_unauthorized', 'authentication', false],
    ['runtime_acp_auth_required', 'authentication', false],
    ['codex_usage_limit', 'budget_exhausted', false],
    ['claude_usage_limit', 'budget_exhausted', false],
    ['codex_rate_limit', 'rate_limited', true],
    ['claude_rate_limit', 'rate_limited', true],
    ['runtime_turn_timeout', 'response_headers_timeout', true],
    ['runtime_protocol_timeout', 'response_headers_timeout', true],
    ['runtime_acp_transport_unavailable', 'network', true],
    ['runtime_disconnected', 'network', true],
    ['runtime_model_unavailable', 'configuration', false],
    ['frozen_runtime_unavailable', 'configuration', false],
    ['runtime_attempt_effect_unknown', 'execution_outcome_unknown', false],
  ] as const;
  for (const [errorCode, kind, retryable] of cases) {
    assert.deepEqual(
      classifyProjectAgentFailure('主机器人本次回复未完成', undefined, { errorCode }),
      { kind, retryable },
      `facts:${errorCode}`,
    );
    assert.deepEqual(
      classifyProjectAgentFailure(`代理暂时不可用：${errorCode}`),
      { kind, retryable },
      `reason:${errorCode}`,
    );
  }
});

test('denial summaries retain safe task paths and omit actual credentials', () => {
  const summary = (deniedTargetSummary: string) =>
    readAcpDenialDiagnostic({ deniedTargetSummary, deniedTargetCategory: 'workspace_file' })?.deniedTargetSummary;
  const path = 'apps/desktop/task-workspace-panel-view.tsx';
  assert.equal(summary(path), path);
  assert.equal(summary('path/sk-proj-a1b2c3d4e5f6g7h8'), undefined);
});
