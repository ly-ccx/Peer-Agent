import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { join, dirname } from 'node:path';
import { randomUUID } from 'node:crypto';
import { setTimeout as delay } from 'node:timers/promises';
import { trace, applyTool, args, command, engine, flag, isWorker, record, replyFor, reportBody, runMatterControl, send, toolRequest } from './fixture-io.mjs';

function expired(id) {
  const file = join(dirname(trace), 'expired-session');
  return id && (id.endsWith('dead') || (existsSync(file) && readFileSync(file, 'utf8') === id));
}

const versions = { acp: 'gate-acp v2.4.5', 'acp-text': 'gate-acp v2.4.5', codex: 'codex-cli 0.175.0', claude: '2.1.335 (Claude Code)' };
const names = { acp: 'gate-acp-model', 'acp-text': 'gate-acp-model', codex: 'gate-codex-model', claude: 'gate-claude-model' };
const model = names[engine];
const levels = ['low', 'high'];
if (args[0] === '--version') {
  console.log(versions[engine]);
  process.exit(0);
}

if (args[1] === 'generate-json-schema') {
  const dir = join(flag('--out'), 'v2');
  mkdirSync(dir, { recursive: true });
  const thread = ['model', 'sandbox', 'approvalPolicy', 'approvalsReviewer', 'cwd'];
  const turn = ['threadId', 'input', 'model', 'effort'];
  const approval = ['itemId', 'threadId', 'turnId'];
  for (const [name, fields] of Object.entries({
    ThreadStartParams: thread, ThreadResumeParams: ['threadId', ...thread],
    TurnStartParams: turn, TurnInterruptParams: ['threadId', 'turnId'],
    CommandExecutionRequestApprovalParams: approval, FileChangeRequestApprovalParams: approval,
  })) {
    const schema = { properties: Object.fromEntries(fields.map(field => [field, {}])) };
    if (name === 'TurnStartParams') schema.definitions = { UserInput: {
      oneOf: [{ properties: { type: { enum: ['text'] } } }, { properties: { type: { enum: ['localImage'] } } }],
    } };
    writeFileSync(join(name.includes('RequestApprovalParams') ? flag('--out') : dir, name + '.json'), JSON.stringify(schema));
  }
  process.exit(0);
}

const input = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const next = async () => {
  const { value, done } = await input.next();
  return done ? null : JSON.parse(value);
};
const rpc = (frame, result = {}) => send({ jsonrpc: '2.0', id: frame.id, result });
const error = (frame, code, message) => send({ jsonrpc: '2.0', id: frame.id, error: { code, message } });

async function acp() {
  let session;
  let port;
  let level = 'low';
  const catalog = () => ({ sessionId: session, configOptions: [
    { id: 'model', type: 'select', category: 'model', currentValue: model, options: [{ value: model }] },
    { id: 'effort', type: 'select', category: 'thought_level', currentValue: level, options: levels.map(value => ({ value })) },
  ] });
  const update = (sessionUpdate, fields) =>
    send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: session, update: { sessionUpdate, ...fields } } });
  const textDelta = text => update('agent_message_chunk', { content: { type: 'text', text } });
  let active;
  for (let frame; (frame = await next());) {
    const p = frame.params ?? {};
    switch (frame.method) {
      case 'initialize':
        rpc(frame, { protocolVersion: 1, agentInfo: { name: 'gate', version: '2.4.5' }, agentCapabilities: {
          loadSession: true, promptCapabilities: { image: engine !== 'acp-text' }, mcpCapabilities: { http: true },
        } });
        break;
      case 'session/load':
      case 'session/resume':
        record({ resume: p.sessionId });
        if (expired(p.sessionId)) {
          error(frame, -32002, 'Session not found');
          break;
        }
        session = p.sessionId;
        port = p.mcpServers?.[0];
        rpc(frame, catalog());
        break;
      case 'session/new':
        session = randomUUID();
        port = p.mcpServers?.[0];
        rpc(frame, catalog());
        break;
      case 'session/set_config_option':
        assert.ok(p.configId === 'model' || p.configId === 'effort');
        if (p.configId === 'model') assert.equal(p.value, model);
        else { assert.ok(levels.includes(p.value)); level = p.value; }
        rpc(frame, catalog());
        break;
      case 'session/close':
        rpc(frame);
        break;
      case 'session/cancel':
        if (active) rpc(active, { stopReason: 'cancelled' });
        active = undefined;
        break;
      case 'session/prompt': {
        assert.equal(p.sessionId, session);
        const text = p.prompt.find(block => block.type === 'text').text;
        const images = p.prompt.filter(block => block.type === 'image').map(block => Buffer.from(block.data, 'base64'));
        record({ command: command(text), session, level, worker: isWorker(), receipt: text.startsWith('Write a concise final receipt') });
        update('agent_thought_chunk', { content: { type: 'text', text: 'Inspecting the fixture input.' } });
        update('usage_update', { used: 10, size: 1000 });
        if (command(text) === 'stop' || (isWorker() && text.includes('GATE_CRASH_WORKER'))) {
          active = frame;
          if (isWorker()) record({ held: true });
          textDelta('Gate stream is active');
          break;
        }
        const worker = isWorker();
        const request = worker ? toolRequest('[gate:tool-edit] ' + join(process.cwd(), 'report.md')) : toolRequest(text);
        if (worker) request.input.content = reportBody;
        let result;
        if (request) {
          const { kind, path, toolId, input: rawInput } = request;
          const tool = {
            toolCallId: toolId, title: kind === 'shell' ? 'Run pwd' : kind + ' ' + path,
            kind: kind === 'shell' ? 'execute' : kind, status: 'pending',
            ...(kind === 'shell' ? {} : { locations: [{ path }] }),
            ...(kind === 'edit' ? { content: [{ type: 'diff', path, newText: rawInput.content }] } : {}),
            rawInput,
          };
          update('tool_call', tool);
          send({ jsonrpc: '2.0', id: toolId, method: 'session/request_permission', params: {
            sessionId: session, toolCall: tool, options: [
              { optionId: 'allow', kind: 'allow_once' }, { optionId: 'deny', kind: 'reject_once' },
            ],
          } });
          const outcome = await next();
          assert.equal(outcome.id, toolId);
          const allowed = outcome.result?.outcome?.optionId === 'allow';
          result = applyTool(request, allowed);
          record({ permission: kind, allowed });
          await delay(25);
          update('tool_call_update', { toolCallId: toolId, status: allowed ? 'completed' : 'failed',
            content: [{ type: 'content', content: { type: 'text', text: result } }] });
          if (worker) {
            assert.equal(allowed, true, 'The worker must receive an actual edit grant');
            for (const argv of [['add', '--', 'report.md'], ['-c', 'commit.gpgsign=false', 'commit', '-m', 'Fixture report']]) {
              execFileSync('/usr/bin/git', argv, { stdio: 'pipe' });
            }
            record({ report: path, cwd: process.cwd() });
            result = await runMatterControl(port?.url, port?.headers?.[0].value, text);
          }
        } else {
          result = text.startsWith('Write a concise final receipt')
            ? JSON.stringify({reply:'Gate Worker report received.'})
            : await runMatterControl(port?.url, port?.headers?.[0].value, text) ?? replyFor(text, images);
        }
        textDelta(result);
        await delay(40);
        rpc(frame, { stopReason: 'end_turn', _meta: { usage: { inputTokens: 11, outputTokens: 3, providerRequestCount: 1 } } });
        break;
      }
      default:
        error(frame, -32601, 'Unexpected ACP protocol method');
    }
  }
}

async function codex() {
  let session;
  const turnId = 'gate-native-turn';
  const event = (method, params) => send({ method, params: { threadId: session, turnId, ...params } });
  for (let frame; (frame = await next());) {
    const p = frame.params ?? {};
    switch (frame.method) {
      case 'initialize':
        rpc(frame, { userAgent: 'gate/1' });
        break;
      case 'initialized':
        break;
      case 'model/list':
        rpc(frame, { data: [{
          model, hidden: false, displayName: model, inputModalities: ['text', 'image'],
          supportedReasoningEfforts: levels.map(reasoningEffort => ({ reasoningEffort })),
          defaultReasoningEffort: 'low',
        }], nextCursor: null });
        break;
      case 'thread/resume':
        record({ resume: p.threadId });
        if (expired(p.threadId)) {
          error(frame, -32600, 'no rollout found for thread id ' + p.threadId);
          break;
        }
        session = p.threadId;
        // The open acknowledgement echoes the sandbox and approval policy from Core.
        // eslint-disable-next-line no-fallthrough
      case 'thread/start':
        session ??= randomUUID();
        rpc(frame, { thread: { id: session }, model, cwd: p.cwd, approvalPolicy: p.approvalPolicy,
          approvalsReviewer: p.approvalsReviewer, sandbox: { type: p.sandbox === 'workspace-write' ? 'workspaceWrite' : 'readOnly' } });
        break;
      case 'turn/interrupt':
        rpc(frame);
        event('turn/completed', { turn: { id: turnId, status: 'interrupted' } });
        break;
      case 'turn/start': {
        const text = p.input.find(value => value.type === 'text').text;
        const images = p.input.filter(value => value.type === 'localImage').map(value => readFileSync(value.path));
        record({ command: command(text), session, model: p.model, level: p.effort });
        rpc(frame, { turn: { id: turnId } });
        if (command(text) === 'unauthorized') {
          event('turn/completed', { turn: { id: turnId, status: 'failed',
            error: { message: 'HTTP 401', codexErrorInfo: { httpConnectionFailed: { httpStatusCode: 401 } } } } });
          process.exit(0);
        }
        event('item/reasoning/summaryTextDelta', { itemId: 'reason', summaryIndex: 0, delta: 'Gate thought' });
        event('thread/tokenUsage/updated', { tokenUsage: { last: { inputTokens: 4, outputTokens: 3, totalTokens: 7 },
          total: { inputTokens: 4, outputTokens: 3, totalTokens: 7 }, modelContextWindow: 1000 } });
        if (command(text) === 'stop') {
          event('item/agentMessage/delta', { itemId: 'reply', delta: 'Gate stream is active' });
          break;
        }
        const request = toolRequest(text);
        let reply;
        if (request) {
          const shell = request.kind === 'shell';
          const id = request.toolId;
          const item = shell ? { id, type: 'commandExecution', command: request.commandLine, cwd: process.cwd() }
            : { id, type: 'fileChange', changes: [{ path: request.path, kind: { type: 'add' }, diff: '+' + request.input.content }] };
          event('item/started', { item });
          send({ id: 130, method: `item/${item.type}/requestApproval`, params: {
            threadId: session, turnId, itemId: id, startedAtMs: 1,
            ...(shell ? { command: item.command, cwd: item.cwd } : {}),
          } });
          const decision = await next();
          assert.equal(decision.id, 130);
          const allowed = decision.result.decision === 'accept';
          reply = applyTool(request, allowed);
          record({ permission: request.kind, allowed });
          await delay(30);
          event('item/completed', { item: { ...item, status: allowed ? 'completed' : 'declined', aggregatedOutput: reply } });
        } else {
          const raw = args.find(arg => arg.startsWith('mcp_servers.peer_control.url='));
          const url = raw && JSON.parse(raw.split('=').slice(1).join('='));
          reply = await runMatterControl(url, 'Bearer ' + process.env.PEER_CONTROL_MCP_TOKEN, text) ?? replyFor(text, images);
        }
        event('item/agentMessage/delta', { itemId: 'reply', delta: reply });
        await delay(40);
        event('item/completed', { item: { id: 'reply', type: 'agentMessage', text: reply } });
        event('turn/completed', { turn: { id: turnId, status: 'completed' } });
        break;
      }
      default:
        if (frame.id != null) error(frame, -32601, 'Unexpected Codex protocol method');
    }
  }
}

async function claude() {
  const resume = flag('--resume');
  const session = resume ?? flag('--session-id');
  const event = (type, fields) => send({ type, session_id: session, ...fields });
  const init = await next();
  assert.equal(init.request.subtype, 'initialize');
  event('control_response', { response: { request_id: init.request_id, subtype: 'success',
    response: { models: [{ value: model, supportsVision: true, supportedEffortLevels: levels }] } } });
  const frame = await next();
  if (!frame) return;
  if (expired(resume)) {
    record({ resume });
    event('result', { subtype: 'error_during_execution', is_error: true, errors: ['No conversation found'] });
    return;
  }
  const blocks = frame.message.content;
  const text = Array.isArray(blocks) ? blocks.find(value => value.type === 'text').text : blocks;
  const images = Array.isArray(blocks) ? blocks.filter(value => value.type === 'image').map(value => Buffer.from(value.source.data, 'base64')) : [];
  record({ command: command(text), session, resume, model: flag('--model'), level: flag('--effort') });
  event('system', { subtype: 'init', model });
  event('stream_event', { event: { type: 'message_start', message: { id: 'msg-gate' } } });
  event('stream_event', { event: { type: 'content_block_delta', index: 0, delta: { type: 'thinking_delta', thinking: 'Gate thought' } } });
  const verifying = text.includes('independent read-only Verification Reviewer');
  if (verifying) {
    record({ verifier: true, hang: text.includes('GATE_VERIFIER_HANG') });
    if (text.includes('GATE_VERIFIER_HANG')) {
      await next();
      return;
    }
  }
  if (command(text) === 'unauthorized') {
    event('result', { subtype: 'error_during_execution', is_error: true, errors: ['HTTP 401 Unauthorized'] });
    process.exit(0);
    return;
  }
  const request = verifying ? toolRequest('[gate:tool-read] ' + join(process.cwd(), 'report.md')) : toolRequest(text);
  let result;
  if (request) {
    const name = { read: 'Read', edit: 'Write', shell: 'Bash', glob: 'Glob', grep: 'Grep', ls: 'LS' }[request.kind];
    const input = request.kind === 'read' ? { file_path: request.path } : request.input;
    const tool = { type: 'tool_use', name, id: request.toolId, input };
    event('assistant', { message: { id: 'tool-message', content: [tool] } });
    const settings = JSON.parse(readFileSync(flag('--settings'), 'utf8'));
    const hook = settings.hooks.PreToolUse[0].hooks[0];
    const hookResult = execFileSync('/bin/sh', ['-c', hook.command], {
      input: JSON.stringify({ hook_event_name: 'PreToolUse', session_id: session, cwd: process.cwd(),
        tool_use_id: tool.id, tool_name: name, tool_input: tool.input }),
      timeout: 30_000,
    });
    const allowed = JSON.parse(hookResult).hookSpecificOutput.permissionDecision === 'allow';
    result = applyTool(request, allowed);
    record({ permission: request.kind, allowed });
    await delay(25);
    event('user', { message: { content: [{ type: 'tool_result', tool_use_id: tool.id, is_error: !allowed, content: result }] } });
    if (verifying) {
      const passed = allowed && result === reportBody.trim();
      const refs = JSON.parse(text.match(/Known Worker Evidence Refs: (\[[^\n]*\])/)[1]);
      assert.ok(passed, 'The independent verifier must read the complete worktree report');
      result = JSON.stringify({ passed, failedCriteria: [], missingEvidence: [],
        risks: [], evidenceRefs: passed ? (refs.length ? refs.slice(0, 1) : ['tool-result://' + tool.id]) : [],
        summary: passed ? 'Observed worktree report in independent verifier.' : 'Could not read the worktree report.' });
    }
  } else {
    const control = flag('--mcp-config');
    const url = control && JSON.parse(control).mcpServers.peer_control.url;
    result = await runMatterControl(url, 'Bearer ' + process.env.PEER_CONTROL_MCP_TOKEN, text) ?? replyFor(text, images);
  }
  event('stream_event', { event: { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: result } } });
  event('assistant', { message: { id: 'msg-gate', content: [{ type: 'text', text: result }] } });
  await delay(40);
  event('result', { subtype: 'success', is_error: false, result, uuid: randomUUID(),
    usage: { input_tokens: 7, output_tokens: 3, cache_read_input_tokens: 2 }, total_cost_usd: 0.001 });
  await next();
}

assert.ok(Object.hasOwn(versions, engine));
assert.ok(!Object.keys(process.env).some(key => /API_KEY/.test(key)), 'Fixture was given provider credentials');
try {
  if (engine === 'codex') await codex();
  else if (engine === 'claude') await claude();
  else await acp();
} catch (error) {
  record({ fixtureError: error.message.split('\n')[0] });
  throw error;
}
