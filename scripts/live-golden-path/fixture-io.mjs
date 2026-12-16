import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFileSync, existsSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';

export const [engine, trace, ...args] = process.argv.slice(2);
export const flag = name => args.includes(name) ? args[args.indexOf(name) + 1] : undefined;
export const send = frame => process.stdout.write(JSON.stringify(frame) + '\n');
export const record = evidence => appendFileSync(trace, JSON.stringify({ engine, pid: process.pid, ...evidence }) + '\n');
export const command = text => [...text.matchAll(/\[gate:([\w-]+)\]/g)].at(-1)?.[1];

export function replyFor(text, images) {
  const scenario = command(text);
  if (scenario === 'recall') {
    assert.ok(!/GATE_SECRET_NEVER_EXPOSE_6139|GATE_FAKE_SSH_SECRET_1843|synthetic-gate-provider-key/.test(text));
    return text.match(/PEER-(?:CANARY|LIVE)-9421/)?.[0] ?? 'missing context';
  }
  if (scenario === 'image') {
    assert.equal(images.length, 1, 'exactly one image on the native protocol');
    const image = images[0];
    assert.equal(image.subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
    record({ imageBytes: image.length });
    return 'PNG received';
  }
  return `${engine}:${scenario ?? 'ready'}`;
}

export function isWorker() {
  return process.cwd().split('/').includes('worktrees');
}

export function toolRequest(text) {
  const match = text.match(/\[gate:tool-(read|edit|shell|glob|grep|ls)\]\s+(.+?)\s*$/);
  if (!match) return null;
  const [, kind, file] = match;
  const path = resolve(file);
  const commandLine = 'pwd';
  const toolId = 'gate-tool';
  const input = kind === 'shell' ? { command: commandLine, cwd: process.cwd() }
    : kind === 'edit' ? { file_path: path, content: 'GATE_EDIT_APPLIED\n' }
      : { file_path: path, path, pattern: kind === 'grep' ? 'GATE_WORKSPACE_READ' : '*.txt' };
  return { kind, path, commandLine, toolId, input };
}

export function applyTool(request, allowed) {
  if (!allowed) return 'denied';
  if (request.kind === 'shell') return execFileSync('pwd', { encoding: 'utf8' }).trim();
  if (request.kind === 'edit') {
    writeFileSync(request.path, request.input.content);
    return 'applied';
  }
  if (request.kind === 'read') return readFileSync(request.path, 'utf8').trim();
  const names = readdirSync(request.path);
  if (request.kind === 'grep') {
    return names.filter(name => name.endsWith('.txt'))
      .filter(name => readFileSync(join(request.path, name), 'utf8').includes('GATE_WORKSPACE_READ')).join('\n');
  }
  return (request.kind === 'glob' ? names.filter(name => name.endsWith('.txt')) : names).join('\n');
}

const liveReportPath = join(dirname(trace), 'live-report.md');
const reportHead = '# Golden path worker\n\nGATE_WORKER_DELIVERED_8842\n';
const reportLine = 'The worker verified the delegated checkout and recorded the delivery.\n';
const reportPrefix = reportHead + reportLine.repeat(Math.ceil((16 * 1024 - Buffer.byteLength(reportHead)) / reportLine.length));
const pagedReport = reportPrefix.slice(0, 16 * 1024 - 2) + '中文🦀\n'
  + reportLine.repeat(56) + '\nGATE_WORKER_REPORT_TAIL_4298\n';
export const reportBody = existsSync(liveReportPath) ? readFileSync(liveReportPath, 'utf8')
  : pagedReport;

export async function runMatterControl(url, authorization, text) {
  const scenario = command(text);
  const worker = isWorker();
  if (!worker && !['matter-dispatch', 'matter-close', 'matter-crash', 'matter-timeout', 'matter-admission', 'matter-cancel'].includes(scenario)) return null;
  assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\//);
  let id = 0;
  const rpc = async (method, params, { notification = false, error, version } = {}) => {
    const response = await fetch(url, {
      method: 'POST', headers: {
        Authorization: authorization, 'Content-Type': 'application/json',
        Accept: 'application/json, text/event-stream',
        ...(version ? { 'Mcp-Protocol-Version': version } : {}),
      },
      body: JSON.stringify({ jsonrpc: '2.0', ...(notification ? {} : { id: ++id }), method, params }),
      signal: AbortSignal.timeout(30_000),
    });
    assert.ok(response.ok, `Peer Control ${method} returned HTTP ${response.status}`);
    if (notification) return;
    const body = await response.json();
    assert.equal(body.id, id);
    if (error) {
      assert.deepEqual(body.error, error);
      return;
    }
    assert.ok(!body.error, `Peer Control ${method} returned ${body.error?.code}`);
    return body.result;
  };
  const call = (name, args) => ({ name, arguments: args, _meta: { progressToken: id + 1, 'peer.gate/client': engine } });
  const tool = async (name, toolArgs) => {
    const result = await rpc('tools/call', call(name, toolArgs));
    const encoded = JSON.stringify(result);
    assert.ok(!encoded.includes('local_tool_result_ref') && !encoded.includes('read_tool_result'));
    const receipt = JSON.parse(result.content[0].text);
    assert.deepEqual(result.structuredContent, receipt);
    assert.notEqual(result.isError, true, name + " rejected " + receipt.error);
    record({ tool: name, ok: receipt.output?.ok ?? receipt.ok, evidence: Boolean(receipt.evidenceRef) });
    assert.equal(receipt.output?.ok, true, `${name}: ${JSON.stringify(receipt.output ?? receipt.error)}`);
    assert.ok(receipt.evidenceRef, `${name} has no Evidence`);
    return receipt.output;
  };
  const initParams = { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'gate', version: '1' }, _meta: {} };
  const init = await rpc('initialize', initParams);
  await rpc('notifications/initialized', { _meta: {} }, { notification: true });
  const reinit = await rpc('initialize', { ...initParams, protocolVersion: '2025-11-25' }, { version: '2026-07-28' });
  assert.equal(reinit.protocolVersion, '2025-06-18');
  const catalog = await rpc('tools/list', { _meta: { progressToken: 'list' } }, { version: reinit.protocolVersion });
  if (worker) {
    assert.ok(catalog.tools.some(tool => tool.name === 'matter_submit'));
    const read = await tool('matter_read', {});
    await tool('matter_submit', { matter_id: read.matterId, run_id: read.runId,
      operation_id: 'report-' + read.runId, short_summary: 'Worker produced report.md',
      report_body: readFileSync(join(process.cwd(), 'report.md'), 'utf8'),
    });
    return 'Worker completed report.md';
  }
  assert.match(init.instructions, /matter_list/);
  for (const name of ['matter_list', 'matter_read', 'matter_dispatch', 'matter_cancel', 'matter_resolve']) {
    assert.ok(catalog.tools.some(tool => tool.name === name), `${name} missing from the real projection`);
  }
  if (scenario === 'matter-cancel') {
    const matterId = text.match(/cancel=(\S+)/)?.[1];
    assert.ok(matterId);
    const result = await rpc('tools/call', call('matter_cancel', { matter_id: matterId, operation_id: 'gate-recovered-cancel',
      scope: 'matter', reason: 'Close the recovered fixture Matter' }));
    assert.equal(result.isError, true);
    assert.equal(result.structuredContent.error, 'OPERATION_CONFLICT');
    assert.ok(result.structuredContent.evidenceRef);
    return 'Unknown worker remains fenced';
  }
  if (scenario !== 'matter-close') {
    assert.match(text, /Active Peer Matters/);
    const listed = await tool('matter_list', null);
    assert.ok([...listed.needsYou, ...listed.active].some(row => row.number === 1));
    const read = await tool('matter_read', { matter_id: '#1' });
    assert.match(JSON.stringify(read), /Gate cancellation target/);
    if (scenario === 'matter-admission') return 'Peer Control Matter read';
    const outcome = await tool('matter_dispatch', {
      operation_id: 'gate-mcp-' + scenario, title: scenario === 'matter-crash' ? 'GATE_CRASH_WORKER'
        : scenario === 'matter-timeout' ? 'GATE_VERIFIER_HANG' : 'Gate worker report',
      goal: scenario === 'matter-crash' ? 'GATE_CRASH_WORKER hold for lease recovery'
        : scenario === 'matter-timeout' ? 'GATE_VERIFIER_HANG write report.md' : 'Write report.md in the delegated worktree',
      done_means: ['report.md contains the gate delivery marker'],
      spec_body: 'Create report.md in the delegated worktree.',
      instruction: scenario === 'matter-crash' ? 'GATE_CRASH_WORKER wait in the delegated worktree.' : 'Create report.md in the delegated worktree.',
      workspace_mode: 'worktree', isolation: 'worktree',
      runtime_spec: { instance_id: 'gate-acp', model: 'gate-acp-model', effort: 'high' },
    });
    record({ dispatch: outcome });
    return 'Worker dispatched';
  }
  const match = text.match(/resolve=(\S+)\s+cancel=(\S+)\s+active=(\S+)/);
  assert.ok(match);
  const [, resolveId, cancelId, activeId] = match;
  const invalid = { code: -32001, message: 'INVALID_ARGUMENTS' };
  for (const params of [
    { ...call('matter_list', {}), _meta: ['bad'] },
    { ...call('matter_list', {}), _meta: { progressToken: false } },
    { ...call('matter_list', {}), extra: true },
  ]) {
    await rpc('tools/call', params, { error: invalid });
  }
  const failed = await rpc('tools/call', call('matter_read', { matter_id: '#999999' }));
  assert.equal(failed.isError, true);
  assert.equal(failed.structuredContent.error, 'NOT_FOUND');
  assert.ok(failed.structuredContent.evidenceRef);
  assert.deepEqual(JSON.parse(failed.content[0].text), failed.structuredContent);
  const ready = await tool('matter_read', { matter_id: resolveId, include_report: true, include_spec: true });
  assert.match(ready.specContent, /Create report.md/);
  assert.match(ready.reportContent, /GATE_WORKER_DELIVERED_8842/);
  assert.equal(ready.number, 4);
  assert.equal(ready.reportTruncated, true);
  assert.equal(ready.reportNextOffset, 16 * 1024 - 2);
  assert.equal(Buffer.byteLength(ready.reportContent), ready.reportNextOffset);
  const tail = await tool('matter_read', { matter_id: '#4', include_report: true, report_offset: ready.reportNextOffset });
  assert.equal(tail.matterId, resolveId);
  assert.match(tail.reportContent, /中文🦀/);
  assert.match(tail.reportContent, /GATE_WORKER_REPORT_TAIL_4298/);
  assert.equal(tail.reportTruncated, false);
  assert.equal(tail.reportNextOffset, null);
  const assembled = Buffer.from(ready.reportContent + tail.reportContent, 'utf8');
  assert.deepEqual(assembled, Buffer.from(reportBody, 'utf8'));
  record({ reportPaging: { bytes: assembled.length, nextOffset: ready.reportNextOffset,
    sha256: createHash('sha256').update(assembled).digest('hex') } });
  await tool('matter_resolve', { matter_id: resolveId, operation_id: 'gate-resolve', outcome: 'done',
    expected_revision: ready.revision, summary: 'Accept the worktree report' });
  // An unconfirmed stop advances the revision and cannot release the worker fence.
  const stopped = await rpc('tools/call', call('matter_cancel', { matter_id: activeId,
    operation_id: 'gate-stop', scope: 'matter', reason: 'Stop the live external worker' }));
  assert.equal(stopped.isError, true);
  assert.equal(stopped.structuredContent.error, 'REVISION_CONFLICT');
  assert.ok(stopped.structuredContent.evidenceRef);
  for (let attempt = 0; attempt < 2; attempt++) {
    const cancelled = await tool('matter_cancel', { matter_id: cancelId, operation_id: 'gate-cancel', scope: 'matter', reason: 'Close the fixture Matter' });
    assert.equal(cancelled.deduped, attempt > 0);
  }
  writeFileSync(join(dirname(trace), 'retired-mcp-mount.json'), JSON.stringify({ url, authorization }), { mode: 0o600 });
  return 'Matters settled';
}
