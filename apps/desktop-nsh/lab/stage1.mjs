// Round-trip the isolated Core, never the owner's daemon or a live model.
import { isolated } from './isolate.mjs';
import { seed } from './seed.mjs';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { setTimeout as wait } from 'node:timers/promises';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  copyFileSync,
  readFileSync,
  writeFileSync,
  statSync,
  existsSync,
} from 'node:fs';
import assert from 'node:assert/strict';

const { UI, CORE, F, O } = process.env;
const sha = (path) =>
  createHash('sha256').update(readFileSync(path)).digest('hex');
const metrics = {
  head: execFileSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8' }).trim(),
  coreSHA256: sha(CORE),
  uiSHA256: sha(UI),
  shots: [],
};
const saved = (box) => box.data + '/nsh-companion-state.v1.json';
const queue = (box, id) => {
  const path = box.data + '/project-runtime/' + id + '/input-queue.jsonl';
  return existsSync(path) ? readFileSync(path, 'utf8') : '';
};
const hidden = (row) => {
  assert.equal(row.windowVisible, false);
  assert.equal(row.windowFocused, false);
};
async function app(box, fn, lose = false) {
  const child = box.launch(
    UI,
    lose ? ['--lab', '--real-core', '--lose-receipt'] : [],
    { PEER_NATIVE: CORE, PEER_CORE_DAEMON: '1' },
  );
  child.stderr.pipe(process.stderr);
  const done = once(child, 'exit'),
    events = [];
  createInterface({ input: child.stdout }).on('line', (line) => {
    if (process.env.DEBUG) console.log(line);
    if (line.startsWith('{')) events.push(JSON.parse(line));
  });
  const send = (cmd) => child.stdin.write(cmd + '\n');
  async function until(test, cmd, start = cmd ? events.length : 0) {
    if (cmd) send(cmd);
    for (let i = 0; i < 1000 && child.exitCode === null; i++) {
      const found = events.slice(start).find(test);
      if (found) return found;
      await wait(10);
    }
    throw Error('missing ' + test + ' ' + JSON.stringify(events.slice(-6)));
  }
  const state = async () => {
    await wait(250);
    return until((e) => e.snapshot, 'state');
  };
  const shot = async (name) => {
    await wait(400);
    const capture = await until(
      (e) => e.shot === 'shot-' + name,
      'shot-' + name,
    );
    hidden(capture);
    assert.deepEqual([capture.width, capture.height], [2560, 1720]);
    copyFileSync(box.root + '/shot-' + name + '.png', O + '/' + name + '.png');
    metrics.shots.push(capture);
  };
  try {
    hidden(await until((e) => e.ready));
    await until((e) => e.probes > 0);
    await wait(200);
    await fn({ send, until, events, shot, state });
    hidden(await until((e) => e.windowVisible === false, 'stats'));
  } finally {
    if (child.exitCode === null && !child.signalCode) child.stdin.end('quit\n');
    assert.deepEqual(await done, [0, null]);
  }
  for (const e of events.filter((e) => e.corePid)) {
    assert.equal(
      execFileSync('/bin/ps', ['-axo', 'pid='], { encoding: 'utf8' })
        .trim()
        .split(/\s+/)
        .includes(String(e.corePid)),
      false,
    );
  }
}
async function history(box) {
  await seed(box, CORE, async (call, _, profiles) => {
    for (const p of profiles) {
      const scope = {
        workspaceId: p.workspaceId,
        conversationId: p.agentConversationId,
      };
      for (let i = 1; i <= 13; i++) {
        const inputId = crypto.randomUUID();
        await call('project.bot.submitInput', {
          ...scope,
          inputId,
          surface: 'desktop',
          text: '历史验收第 ' + i + ' 轮，请检查索引更新。',
        });
        let complete = false;
        for (let n = 0; n < 250; n++) {
          await wait(30);
          const page = await call('project.bot.readConversation', {
            ...scope,
            latest: true,
            limit: 3,
          });
          if (
            page.messages.some(
              (m) =>
                m.replyTo?.includes('input-' + inputId) &&
                m.kind === 'agent_reply',
            )
          ) {
            complete = true;
            break;
          }
        }
        assert(complete);
      }
    }
  });
  const anchor = (s) => [s.messageId, s.offsetPt];
  let original;
  await app(box, async ({ until, send, state, shot, events }) => {
    metrics.catalog = await until((e) => e.probes);
    assert(
      metrics.catalog.models
        .flat()
        .some((m) => m.reasoningEffortLevels.length > 1),
    );
    const first = await state();
    assert.equal(first.rows, 20);
    assert(first.pinned);
    send('model');
    send('draft 草稿A\\n核对索引后再提交。');
    send('attach');
    const before = await until((e) => e.prependAnchor, 'previous');
    await until((e) => e.older && e.history === 26 && !e.more);
    const after = await state();
    assert.deepEqual(anchor(after), anchor(before.prependAnchor));
    // Position the saved anchor outside the newest page before switching bots.
    send('previous');
    original = await state();
    assert.notEqual(original.messageId, after.messageId);
    assert.equal(original.offsetPt, 9);
    assert.equal(original.draft, '草稿A\n核对索引后再提交。');
    assert.equal(original.files.length, 1);
    assert.equal(events.filter((e) => e.older).length, 1);
    await shot('s1-paper-chat-paged');
    send('picker');
    await shot('s1-paper-engine-picker');
    send('theme');
    await shot('s1-obsidian-engine-picker');
    send('picker');
    await shot('s1-obsidian-chat-paged');
    await until((e) => e.bot && e.bot !== original.snapshot, 'away');
    await wait(220);
    send('draft 草稿B');
    await until((e) => e.older, 'previous');
    const other = await state();
    assert.equal(other.draft, '草稿B');
    assert.equal(other.files.length, 0);
    await until((e) => e.bot === original.snapshot, 'return');
    const restored = await state();
    assert.deepEqual(anchor(restored), anchor(original));
    assert.equal(restored.pinned, false);
    assert.equal(restored.draft, original.draft);
    metrics.history = {
      first,
      original,
      other,
      restored,
      before: before.prependAnchor,
      after,
      prependDriftPt: after.offsetPt - before.prependAnchor.offsetPt,
    };
  });
  assert.equal(statSync(saved(box)).mode & 0o777, 0o600);
  const st = JSON.parse(readFileSync(saved(box)));
  assert.equal(st.schemaVersion, 1);
  assert.equal(st.lastActiveBotId, original.snapshot);
  assert.equal(st.theme, 'obsidian');
  assert.deepEqual(st.windowSize, [1280, 860]);
  assert.equal(
    st.bots[original.snapshot].preferredModelId,
    metrics.catalog.models[0][0].id,
  );
  await app(box, async ({ until, send, state }) => {
    const restored = await state();
    assert.deepEqual(anchor(restored), anchor(original));
    assert.equal(restored.pinned, false);
    assert.equal(restored.draft, original.draft);
    assert.equal(restored.snapshot, original.snapshot);
    assert.equal(restored.rows, 26);
    assert.deepEqual(restored.files, original.files);
    assert.equal(restored.effort, original.effort);
    assert(restored.dark);
    await until((e) => e.stream > 10, 'compose-submit');
    const streaming = await state();
    assert.deepEqual(anchor(streaming), anchor(original));
    assert(streaming.fresh && !streaming.pinned);
    assert(box.receivedImage());
    const submitted = queue(box, original.snapshot)
      .trim()
      .split('\n')
      .map((line) => JSON.parse(line))
      .at(-1);
    assert.equal(
      submitted.runtimeOverride.instanceId,
      st.bots[original.snapshot].preferredRuntimeId,
    );
    assert.equal(submitted.runtimeOverride.effort, restored.effort);
    metrics.submittedBinding = submitted.runtimeOverride;
    const stop = await until(
      (e) => e.rpc === 'project.bot.stopResponse',
      'stop',
    );
    assert(stop.ok);
    await wait(400);
    send('latest');
    await wait(450);
    const end = await state();
    assert(end.pinned && !end.fresh && !end.waiting);
    metrics.restart = {
      restored,
      streaming,
      stop,
      end,
      imageOnWire: box.receivedImage(),
    };
  });
}
if (!process.argv[2] || process.argv[2] === 'history') await isolated(history);
async function chaos(box, committed) {
  const id = await seed(box, CORE, async (_, p) => p.workspaceId);
  await app(
    box,
    async ({ until, send, events, state }) => {
      const { corePid } = events.find((e) => e.generation === 1 && e.daemon);
      assert.equal(
        JSON.parse(readFileSync(box.data + '/core-daemon.json')).pid,
        corePid,
      );
      send('draft 离线核对');
      if (!committed) process.kill(corePid, 'SIGSTOP');
      let operation;
      try {
        operation = (await until((e) => e.enqueued, 'compose-submit')).enqueued;
        if (committed) await until((e) => e.heldReceipt === operation);
        const file = JSON.parse(readFileSync(saved(box)));
        assert.equal(file.bots[id].pendingOperations[0].operationId, operation);
        assert.equal(file.bots[id].draftText, '离线核对');
      } finally {
        process.kill(corePid, 'SIGKILL');
      }
      await until(
        (e) =>
          e.rpc === 'project.bot.submitInput' && e.reason === 'OutcomeUnknown',
      );
      await until((e) => e.generation === 2);
      const receipt = await until((e) => e.operationId === operation);
      assert.equal(receipt.reconciled, committed);
      await wait(600);
      const end = await state();
      assert.equal(end.pending, committed ? 0 : 1);
      if (committed) assert(end.queued > 0 || end.rows > 0);
      assert.equal(end.draft, committed ? '' : '离线核对');
      const writes = events.filter(
        (e) => e.rpc === 'project.bot.submitInput',
      ).length;
      assert.equal(writes, 1);
      const savedRows = queue(box, id)
        .split('\n')
        .filter((row) => row.includes(operation)).length;
      assert.equal(savedRows, Number(committed));
      metrics[committed ? 'committed' : 'uncommitted'] = {
        receipt,
        end,
        writes,
        savedRows,
        outcome: 'OutcomeUnknown',
      };
    },
    committed,
  );
}
async function cards(box, landed) {
  const id = await seed(box, CORE, async (_, p) => p.workspaceId);
  const fixture = box.launch(F, ['dirty']);
  fixture.stdout.resume();
  assert.deepEqual(await once(fixture, 'exit'), [0, null]);
  const git = (...args) =>
    execFileSync('/usr/bin/git', args, {
      cwd: box.root + '/studio',
      env: { HOME: box.root, PATH: '/usr/bin:/bin', GIT_CONFIG_NOSYSTEM: '1' },
      encoding: 'utf8',
    }).trim();
  const base = 'PeerAgent/rc-55-train';
  const target = git('rev-parse', 'HEAD');
  const head = git('worktree', 'list', '--porcelain')
    .match(/^HEAD .+$/gm)[1]
    .slice(5);
  if (landed) git('update-ref', 'refs/heads/' + base, head);
  const dirty = git('status', '--porcelain');
  await app(box, async ({ until, send, events, shot, state }) => {
    const first = (await until((e) => e.handoff)).handoff;
    assert(first.branchMismatch);
    assert.equal(first.dirtySummary.trackedModified, 8);
    if (landed) assert.equal(first.status, 'already_landed');
    else if (!first.stoppedReason) {
      const paused = await until((e) => e.action === 'merge_now', 'merge_now');
      assert.equal(paused.stoppedReason, 'target_branch_mismatch');
      await until((e) => e.handoff?.stoppedReason === 'target_branch_mismatch');
    } else assert.equal(first.stoppedReason, 'target_branch_mismatch');
    assert.equal(box.posts(), 0);
    assert.equal(queue(box, id), '');
    if (!landed) {
      metrics.decisions = [];
      for (const choice of ['reject', 'allow']) {
        const start = events.length;
        const card = await until((e) => e.approval, 'review');
        assert.equal(card.approval, 'local.file.write');
        const before = queue(box, id);
        assert(before.length > 0);
        const posts = box.posts();
        if (choice === 'reject') {
          await shot('s1-paper-approval-handoff');
          send('theme');
          await shot('s1-obsidian-approval-handoff');
        }
        const result = await until(
          (e) => e.rpc === 'project.bot.decideApproval',
          choice,
        );
        assert(result.ok);
        await until(
          (e) => e.history === (choice === 'reject' ? 2 : 4),
          null,
          start,
        );
        assert.equal(queue(box, id), before);
        const followups = box.requests.slice(posts);
        assert.equal(followups.length, box.posts() - posts);
        assert.equal(
          followups.filter((r) => r.review && r.answered).length,
          1,
          'one existing tool continuation',
        );
        assert(
          followups.every((r) => r.wake || (r.review && r.answered)),
          'no new foreground request',
        );
        assert.equal(
          existsSync(box.root + '/studio/check.md'),
          choice === 'allow',
        );
        metrics.decisions.push({
          choice,
          result,
          queueDelta: 0,
          toolContinuations: 1,
          backgroundWakes: followups.filter((r) => r.wake).length,
          unauthorizedForegroundPosts: 0,
        });
      }
      await state();
      await wait(800);
    }
    const before = queue(box, id),
      posts = box.posts();
    const action = landed ? 'mark_already_landed' : 'merge_to_base_branch';
    const result = await until((e) => e.action === action, action);
    assert.equal(result.status, landed ? 'closed_external' : 'delivered');
    assert(result.handled);
    await wait(650);
    assert.equal(queue(box, id), before);
    assert.equal(box.posts(), posts);
    assert.equal(
      JSON.parse(readFileSync(saved(box))).bots[id].pendingOperations.length,
      0,
    );
    assert.equal(git('rev-parse', 'HEAD'), target);
    assert.equal(git('rev-parse', base), head);
    assert.equal(
      git('status', '--porcelain')
        .split('\n')
        .filter((l) => !l.includes('check.md'))
        .join('\n'),
      dirty,
    );
    metrics[action] = {
      initial: first.status,
      branchMismatch: first.branchMismatch,
      dirtySummary: first.dirtySummary,
      result,
      queueDelta: 0,
      unauthorizedModelPosts: 0,
    };
  });
}
if (!process.argv[2] || process.argv[2] === 'chaos')
  for (const committed of [false, true])
    await isolated((b) => chaos(b, committed));
if (!process.argv[2] || process.argv[2] === 'cards')
  for (const landed of [false, true]) await isolated((b) => cards(b, landed));
if (!process.argv[2])
  writeFileSync(
    O + '/s1-e2e-metrics.json',
    JSON.stringify(metrics, null, 2) + '\n',
  );
console.log(JSON.stringify(metrics));
