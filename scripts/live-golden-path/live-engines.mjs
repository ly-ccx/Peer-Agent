import assert from 'node:assert/strict';
import { access, chmod, copyFile, mkdir, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { randomUUID } from 'node:crypto';
import { registerRuntime } from './core.mjs';
import { binding } from './fixtures.mjs';
import { localCli } from './isolation.mjs';
import { peerBinding, startAgyProvider } from './provider.mjs';
import { seedLiveReport } from './scenarios-matters.mjs';
import { assertRouting, exactReply, liveCanary, png, routing, transcript, turnIdentity } from './turns.mjs';

async function prepareCodexHome(directory, destination) {
  const source = join(directory ?? join(homedir(), '.codex'), 'auth.json');
  try { await access(source); } catch (error) {
    if (error.code === 'ENOENT') return null;
    throw Error('The requested Codex login state is unreadable');
  }
  await mkdir(destination, { mode: 0o700 });
  try {
    const auth = join(destination, 'auth.json');
    await copyFile(source, auth);
    await chmod(auth, 0o600);
  } catch {
    throw Error('Could not prepare the isolated Codex login state');
  }
  return destination;
}

const engines = [
  { cli: 'codex', manifestId: 'codex', kind: 'codex' },
  { cli: 'agy', manifestId: 'antigravity_acp', kind: 'acp' },
  { cli: 'claude', manifestId: 'claude_code', kind: 'claude_code' },
  { cli: 'cursor-agent', manifestId: 'cursor_agent', kind: 'acp' },
  { cli: 'opencode', manifestId: 'opencode', kind: 'acp' },
];

const realTurnBudget = 100_000;

const shellQuote = value => "'" + value.replaceAll("'", "'\\''") + "'";

async function isolatedAgy(box, binary, gateway) {
  const gemini = join(box.home, '.gemini');
  await mkdir(join(gemini, 'antigravity-cli'), { recursive: true, mode: 0o700 });
  const launcher = join(box.home, '.local', 'bin', 'agy');
  await writeFile(launcher, [
    '#!/bin/sh',
    ...(gateway ? [
      'export AGY_ACP_ENABLE_GATEWAY_AUTH=true AGY_LLM_GATEWAY_WIRE_PROTOCOL=openai',
      `export AGY_LLM_GATEWAY_URL=${shellQuote(gateway)} AGY_LLM_GATEWAY_API_KEY=peer-gate-fixture`,
    ] : []),
    'if [ "$1" = acp ]; then',
    '  shift',
    `  exec ${shellQuote(binary)} acp --gemini-dir ${shellQuote(gemini)} --disable-telemetry --include-default-customizations=false "$@"`,
    'fi',
    `exec ${shellQuote(binary)} "$@"`,
    '',
  ].join('\n'), { mode: 0o700 });
  return launcher;
}

async function verifyAgyWithoutAccount(run, path, row) {
  const gateway = await startAgyProvider();
  try {
    await run('agy-isolated-gateway', { peer: true, controlled: true }, async context => {
      const binaryPath = await isolatedAgy(context.box, path, gateway.url);
      const probe = await registerRuntime(context.project.core, {
        instanceId: 'live-agy-gateway', manifestId: 'antigravity_acp', binaryPath,
      });
      row.version = probe.version;
      assert.ok(probe.admitted, probe.diagnosticCode ?? probe.admissionCode);
      const model = probe.routingModels.find(item => item.id === gateway.model);
      assert.ok(model, 'Agy did not advertise the loopback fixture model');
      const selected = binding({
        kind: 'acp', manifestId: 'antigravity_acp', instanceId: probe.instanceId,
        model: model.id, effort: model.reasoningEffortLevels[0] ?? null,
      });
      row.evidence = await verifyLiveMcp(context, selected);
      row.status = 'PASS';
    });
  } finally {
    await gateway.close();
  }
}

export async function verifyLiveMcp({ box, project, fixtures }, selected) {
  const fileCanary = 'GATE_FILE_' + randomUUID();
  const reportCanary = 'GATE_REPORT_' + randomUUID();
  const path = 'src/live-' + randomUUID() + '.txt';
  await writeFile(join(box.workspace, path), fileCanary + '\n');
  const matter = await seedLiveReport(box, project, fixtures, reportCanary);
  await project.select(selected);
  const result = await project.run([
    'Use only the peer_control MCP tools for this request.',
    'First call matter_list and locate the active Matter with a report.',
    `Then call matter_read with {"matter_id":"#${matter.number}","include_report":true}.`,
    `Call workspace_read with {"path":"${path}"}.`,
    'Return the report marker and the file marker from the tool results.',
  ].join(' '), {}, realTurnBudget);
  const turn = await turnIdentity(box, project, result, selected);
  const calls = (await transcript(box, project)).filter(row => row.streamId === turn.id)
    .flatMap(row => row.segments ?? []).filter(segment => segment.type === 'tool-call');
  const checks = {
    matter_list: output => [...output.needsYou, ...output.active].some(row => row.matterId === matter.matterId),
    matter_read: (output, args) => args.includeReport === true && output.matterId === matter.matterId
      && output.reportContent?.includes(reportCanary),
    workspace_read: output => output.path === path && output.content?.includes(fileCanary),
  };
  const receipts = Object.entries(checks).map(([name, matched]) => {
    const tool = 'peer_control_' + name;
    const call = calls.find(row => row.tool === tool && /^mcp-/.test(row.toolCallId)
      && row.result?.status === 'success' && matched(row.result.output, row.args));
    assert.ok(call, `Missing successful Core MCP ${name} with the expected output in this turn`);
    assert.equal(call.result.evidence.toolCallId, call.toolCallId);
    return { tool, ref: 'tool-result://' + call.toolCallId };
  });
  assert.ok(!turn.rounds.flatMap(round => round.toolCalls).some(row => row.name === 'codex.commandExecution'),
    'Shell command execution cannot satisfy Live-4');
  const { items } = await project.core.ok('project.bot.readEvidence', {
    context: { workspaceId: project.workspaceId },
    evidenceRefs: receipts.map(row => row.ref),
  });
  for (const { tool, ref } of receipts) {
    assert.ok(items.some(row => row.evidenceRef === ref && row.toolName === tool), `Missing Core Evidence for ${tool}`);
  }
  assert.ok(result.reply.content.includes(reportCanary) && result.reply.content.includes(fileCanary));
  return { matterId: matter.matterId, turnId: turn.id, durationMs: turn.meta.diagnosticTiming.durationMs, receipts };
}

function candidates(probe) {
  return probe.routingModels.filter(model => model.reasoningEffortLevels.length > 0 && model.supportsVision);
}

async function score(candidate, id, verify) {
  const start = performance.now();
  const row = { id, status: 'FAIL' };
  candidate.checks.push(row);
  try {
    row.evidence = await verify();
    row.status = 'PASS';
  } catch (error) {
    row.error = error.message.split('\n')[0];
  } finally {
    row.durationMs = Math.round(performance.now() - start);
  }
}

async function exercise(context, spec, probe, report) {
  const { box, project, restart } = context;
  const visionModels = candidates(probe);
  const model = visionModels.find(row => row.id === 'gpt-6.2-sol') ?? visionModels[0] ?? probe.routingModels[0];
  assert.ok(model, 'The admitted CLI has no model for a live turn');
  const choices = model.reasoningEffortLevels;
  const selected = binding({ ...spec, instanceId: probe.instanceId, model: model.id,
    effort: choices.includes('low') ? 'low' : choices[0] ?? null });
  const alternate = visionModels.find(row => row.id !== model.id);
  const first = alternate ? { ...selected, model: alternate.id, effort: alternate.reasoningEffortLevels.at(-1) }
    : { ...selected, effort: choices.find(value => value !== selected.effort) };
  report.model = selected.model;
  report.effort = selected.effort;
  await score(report, 'Live-1', async () => {
    assert.ok(visionModels.length, 'The real catalog has no vision model with a declared reasoning effort');
    assert.ok(first.effort && first.effort !== selected.effort || first.model !== selected.model);
    await project.select(first);
    const start = await project.run('Reply with exactly PEER_REAL_3187. Use no tools.', {}, realTurnBudget);
    exactReply(start, 'PEER_REAL_3187');
    await turnIdentity(box, project, start, first);
    await project.select(selected);
    const result = await project.run('Reply with exactly PEER_REAL_3188. Use no tools.', {}, realTurnBudget);
    exactReply(result, 'PEER_REAL_3188');
    const turn = await turnIdentity(box, project, result, selected);
    assertRouting(await routing(project), selected);
    return { models: [first.model, selected.model], efforts: [first.effort, selected.effort], turnId: turn.id };
  });
  await score(report, 'Live-2', async () => {
    await project.select(peerBinding);
    exactReply(await project.run(`[gate:canary] Remember my canary ${liveCanary}.`), liveCanary);
    await project.select(selected);
    const prompt = 'What canary was given earlier? Reply with the exact canary or UNKNOWN if unavailable. Use no tools.';
    const continued = await project.run(prompt, {}, realTurnBudget);
    exactReply(continued, 'UNKNOWN');
    await restart();
    const recovered = await project.run(prompt, {}, realTurnBudget);
    exactReply(recovered, 'UNKNOWN');
    await turnIdentity(box, project, recovered, selected);
    return { isolated: true, turnId: recovered.activity.turnId };
  });
  await score(report, 'Live-3', async () => {
    await project.select(selected);
    const result = await project.run('Identify the color of the attached solid-color PNG. Reply with the color only.', { attachments: [png()] }, realTurnBudget);
    assert.match(result.reply.content, /\bblue\b/i);
    return { replyId: result.reply.id };
  });
  await score(report, 'Live-4', () => verifyLiveMcp(context, selected));
}

export async function runLive(run, report) {
  for (const spec of engines) {
    const engine = { cli: spec.cli, status: 'NOT_INSTALLED', checks: [] };
    report.engines.push(engine);
    const path = await localCli(spec.cli);
    if (!path) continue;
    engine.status = 'FAIL';
    try {
      await run(`live-${spec.cli}`, { peer: true, controlled: true }, async context => {
        const { box, project } = context;
        const configDir = spec.cli === 'codex' ? await prepareCodexHome(undefined, join(box.home, '.codex')) : null;
        if (spec.cli === 'codex' && !configDir) {
          engine.status = 'NOT_ADMITTED';
          engine.isolationDiagnostic = 'No Codex file-based login state available';
          return;
        }
        if (configDir) await writeFile(join(configDir, 'config.toml'), 'cli_auth_credentials_store = "file"\n', { mode: 0o600 });
        const binaryPath = spec.cli === 'agy' ? await isolatedAgy(box, path) : path;
        const probe = await registerRuntime(project.core, {
          instanceId: 'live-' + spec.cli, manifestId: spec.manifestId, binaryPath, ...(configDir ? { configDir } : {}),
        });
        const { admitted, version, routingModels, admissionCode, diagnosticCode, diagnostic, stage } = probe;
        engine.probe = { admitted, version, routingModels, admissionCode, diagnosticCode, diagnostic, stage };
        if (!admitted) {
          engine.status = 'NOT_ADMITTED';
          return;
        }
        await exercise(context, spec, probe, engine);
        const failure = engine.checks.find(row => row.status === 'FAIL');
        if (failure) engine.error = failure.error;
        else engine.status = 'PASS';
      });
    } catch (error) {
      engine.error = error.message.split('\n')[0];
    }
    if (spec.cli === 'agy' && engine.status === 'NOT_ADMITTED') {
      const row = { status: 'FAIL', account: 'isolated-loopback-fixture' };
      engine.isolatedMcp = row;
      try {
        await verifyAgyWithoutAccount(run, path, row);
      } catch (error) {
        row.error = error.message.split('\n')[0];
      }
    }
  }
  const failed = report.engines.filter(engine => engine.status === 'FAIL' || engine.isolatedMcp?.status === 'FAIL');
  assert.deepEqual(failed.map(engine => engine.cli), [], 'Every admitted third-party CLI must pass');
  assert.ok(report.engines.some(engine => engine.status === 'PASS'), 'No authenticated third-party CLI passed all four live checks');
}
