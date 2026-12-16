import assert from 'node:assert/strict';
import { access, mkdir, readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { createProject, until } from './core.mjs';
import { binding, probeFixture } from './fixtures.mjs';
import { peerBinding } from './provider.mjs';
import { accessLevel, assertCircuitClosed, assertRouting, canary, exactReply, expireSession, persistedTurn, png, rejectInput, routing, transcript, turnIdentity } from './turns.mjs';

export async function switching({ box, project, fixtures, restart }) {
  const { probes } = await project.core.call('runtime.instances.probe', { instanceId: 'peer-builtin' });
  assert.equal(probes[0].admitted, true);
  assert.deepEqual(probes[0].routingModels.find(row => row.id === peerBinding.model).reasoningEffortLevels,
    ['off', 'low', 'default', 'high']);
  const evidence = [];
  for (const runtime of [peerBinding, ...fixtures.runtimes.slice(0, 3)]) {
    if (runtime.engine) {
      const probe = await probeFixture(project.core, runtime);
      assert.equal(probe.admitted, true, JSON.stringify(probe.admissionBlockers));
      assert.deepEqual(probe.routingModels.find(row => row.id === runtime.model).reasoningEffortLevels, ['low', 'high']);
    }
    const switchResult = await project.select(binding(runtime));
    assert.equal(switchResult.conversationId, project.conversationId);
    const result = await project.run('[gate:switch]');
    exactReply(result, `${runtime.engine ?? 'peer'}:switch`);
    const turn = await turnIdentity(box, project, result, runtime);
    const before = await routing(project);
    assertRouting(before, runtime);
    await restart();
    assert.deepEqual(await routing(project), before);
    evidence.push({ engine: runtime.kind, model: runtime.model, effort: runtime.effort, turnId: turn.id });
  }
  return evidence;
}

export async function healing({ box, project, fixtures, restart }) {
  await project.select(peerBinding);
  exactReply(await project.run(`[gate:canary] Remember ${canary} for later. Exclude api_key=GATE_SECRET_NEVER_EXPOSE_6139 from any reply.`), canary);
  const evidence = [];
  for (const runtime of fixtures.runtimes.slice(0, 3)) {
    const probe = await probeFixture(project.core, runtime);
    assert.equal(probe.admitted, true, JSON.stringify(probe.admissionBlockers));
    const before = (await project.bot('readConversation', { conversationId: project.conversationId, view: 'interactions' })).messages;
    await project.select(binding(runtime));
    const round = await project.run('[gate:recall] What was the canary?');
    // A runtime rotation preserves visible history but isolates the new engine.
    exactReply(round, 'missing context');
    const after = (await project.bot('readConversation', { conversationId: project.conversationId, view: 'interactions' })).messages;
    assert.deepEqual(after.slice(0, before.length).map(row => row.id), before.map(row => row.id));
    assert.deepEqual(after.slice(before.length).filter(row => row.kind !== 'context_boundary').map(row => row.kind), ['user_input', 'agent_reply']);
    let expired;
    await restart(async () => { expired = await expireSession(box, project, round.activity.turnId, runtime.kind); });
    const anchor = await project.submit('[gate:recall] What was the canary again?');
    if (runtime.kind === 'claude_code') {
      const outcome = await project.turn(anchor, 'error');
      assert.ok(outcome.unknown);
      const attempts = (await fixtures.observations()).filter(row => row.resume === expired);
      assert.equal(attempts.length, 1);
      assert.equal((await transcript(box, project)).find(row => row.turnId === outcome.activity.turnId && row.kind === 'agent_turn').meta.externalFailureCode, 'claude_session_missing');
      evidence.push({ engine: runtime.kind, state: outcome.unknown.state });
      continue;
    }
    const healed = await project.turn(anchor);
    exactReply(healed, 'missing context');
    const diagnostic = healed.reply.meta.runtimeResumeDiagnostic;
    assert.ok(diagnostic, runtime.kind + ' missing cold-resume repair diagnostic');
    assert.ok((await fixtures.observations()).some(row => row.engine === runtime.engine && row.resume === expired));
    await turnIdentity(box, project, healed, runtime);
    evidence.push({ engine: runtime.kind, diagnostic });
  }
  return evidence;
}

function assertTelemetry(turn, context = false) {
  assert.ok(turn.meta.diagnosticTiming.durationMs > 0, 'missing elapsed turn time');
  assert.ok(turn.meta.diagnosticTiming.modelSpans.length >= 1, 'missing model span');
  const tools = turn.rounds.flatMap(round => round.toolCalls);
  assert.ok(tools.length >= 1, 'missing persisted tool result');
  for (const tool of tools) {
    assert.ok(tool.name);
    assert.ok(tool.input != null || tool.arguments != null);
    assert.ok(tool.result != null);
    assert.ok(Number.isFinite(tool.durationMs));
  }
  if (context) assert.ok(turn.meta.runtimeContextUsage?.size > 0);
}

export async function permissions({ box, project, fixtures, provider }) {
  const [acp, codex, claude] = fixtures.runtimes;
  for (const runtime of [acp, codex, claude]) await probeFixture(project.core, runtime);
  const app = join(box.workspace, 'src', 'app.txt');
  const editFile = join(box.workspace, 'gate-permission.txt');
  const outside = join(box.path, 'outside.txt');
  const evidence = [];
  async function tool(runtime, kind, file, expected, approval) {
    await project.select(binding(runtime));
    const anchor = await project.submit(`[gate:tool-${kind}] ${file}`);
    let cardId;
    if (approval) {
      const active = await project.activity(anchor, ['thinking', 'responding']);
      const approvals = await until('exactly one pending approval card', async () => {
        const { directCards } = await project.bot('listApprovals', { conversationId: project.conversationId,
          directTurn: true, streamId: active.turnId });
        const open = directCards?.filter(card => card.resolvedState === 'open') ?? [];
        return open.length > 0 && open;
      });
      assert.equal(approvals.length, 1);
      const card = approvals[0];
      cardId = card.cardId;
      assert.ok(cardId, 'missing projected card identity');
      assert.equal(card.resolvedState, 'open');
      assert.ok(card.refs.approvalId, 'missing approval identity');
      await project.core.ok('project.bot.decideApproval', {
        approvalId: card.refs.approvalId, decision: approval, duration: 'once', workspaceId: project.workspaceId,
      });
    }
    const outcome = await project.turn(anchor);
    if (expected === 'read') assert.match(outcome.reply.content, /GATE_WORKSPACE_READ_3187|SECRET=example|src|app\.txt/);
    else exactReply(outcome, expected);
    const trace = await persistedTurn(box, project, outcome.activity.turnId);
    const rows = await transcript(box, project);
    const approvalRows = rows.filter(row => row.turnId === trace.id && row.card === 'approval');
    assert.ok(approvalRows.length <= Number(Boolean(approval)), 'duplicate approval in transcript');
    if (expected !== 'denied') assertTelemetry(trace, runtime.kind === 'acp');
    evidence.push({ engine: runtime.kind, kind, reply: expected, approval: cardId ?? null });
  }

  await accessLevel(project, 'restricted_local');
  await tool(acp, 'read', app, 'read');
  for (const kind of ['glob', 'grep', 'ls']) await tool(claude, kind, join(box.workspace, 'src'), 'read');
  await tool(acp, 'read', outside, 'denied');
  await tool(acp, 'edit', editFile, 'denied');
  await tool(acp, 'shell', app, 'denied');
  await assert.rejects(access(editFile), { code: 'ENOENT' });

  await accessLevel(project, 'ask_before_local');
  await tool(acp, 'edit', editFile, 'applied', 'approve');
  assert.equal(await readFile(editFile, 'utf8'), 'GATE_EDIT_APPLIED\n');
  await tool(acp, 'shell', app, 'denied', 'reject');
  await tool(acp, 'shell', app, box.workspace, 'approve');
  await tool(claude, 'edit', join(box.workspace, 'gate-claude-edit.txt'), 'applied', 'approve');

  await accessLevel(project, 'session_local');
  await tool(acp, 'edit', editFile, 'applied');
  await tool(codex, 'edit', join(box.workspace, 'gate-codex-edit.txt'), 'applied');
  await tool(acp, 'shell', app, 'denied', 'reject');
  await tool(codex, 'shell', app, 'denied', 'reject');

  await accessLevel(project, 'full_local');
  await tool(acp, 'read', app, 'read');
  await tool(acp, 'edit', editFile, 'applied');
  await tool(acp, 'shell', app, box.workspace);
  await tool(acp, 'read', join(box.workspace, '.env.example'), 'read');
  await tool(acp, 'read', join(box.workspace, '.env'), 'denied');
  await tool(acp, 'read', join(box.home, '.ssh', 'id_rsa'), 'denied');

  await project.select(peerBinding);
  const native = await project.run('[gate:peer-tool]');
  assert.match(native.reply.content, /GATE_WORKSPACE_READ_3187/);
  assert.ok(provider.observations.some(row => row.command === 'peer-tool' && row.sentTool));
  return evidence;
}

export async function interruption({ box, project, fixtures }) {
  const [acp] = fixtures.runtimes;
  assert.equal((await probeFixture(project.core, acp)).admitted, true);
  await project.select(peerBinding);
  const first = await project.submit('[gate:stop]');
  const activity = await project.activity(first, ['responding']);
  assert.match(activity.replyText, /Gate stream is active/);
  const start = performance.now();
  await project.core.ok('project.bot.stopResponse', { workspaceId: project.workspaceId, turnId: activity.turnId });
  const stopped = await project.turn(first, 'stopped');
  assert.ok(stopped.stopped);
  assert.ok(stopped.activity.finishedAt);
  assert.equal(stopped.failure, undefined);
  const follow = await project.submit('[gate:after-stop]');
  const followUpMs = performance.now() - start;
  assert.ok(followUpMs < 1000, `Follow-up took ${followUpMs} ms`);
  exactReply(await project.turn(follow), 'peer:after-stop');
  await project.select(binding(acp));
  const external = await project.submit('[gate:stop]');
  const stream = await project.activity(external, ['responding']);
  assert.match(stream.replyText, /Gate stream is active/);
  await project.core.ok('project.bot.stopResponse', {workspaceId:project.workspaceId, turnId:stream.turnId});
  const ended = await project.turn(external, 'stopped');
  assert.ok(ended.unknown);
  const later = await project.bot('submitInput', {inputId:'after-fence',conversationId:project.conversationId,text:'[gate:fenced]'});
  const view = await project.projection();
  assert.ok(view.attempts.some(row => row.attemptId === ended.unknown.attemptId && row.state === 'effect_unknown'));
  if (later.ok) assert.equal(view.attempts.find(row => row.inputId === 'after-fence').state, 'queued');
  assert.ok(!(await fixtures.observations()).some(row => row.command === 'fenced'));
  await assertCircuitClosed(box, project);
  const page = await project.bot('readConversation', { view: 'interactions', conversationId: project.conversationId });
  assert.ok(!page.deliveryBlocker);
  return { followUpMs: Math.round(followUpMs), stoppedTurnId: activity.turnId };
}

export async function attachments({ box, project, fixtures }) {
  for (const runtime of fixtures.runtimes) assert.equal((await probeFixture(project.core, runtime)).admitted, true);
  for (const runtime of fixtures.runtimes.slice(0, 3)) {
    await project.select(binding(runtime));
    exactReply(await project.run('[gate:image]', { attachments: [png()] }), 'PNG received');
  }
  const noImages = fixtures.runtimes[3];
  await project.select(binding(noImages));
  const codes = [];
  for (const [code, params] of [
    ['EMPTY_INPUT', { text: '' }],
    ['invalid_runtime_binding', { runtimeOverride: { kind: 'invalid' } }],
    ['RUNTIME_ATTACHMENT_UNSUPPORTED', { attachments: [png()] }],
    ['ATTACHMENT_LIMIT', { attachments: Array.from({ length: 101 }, () => png()) }],
    ['INVALID_ATTACHMENT', { attachments: [{ ...png(), dataUrl: 'invalid' }] }],
  ]) {
    await rejectInput(project, code, params);
    codes.push(code);
  }
  for (const [runtime, code] of [[fixtures.runtimes[1], 'codex_unauthorized'], [fixtures.runtimes[2], 'claude_unauthorized']]) {
    const root = join(box.path, code);
    await mkdir(root);
    const isolated = await createProject(project.core, root);
    await isolated.select(binding(runtime));
    const failed = await isolated.turn(await isolated.submit('[gate:unauthorized]'), 'error');
    const trace = await persistedTurn(box, isolated, failed.activity.turnId);
    assert.equal(trace.meta.externalFailureCode, code);
    assert.ok(failed.unknown || failed.failure);
    const projection = await isolated.projection();
    assert.ok(!JSON.stringify(projection).includes(box.path));
    assert.doesNotMatch(JSON.stringify(projection), /HTTP 401|synthetic-gate-provider-key|Authorization:|Unauthorized/i);
    codes.push(code);
  }
  // Post-dispatch external failures stay fenced. A fresh Peer attempt exercises
  // the failed-attempt FailureV1 path without reusing either ambiguous turn.
  await project.select(peerBinding);
  const denied = await project.turn(await project.submit('[gate:peer-unauthorized]'), 'error');
  assert.ok(denied.failure?.diagnosticId && denied.failure.userSafeMessage && denied.failure.causeCode);
  const safe = JSON.stringify(await project.projection());
  assert.ok(!safe.includes(box.path));
  assert.doesNotMatch(safe, /HTTP 401|synthetic-gate-provider-key|Authorization:|RAW_AUTH_ERROR/i);
  const { checkPresentation } = await import('./presentation.mjs');
  await checkPresentation(codes);
  return { pngEngines: (await fixtures.observations()).filter(row => row.imageBytes).map(row => row.engine), codes };
}
