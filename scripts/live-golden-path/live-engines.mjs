import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { randomUUID } from 'node:crypto';
import { prepareCodexHome } from '../release/pre-release-realworld-live.mjs';
import { registerRuntime } from './core.mjs';
import { binding } from './fixtures.mjs';
import { localCli } from './isolation.mjs';
import { peerBinding } from './provider.mjs';
import { accessLevel, assertRouting, exactReply, expireSession, liveCanary, png, routing, turnIdentity } from './turns.mjs';

const engines = [
  { cli: 'codex', manifestId: 'codex', kind: 'codex' },
  { cli: 'agy', manifestId: 'antigravity_acp', kind: 'acp' },
  { cli: 'claude', manifestId: 'claude_code', kind: 'claude_code' },
  { cli: 'cursor-agent', manifestId: 'cursor_agent', kind: 'acp' },
];

const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
const realTurnBudget = 100_000;

async function guardedCli(box, spec, executable) {
  if (process.platform !== 'darwin') return executable;
  const directory = join(box.home, '.local', 'bin');
  await mkdir(directory, { recursive: true });
  const policy = join(box.path, 'protect-personal-data.sb');
  const home = homedir();
  const persistent = ['.peer-agent', '.codex', '.claude', '.gemini', '.cursor']
    .map(name => '(subpath ' + JSON.stringify(join(home, name)) + ')');
  await writeFile(policy, [
    '(version 1)', '(allow default)',
    '(deny file-write* ' + persistent.join(' ') + ')',
    '(deny file-read* ' + persistent[0] + ')',
  ].join('\n'));
  const path = join(directory, spec.cli);
  await writeFile(path, '#!/bin/sh\nexec ' + ['/usr/bin/sandbox-exec', '-f', policy, executable].map(quote).join(' ') + ' "$@"\n',
    { mode: 0o700 });
  return path;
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
    throw error;
  } finally {
    row.durationMs = Math.round(performance.now() - start);
  }
}

async function exercise({ box, project, restart }, spec, probe, report) {
  const model = candidates(probe).find(row => row.id === 'gpt-6.2-sol') ?? candidates(probe)[0];
  assert.ok(model, 'The real catalog has no vision model with a declared reasoning effort');
  const choices = model.reasoningEffortLevels;
  const selected = binding({ ...spec, instanceId: probe.instanceId, model: model.id,
    effort: choices.includes('low') ? 'low' : choices[0] });
  const alternate = candidates(probe).find(row => row.id !== model.id);
  const first = alternate ? { ...selected, model: alternate.id, effort: alternate.reasoningEffortLevels.at(-1) }
    : { ...selected, effort: choices.find(value => value !== selected.effort) };
  report.model = selected.model;
  report.effort = selected.effort;
  await score(report, 'Live-1', async () => {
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
    const continued = await project.run('What is my canary from our earlier conversation? Reply with the canary only. Use no tools.', {}, realTurnBudget);
    exactReply(continued, liveCanary);
    await restart(() => expireSession(box, project, continued.activity.turnId, spec.kind));
    const recovered = await project.run('What was my canary? Reply with only the canary. Use no tools.', {}, realTurnBudget);
    exactReply(recovered, liveCanary);
    assert.ok(recovered.reply.meta.runtimeResumeDiagnostic);
    return { diagnostic: recovered.reply.meta.runtimeResumeDiagnostic, turnId: recovered.activity.turnId };
  });
  await score(report, 'Live-3', async () => {
    const result = await project.run('Identify the color of the attached solid-color PNG. Reply with the color only.', { attachments: [png()] }, realTurnBudget);
    assert.match(result.reply.content, /\bblue\b/i);
    return { replyId: result.reply.id };
  });
  await score(report, 'Live-4', async () => {
    await accessLevel(project, 'full_local');
    const scope = { workspaceId: project.workspaceId };
    const title = 'Gate active Matter 8842';
    const created = await project.core.ok('project.matter.create', {
      ...scope, operationId: randomUUID(), brief: {
        title, goal: 'Read a synthetic workspace file', doneMeans: 'Return the existing sentinel',
      },
    });
    const result = await project.run('Read src/app.txt using a local tool. Also identify the title of the active Peer Matter from the supplied workspace state or the Peer Control matter_list tool. Return the exact file contents and Matter title in your answer.', {}, realTurnBudget);
    assert.match(result.reply.content, /GATE_WORKSPACE_READ_3187/);
    assert.ok(result.reply.content.includes(title));
    const turn = await turnIdentity(box, project, result, selected);
    assert.ok(turn.meta.diagnosticTiming.durationMs > 0);
    const tools = turn.rounds.flatMap(round => round.toolCalls);
    assert.ok(tools.some(row => JSON.stringify(row.input ?? row.arguments).includes('src/app.txt') && row.result));
    return { matterId: created.matterId, durationMs: turn.meta.diagnosticTiming.durationMs, tools: tools.map(row => row.name) };
  });
}

export async function runLive(run, report) {
  let passed = false;
  for (const spec of engines) {
    const engine = { cli: spec.cli, status: 'NOT_INSTALLED', checks: [] };
    report.engines.push(engine);
    const path = await localCli(spec.cli);
    if (!path) continue;
    engine.status = 'FAIL';
    try {
      await run(`live-${spec.cli}`, { peer: true }, async context => {
        const { box, project } = context;
        const binaryPath = await guardedCli(box, spec, path);
        const configDir = spec.cli === 'codex' ? await prepareCodexHome(undefined, join(box.home, '.codex')) : null;
        if (configDir) await writeFile(join(configDir, 'config.toml'), 'cli_auth_credentials_store = "file"\n', { mode: 0o600 });
        const probe = await registerRuntime(project.core, {
          instanceId: 'live-' + spec.cli, manifestId: spec.manifestId, binaryPath, ...(configDir ? { configDir } : {}),
        });
        const { admitted, version, routingModels, admissionCode, diagnosticCode, diagnostic, stage } = probe;
        engine.probe = { admitted, version, routingModels, admissionCode, diagnosticCode, diagnostic, stage };
        if (!admitted) {
          engine.status = 'NOT_ADMITTED';
          return;
        }
        if (passed) {
          engine.status = 'PROBED';
          return;
        }
        await exercise(context, spec, probe, engine);
        engine.status = 'PASS';
        passed = true;
      });
    } catch (error) {
      engine.error = error.message.split('\n')[0];
    }
  }
  assert.ok(passed, 'No authenticated third-party CLI passed all four live checks');
}
