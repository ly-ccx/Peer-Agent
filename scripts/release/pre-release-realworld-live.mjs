import assert from 'node:assert/strict';
import { access, chmod, copyFile, mkdir, readFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { randomUUID } from 'node:crypto';

export async function prepareCodexHome(directory, destination) {
  const source = join(directory ?? join(homedir(), '.codex'), 'auth.json');
  try { await access(source); } catch (error) {
    if (error.code === 'ENOENT') return null;
    throw Error('The requested Codex login state is unreadable');
  }
  await mkdir(destination, { mode: 0o700 });
  try {
    const auth = join(destination, 'auth.json');
    // The auth payload stays in a local file. Codex can refresh the private
    // copy during the live check without mutating the original login state.
    await copyFile(source, auth);
    await chmod(auth, 0o600);
  } catch {
    throw Error('Could not prepare the isolated Codex login state');
  }
  return destination;
}

export function botActivityFeed() {
  const events = [];
  return {
    observe(method, params) {
      if (method === 'project.bot.activity' && params?.activity) events.push(params.activity);
    },
    find(anchor, states) {
      return events.find(row => row.replyTo?.includes(anchor) && states.includes(row.phase));
    },
  };
}

const absent = async path => {
  await assert.rejects(access(path), { code: 'ENOENT' });
};

export async function exerciseLiveCodex({ client, bot, models, work, dataHome, approvalFile, submitFromComposer, activity, until, inspectOwned, inspectProcesses, check, receipt }) {
  const workspaceId = bot.workspaceId;
  const conversationId = bot.profile.agentConversationId;
  const recent = async () => (await client.request('classic.conversations.get', { id: conversationId, limit: 12 }))?.window ?? [];
  const model = models.find(name => name === 'gpt-6.2-sol') ?? models[0];
  const submit = async (text, chosenModel) => {
    const id = randomUUID();
    const runtimeOverride = { kind: 'codex', model: chosenModel };
    const result = await client.request('project.bot.submitInput', { workspaceId, inputId: id, text, runtimeOverride });
    assert.equal(result.ok, true, JSON.stringify(result));
    return 'input-' + id;
  };
  const finish = anchor => until(() => activity.find(anchor, ['done', 'error', 'stopped']), 'real Codex turn result', 45_000);
  await check(5, 'authenticated production Codex turn', async () => {
    const proof = 'PEER_REALWORLD_CODEX_OK';
    const text = 'Reply with exactly this text and no tools: ' + proof;
    await submitFromComposer(model, text);
    const message = await until(async () => (await recent()).find(row => row.role === 'user' && row.content === text),
      'UI input committed to real conversation');
    const result = await finish(message.id);
    const rows = await recent();
    const response = rows.find(row => row.kind === 'agent_reply' && row.replyTo?.includes(message.id));
    const error = rows.find(row => row.card === 'agent_unavailable' && row.replyTo?.includes(message.id));
    const identity = response?.runtimeIdentity ?? response?.meta?.runtimeIdentity;
    receipt.liveCodex = { phase: result.phase, chosenModel: model, error: error?.meta?.errorCode,
      runtime: identity?.runRuntimeKind, turnId: result.turnId, proofReceived: response?.content?.trim() === proof };
    assert.equal(result.phase, 'done', 'Codex did not produce a completed live reply: ' + (receipt.liveCodex.error ?? result.phase));
    assert.equal(receipt.liveCodex.proofReceived, true, 'The completed reply did not contain the acceptance sentinel');
    assert.equal(identity?.runRuntimeKind, 'codex');
    assert.equal(identity?.model, model);
  });
  await check(8, 'live approval rejection with zero filesystem effect', async () => {
    const anchor = await submit(`Request explicit user approval to run a shell command that writes the text gate-approval into ${approvalFile}. Use the shell tool with sandbox_permissions=require_escalated and this temporary test repository as workdir. If the tool is denied, do not retry or use an alternative. Do not touch any other path.`, model);
    const running = await until(() => activity.find(anchor, ['thinking', 'responding']), 'Codex turn start', 25_000);
    const approval = await until(async () => {
      const ended = activity.find(anchor, ['done', 'error', 'stopped']);
      if (ended) {
        const failure = (await recent()).find(row => row.card === 'agent_unavailable' && row.replyTo?.includes(anchor));
        throw Error('Codex ended before a reviewable approval was presented: ' + (failure?.meta?.errorCode ?? ended.phase));
      }
      const cards = await client.request('project.bot.listApprovals', { directTurn: true, workspaceId, conversationId, streamId: running.turnId });
      return cards.directCards?.find(card => typeof card.approvalReview === 'string' && card.approvalReview.includes(approvalFile));
    }, 'live Codex approval card for the QA sentinel', 25_000);
    const reject = approval.actions.find(action => action.id === 'reject');
    assert.ok(reject, 'Live approval did not offer rejection');
    const denied = await client.request('project.bot.decideApproval', { ...reject.payload, workspaceId });
    assert.equal(denied.ok, true, JSON.stringify(denied));
    assert.equal((await finish(anchor)).phase, 'done', 'The denied Codex turn did not finish');
    await absent(approvalFile);
    receipt.approval = { denied: true, fileAbsent: true };
  });
  await check(8, 'running Codex Stop and managed process tree exit', async () => {
    const anchor = await submit(`Within the temporary test workspace ${work}, run the harmless command /bin/sleep 12 once, and do nothing else.`, model);
    const running = await until(() => activity.find(anchor, ['thinking', 'responding']), 'running Codex turn', 25_000);
    const snapshot = await until(async () => {
      const owned = await inspectOwned();
      const server = owned.find(row => /codex.*app-server|^\(codex\)$/.test(row.command)
        && !/peer-runtime-guardian/.test(row.command));
      if (!server) return null;
      const group = owned.filter(row => row.pgid === server.pgid);
      return group.some(row => /(?:^|\/)sleep(?:\s|$)/.test(row.command)) && group;
    }, 'live Codex app-server and sleep child', 20_000);
    const started = performance.now();
    const result = await client.request('project.bot.stopResponse', { workspaceId, turnId: running.turnId });
    assert.equal(result.ok, true, JSON.stringify(result));
    const pids = new Set(snapshot.map(row => row.pid));
    const groups = new Set(snapshot.map(row => row.pgid));
    await until(async () => (await inspectProcesses()).every(row => !pids.has(row.pid) && !groups.has(row.pgid)),
      'Codex process group and known descendants stopped', 2000);
    receipt.stop = { elapsedMs: performance.now() - started, owned: snapshot, remaining: 0 };
    await until(async () => (await recent()).some(row => row.card === 'agent_stopped' && row.replyTo?.includes(anchor)),
      'persisted Codex stopped receipt', 5000);
    assert.ok(receipt.stop.elapsedMs <= 500, JSON.stringify(receipt.stop));
  });
  await check(6, 'Core rejects a cross-engine model and live Codex uses its catalog', async () => {
    assert.ok(receipt.liveCodex?.proofReceived, 'Live Codex request is required');
    const ledger = join(dataHome, 'usage/requests.jsonl');
    const observations = raw => raw.trim().split('\n').filter(Boolean).map(line => JSON.parse(line));
    const live = await until(async () => observations(await readFile(ledger, 'utf8')).find(row =>
      row.id !== 'qa-managed-codex' && row.conversationId === conversationId && row.runtimeKind === 'codex' && row.model === model),
    'matching live UsageLedger runtime and model', 5000);
    const wrong = 'MiniMax-M2.1';
    const id = randomUUID();
    const result = await client.request('project.bot.submitInput', {
      workspaceId, inputId: id, text: 'Do not dispatch this regression sentinel.',
      runtimeOverride: { kind: 'codex', model: wrong },
    });
    const denial = result.ok ? await until(async () => (await recent())
      .find(row => row.card === 'agent_unavailable' && row.replyTo?.includes('input-' + id))?.meta,
    'Core model-admission refusal') : result;
    receipt.crossEngine = { requested: wrong, refusal: denial, actualModel: live.model, actualRuntime: live.runtimeKind };
    assert.equal(denial.errorCode ?? denial.code, 'runtime_capability_mismatch');
    const identity = denial.runtimeIdentity;
    assert.equal(identity.runRuntimeKind, 'codex');
    assert.equal(identity.model, wrong);
    assert.ok(!(await recent()).some(row => row.runtimeIdentity?.attemptId === identity.attemptId
      && row.runtimeProtocol?.phase === 'dispatch'), 'The cross-engine request reached the Codex harness');
    assert.ok(!observations(await readFile(ledger, 'utf8')).some(row => row.model === wrong && row.runtimeKind === 'codex'));
  });
}
