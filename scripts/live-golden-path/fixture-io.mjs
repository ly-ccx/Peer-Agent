import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { appendFileSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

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
  if (text.includes('[Host background wake notification') || text.includes('project wake event(s)')) {
    record({ wake: true });
    return text.includes('event=session_ended') ? 'Background Worker completed' : 'Background Matter observed';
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

export const reportBody = '# Golden path worker\n\nGATE_WORKER_DELIVERED_8842\n';

export async function runMatterControl(url, authorization, text) {
  const scenario = command(text);
  const worker = isWorker();
  if (!worker && !['matter-dispatch', 'matter-close', 'matter-crash', 'matter-timeout', 'matter-admission', 'matter-cancel'].includes(scenario)) return null;
  assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\//);
  let id = 0;
  const rpc = async (method, params, notification = false) => {
    const response = await fetch(url, {
      method: 'POST', headers: {
        Authorization: authorization, 'Content-Type': 'application/json',
        Accept: 'application/json, text/event-stream',
      },
      body: JSON.stringify({ jsonrpc: '2.0', ...(notification ? {} : { id: ++id }), method, params }),
      signal: AbortSignal.timeout(30_000),
    });
    assert.ok(response.ok, `Peer Control ${method} returned HTTP ${response.status}`);
    if (notification) return;
    const body = await response.json();
    assert.equal(body.id, id);
    assert.ok(!body.error, `Peer Control ${method} returned ${body.error?.code}`);
    return body.result;
  };
  const tool = async (name, toolArgs) => {
    const result = await rpc('tools/call', { name, arguments: toolArgs });
    const receipt = JSON.parse(result.content[0].text);
    record({ tool: name, ok: receipt.output?.ok ?? receipt.ok, evidence: Boolean(receipt.evidenceRef) });
    assert.equal(receipt.output?.ok, true, `${name}: ${JSON.stringify(receipt.output ?? receipt.error)}`);
    assert.ok(receipt.evidenceRef, `${name} has no Evidence`);
    return receipt.output;
  };
  const init = await rpc('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'gate', version: '1' } });
  await rpc('notifications/initialized', {}, true);
  const catalog = await rpc('tools/list', {});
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
    const result = await tool('matter_cancel', { matter_id: matterId, operation_id: 'gate-recovered-cancel',
      scope: 'matter', reason: 'Close the recovered fixture Matter' });
    assert.equal(result.status, 'cancelled');
    return 'Recovered Matter cancelled';
  }
  if (scenario !== 'matter-close') {
    assert.match(text, /Active Peer Matters/);
    const listed = await tool('matter_list', {});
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
  const match = text.match(/resolve=(\S+)\s+cancel=(\S+)/);
  assert.ok(match);
  const [, resolveId, cancelId] = match;
  const ready = await tool('matter_read', { matter_id: resolveId });
  await tool('matter_resolve', { matter_id: resolveId, operation_id: 'gate-resolve', outcome: 'done',
    expected_revision: ready.revision, summary: 'Accept the worktree report' });
  for (let attempt = 0; attempt < 2; attempt++) {
    const cancelled = await tool('matter_cancel', { matter_id: cancelId, operation_id: 'gate-cancel', scope: 'matter', reason: 'Close the fixture Matter' });
    assert.equal(cancelled.deduped, attempt > 0);
  }
  return 'Matters settled';
}
