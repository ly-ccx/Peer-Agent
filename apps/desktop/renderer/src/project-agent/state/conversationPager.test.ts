import assert from 'node:assert/strict';
import test from 'node:test';
import { conversationDisplaySnapshot, createConversationPager } from './conversationPager.ts';
import { ConversationTransientError } from './conversationTransient.ts';

test('unchanged refresh retains historical message identity but publishes a changed source status', async () => {
  let raw = { id: 'reply', role: 'assistant', kind: 'agent_reply', content: 'actual reply', createdAt: '2026-01-01',
    sources: ['s'], meta: { sessionStates: [{ sessionId: 's', status: 'running' }] } };
  const snapshots: { messages: readonly import('./botConversationState').BotChatMessage[] }[] = [];
  const pager = createConversationPager({ read: async () => ({ ok: true, messages: [structuredClone(raw)] }), publish: value => snapshots.push(value) });
  await pager.refresh(); await pager.refresh();
  assert.equal(snapshots[0]!.messages, snapshots[1]!.messages);
  raw = { ...raw, meta: { sessionStates: [{ sessionId: 's', status: 'cancelled' }] } };
  await pager.refresh();
  assert.notEqual(snapshots[1]!.messages[0], snapshots[2]!.messages[0]);
});

test('a repeated process sidecar cannot hide a gap in the latest message window', async () => {
  const at = '2026-01-01T00:00:00Z';
  const reply = (id: string) => ({ id, role: 'assistant', kind: 'agent_reply', createdAt: at, content: id });
  const process = { id: 'shared-process', role: 'assistant', kind: 'agent_turn', createdAt: at };
  let current = false;
  let shown: string[] = [];
  const pager = createConversationPager({
    read: async ({ before }) => {
      if (!current) return { ok: true, messages: [reply('earlier'), process] };
      if (before === 'latest') return { ok: true, messages: [reply('earlier'), reply('between')] };
      return { ok: true, messages: [reply('latest'), process], nextCursor: 'latest' };
    },
    publish: ({ messages }) => { shown = messages.filter(message => message.kind === 'agent_reply').map(message => message.id); },
  });
  await pager.refresh();
  current = true;
  await pager.refresh();
  assert.deepEqual(shown, ['earlier', 'between', 'latest']);
});

test('latest host refresh retires a disappeared confirmation while preserving loaded history and real system messages', async () => {
  let shown = true;
  let snapshot: Parameters<Parameters<typeof createConversationPager>[0]['publish']>[0];
  const pager = createConversationPager({ read: async params => ({ ok: true, nextCursor: params.before ? null : 'new', messages: params.before
    ? [{ id: 'old', role: 'user', content: '历史', createdAt: '1' }]
    : [{ id: 'new', role: 'assistant', kind: 'system_card', content: '持久化记录', createdAt: '2' }, ...(shown ? [{
      id: 'card:confirm_result:s', role: 'assistant', kind: 'system_card', cards: [{ cardId: 'card:confirm_result:s', kind: 'confirm_result', content: '结果', actions: [] }],
    }] : [])] }), publish: value => { snapshot = value; } });
  await pager.refresh(); await pager.older(); assert.equal(snapshot!.messages.length, 3);
  shown = false; await pager.refresh();
  assert.deepEqual(snapshot!.messages.map(message => message.id), ['old', 'new']);
});

test('10000-message conversation opens its tail, prepends older pages and keeps new replies', async () => {
  const history = Array.from({ length: 10000 }, (_, n) => ({ id: `m-${n}`, role: 'user', content: String(n), createdAt: new Date(0).toISOString() }));
  const requests: unknown[] = [];
  let snapshot: Parameters<Parameters<typeof createConversationPager>[0]['publish']>[0];
  const pager = createConversationPager({
    read: async params => {
      requests.push(params);
      const end = params.before ? history.findIndex(message => message.id === params.before) : history.length;
      const start = Math.max(0, end - params.limit);
      return { ok: true, messages: history.slice(start, end), nextCursor: start > 0 ? history[start]!.id : null };
    },
    publish: value => { snapshot = value; },
  });
  await pager.refresh();
  assert.equal(requests.length, 1);
  assert.equal(snapshot!.messages[0]!.id, 'm-9950');
  assert.equal(snapshot!.messages.at(-1)!.id, 'm-9999');
  await pager.older();
  assert.equal(snapshot!.messages[0]!.id, 'm-9900');
  history.push({ id: 'new-reply', role: 'assistant', content: 'actual reply', createdAt: new Date(10000 * 1000).toISOString() });
  await pager.refresh();
  assert.equal(snapshot!.messages[0]!.id, 'm-9900');
  assert.equal(snapshot!.messages.at(-1)!.id, 'new-reply');
  await pager.locate('m-9850');
  assert.equal(snapshot!.messages[0]!.id, 'm-9850');
  assert.equal(new Set(snapshot!.messages.map(message => message.id)).size, snapshot!.messages.length);
});

test('failed older page preserves cursor for retry and stopping drops an in-flight page', async () => {
  let calls = 0, fail = true, publishCount = 0;
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const pager = createConversationPager({ read: async params => {
    calls += 1;
    if (params.before && fail) return { ok: false };
    if (calls === 3) await gate;
    return { ok: true, messages: [{ id: params.before ? 'old' : 'new', role: 'user' }], nextCursor: params.before ? null : 'new' };
  }, publish: () => { publishCount += 1; } });
  await pager.refresh();
  await assert.rejects(pager.older());
  fail = false;
  const pending = pager.older();
  await Promise.resolve();
  pager.stop(); release(); await pending;
  assert.equal(publishCount, 1);
  await pager.refresh();
  assert.equal(calls, 3);
});

test('a burst larger than one page bridges every new message and retries a failed bridge atomically', async () => {
  const history = Array.from({ length: 500 }, (_, n) => ({ id: `m-${n}`, role: 'user', content: String(n), createdAt: new Date(n * 1000).toISOString() }));
  let fail = false;
  let snapshot: Parameters<Parameters<typeof createConversationPager>[0]['publish']>[0];
  const pager = createConversationPager({ read: async params => {
    if (params.before && fail) { fail = false; return { ok: false }; }
    const end = params.before ? history.findIndex(m => m.id === params.before) : history.length;
    const start = Math.max(0, end - params.limit);
    const messages: Record<string, unknown>[] = history.slice(start, end);
    if (!params.before) messages.push({ id: 'projected-card', role: 'assistant', kind: 'system_card' });
    return { ok: true, messages, nextCursor: start > 0 ? history[start]!.id : null };
  }, publish: value => { snapshot = value; } });
  await pager.refresh();
  history.push(...Array.from({ length: 110 }, (_, i) => { const n = i + 500; return { id: `m-${n}`, role: 'user', content: String(n), createdAt: new Date(n * 1000).toISOString() }; }));
  fail = true;
  await assert.rejects(pager.refresh());
  assert.equal(snapshot!.messages.filter(m => m.id !== 'projected-card').at(-1)!.id, 'm-499', 'failed bridge must not publish a partial gap');
  await pager.refresh();
  assert.deepEqual(snapshot!.messages.map(m => m.id), [...history.slice(450).map(m => m.id), 'projected-card']);
  await pager.older();
  assert.deepEqual(snapshot!.messages.map(m => m.id), [...history.slice(400).map(m => m.id), 'projected-card']);
});

test('latest decision stamp closes old question controls already retained in an older page', async () => {
  let active: string | null = 'old';
  let snapshot: Parameters<Parameters<typeof createConversationPager>[0]['publish']>[0];
  const old = { id: 'old', kind: 'agent_reply', role: 'assistant', content: 'Old decision', createdAt: '1', cards: [
    { cardId: 'card:question:reply:old', kind: 'question', content: 'Old choice', actions: [{ id: 'answer' }] },
    { cardId: 'card:approval:permission', kind: 'approval', content: 'Real permission', actions: [{ id: 'allow' }] },
  ] };
  const pager = createConversationPager({ read: async params => ({ ok: true, activeReplyQuestionId: active,
    nextCursor: params.before ? null : 'tail', messages: params.before ? [old] : [{ id: 'tail', role: 'user', content: 'Tail', createdAt: '2' }] }), publish: value => { snapshot = value; } });
  await pager.refresh(); await pager.older();
  assert.equal(snapshot!.messages[0]!.cards[0]!.resolvedState, undefined);
  active = null; await pager.refresh();
  assert.equal(snapshot!.messages[0]!.cards[0]!.resolvedState, 'resolved');
  assert.equal(snapshot!.messages[0]!.cards[0]!.actions?.length, 0);
  assert.equal(snapshot!.messages[0]!.cards[1]!.actions?.length, 1, 'question retirement cannot resolve permissions');
});


test('restoring a reading checkpoint is bounded and can be continued without restarting at the newest page', async () => {
  const history = Array.from({ length: 1000 }, (_, index) => ({ id: `m-${index}`, role: 'user', content: String(index), createdAt: '2026-10-23' }));
  let reads = 0;
  const pager = createConversationPager({ read: async params => {
    reads++; const end = params.before ? Number(params.before) : history.length, start = Math.max(0, end - params.limit);
    return { ok: true, messages: history.slice(start, end), nextCursor: start ? String(start) : null };
  }, publish() {} });
  await pager.refresh(); assert.equal(await pager.locate('m-650', 4), false); assert.equal(reads, 5);
  assert.equal(await pager.locate('m-650', 4), true); assert.equal(reads, 7);
  assert.equal(await pager.locate('m-100', 4, () => false), false); assert.equal(reads, 7);
});

test('a large refresh pauses at four pages, preserves the published window and resumes without a gap', async () => {
  const { ConversationCatchUpRequired, CONVERSATION_REFRESH_PAGE_BUDGET } = await import('./conversationPager.ts');
  const history = Array.from({ length: 100 }, (_, n) => ({ id: `m-${n}`, role: 'user', content: String(n), createdAt: '2026-10-24' }));
  let reads = 0, snapshot: Parameters<Parameters<typeof createConversationPager>[0]['publish']>[0];
  const pager = createConversationPager({ read: async params => {
    reads++; const end = params.before ? Number(params.before) : history.length, start = Math.max(0, end - params.limit);
    return { ok: true, messages: history.slice(start, end), nextCursor: start ? String(start) : null };
  }, publish: value => { snapshot = value; } });
  await pager.refresh();
  history.push(...Array.from({ length: 300 }, (_, i) => ({ id: `m-${i + 100}`, role: 'user', content: String(i + 100), createdAt: '2026-10-24' })));
  const before = reads;
  await assert.rejects(pager.refresh(), ConversationCatchUpRequired);
  assert.equal(reads - before, CONVERSATION_REFRESH_PAGE_BUDGET);
  assert.equal(snapshot!.messages.at(-1)?.id, 'm-99');
  const continued = reads;
  await pager.refresh();
  assert.ok(reads - continued <= CONVERSATION_REFRESH_PAGE_BUDGET);
  assert.deepEqual(snapshot!.messages.map(row => row.id), history.slice(50).map(row => row.id));
  await pager.older();
  assert.deepEqual(snapshot!.messages.map(row => row.id), history.map(row => row.id));
});

test('read fences and an inactive snapshot publish together with the canonical reply', async () => {
  let finish!: () => void;
  const gate = new Promise<void>(resolve => { finish = resolve; });
  const snapshots: Parameters<Parameters<typeof createConversationPager>[0]['publish']>[0][] = [];
  const pager = createConversationPager({ read: async () => {
    await gate;
    return { ok: true, activity: null, activityRevision: 4,
      messages: [{ id: 'final', kind: 'agent_reply', content: '正式回复' }] };
  }, publish: snapshot => snapshots.push(snapshot) });
  const pending = pager.refresh();
  await Promise.resolve();
  assert.equal(snapshots.length, 0, 'the read must not publish activity separately');
  finish(); await pending;
  assert.equal(snapshots.length, 1);
  assert.equal(snapshots[0]!.activity, null);
  assert.equal(snapshots[0]!.activityRevision, 4);
  assert.equal(snapshots[0]!.messages[0]!.content, '正式回复');
});

test('a failed refresh retains the last published pending input and its canonical successor replaces it', async () => {
  const receipt = { inputId: 'question', text: '?', createdAt: '2026-12-02T08:00:00.000Z',
    threadTarget: { kind: 'main_chat' }, surface: 'desktop' } as const;
  let phase: 'queued' | 'unavailable' | 'committed' = 'queued';
  const snapshots: Parameters<Parameters<typeof createConversationPager>[0]['publish']>[0][] = [];
  const pager = createConversationPager({
    read: async () => {
      if (phase === 'unavailable') return { ok: false, pendingInputsErrorCode: 'CORRUPT_INPUT_CURSOR' };
      if (phase === 'queued') return { ok: true, pendingInputs: [receipt], messages: [] };
      return { ok: true, pendingInputs: [], messages: [{ id: 'input-question', inputId: 'question',
        content: '?', createdAt: receipt.createdAt, role: 'user', kind: 'user_input' }] };
    },
    publish: next => snapshots.push(next),
  });
  await pager.refresh();
  phase = 'unavailable';
  await assert.rejects(pager.refresh());
  assert.equal(snapshots.length, 1);
  assert.deepEqual(snapshots[0]!.pendingInputs, [receipt]);
  phase = 'committed';
  await pager.refresh();
  assert.deepEqual(snapshots[1]!.pendingInputs, []);
  assert.equal(snapshots[1]!.messages[0]?.id, 'input-question');
});

test('conditional tail keeps the same rows on unchanged and applies a multi-page delta at its original base', async () => {
  const at = '2026-12-02T08:00:00.000Z';
  const reply = (id: string) => ({ id, role: 'assistant', kind: 'agent_reply', content: id, createdAt: at });
  const requests: unknown[] = [];
  const published: Parameters<Parameters<typeof createConversationPager>[0]['publish']>[0][] = [];
  const responses = [
    { ok: true, sourceVersion: 'v1', messages: [reply('tail')], nextCursor: 'tail' },
    { ok: true, status: 'unchanged', sourceVersion: 'v1', pendingInputs: [] },
    { ok: true, status: 'delta', sourceVersion: 'v2', baseSourceVersion: 'v1', hasMore: true, nextCursor: 'v2.74', messages: [reply('append-1')] },
    { ok: true, status: 'delta', sourceVersion: 'v2', baseSourceVersion: 'v1', hasMore: false, nextCursor: null, messages: [reply('append-2')] },
    { ok: false, code: 'BACKGROUND_VERSION_CHANGED', availability: 'version_changed' },
    { ok: true, status: 'refresh', sourceVersion: 'v3', messages: [reply('rewritten')] },
  ] as const;
  let offset = 0;
  const pager = createConversationPager({
    read: async params => {
      requests.push(params);
      return responses[offset++]!;
    },
    publish: value => published.push(value),
  });
  await pager.refresh();
  await pager.refresh();
  assert.strictEqual(published[1]!.messages, published[0]!.messages);
  assert.equal(published[1]!.unchanged, true);
  assert.deepEqual(published[1]!.pendingInputs, []);
  await pager.refresh();
  assert.deepEqual(requests.slice(1), [
    { latest: true, limit: 50, sourceVersion: 'v1' },
    { latest: true, limit: 50, sourceVersion: 'v1' },
    { latest: true, limit: 50, sourceVersion: 'v1', deltaCursor: 'v2.74' },
  ]);
  assert.equal(published.length, 3);
  assert.deepEqual(published[2]!.messages.map(message => message.id), ['tail', 'append-1', 'append-2']);
  assert.strictEqual(published[2]!.messages[0], published[0]!.messages[0]);
  assert.equal(pager.windowFor()?.latest.nextCursor, 'tail');
  await assert.rejects(pager.refresh(), /BACKGROUND_VERSION_CHANGED/);
  assert.equal(pager.windowFor()?.latest.sourceVersion, 'v2');
  await pager.refresh();
  assert.deepEqual(published.at(-1)?.messages.map(message => message.id), ['rewritten']);
  assert.equal(pager.windowFor()?.latest.sourceVersion, 'v3');
});

test('a delta for another base and a conditional response after disposal are discarded', async () => {
  let finish: (() => void) | undefined;
  const messages = [{ id: 'original', role: 'user', content: 'old' }];
  let calls = 0, commits = 0;
  const pager = createConversationPager({
    read: async () => {
      if (++calls === 1) return { ok: true, messages, sourceVersion: 'v1' };
      if (calls === 2) return { ok: true, status: 'delta', sourceVersion: 'v2', baseSourceVersion: 'foreign', messages };
      await new Promise<void>(resolve => { finish = resolve; });
      return { ok: true, status: 'unchanged', sourceVersion: 'v1' };
    },
    publish: () => { commits++; },
  });
  await pager.refresh();
  await assert.rejects(pager.refresh(), /delta did not match/);
  const pending = pager.refresh();
  await Promise.resolve();
  pager.stop();
  finish?.();
  await pending;
  assert.equal(commits, 1);
});

test('an append-only conditional fallback preserves an anchor more than five pages back until Core reports a rewrite', async () => {
  const rows = (start: number, count: number) => Array.from({ length: count }, (_, offset) => {
    const id = `m-${start + offset}`;
    return { id, role: 'assistant', kind: 'agent_reply', content: id, createdAt: '2026-12-02T08:00:00.000Z' };
  });
  const anchor = conversationDisplaySnapshot({ ok: true, messages: rows(50, 50), nextCursor: 'm-50', sourceVersion: 'anchor' });
  const latest = conversationDisplaySnapshot({ ok: true, messages: rows(350, 50), nextCursor: 'm-350', sourceVersion: 'v1' });
  const requests: unknown[] = [];
  const published: Parameters<Parameters<typeof createConversationPager>[0]['publish']>[0][] = [];
  const responses = [
    { ok: true, messages: rows(351, 50), nextCursor: 'm-351', sourceVersion: 'v2' },
    // The public tail can be identical even when older canonical history was rewritten.
    { ok: true, status: 'refresh', messages: rows(351, 50), nextCursor: 'm-351', sourceVersion: 'v3' },
  ] as const;
  const pager = createConversationPager({ seed: { anchor, latest }, read: async request => {
    requests.push(request);
    return responses[requests.length - 1]!;
  }, publish: value => published.push(value) });

  await pager.refresh();
  assert.strictEqual(published[0]!.messages, anchor.messages);
  assert.equal(published[0]!.detached, true);
  assert.equal(published[0]!.historyReplaced, undefined);
  assert.equal(pager.windowFor('m-75')?.anchor?.nextCursor, 'm-50');
  assert.equal(pager.latestMessageId(), 'm-400');
  assert.deepEqual(requests, [{ latest: true, limit: 50, sourceVersion: 'v1' }]);

  await pager.refresh();
  assert.equal(published[1]!.detached, false);
  assert.equal(published[1]!.historyReplaced, true);
  assert.equal(pager.windowFor('m-75')?.anchor, undefined);
  assert.equal(published[1]!.messages[0]?.id, 'm-351');
});

test('rebuilding and version changes stay transient while a damaged read is a hard failure', async () => {
  const cases = [
    { ok: false, code: 'INTERACTION_MODEL_REBUILDING', availability: 'rebuilding' as const, pendingInputsAvailability: 'rebuilding' as const, pendingInputsErrorCode: 'INPUT_QUEUE_UNAVAILABLE' },
    { ok: false, code: 'BACKGROUND_VERSION_CHANGED', availability: 'version_changed' as const },
    { ok: false, code: 'VERSION_CHANGED' },
  ];
  for (const result of cases) {
    const pager = createConversationPager({ read: async () => result, publish: () => {} });
    await assert.rejects(pager.refresh(), (error: unknown) => {
      assert.ok(error instanceof ConversationTransientError);
      assert.equal(error.message, result.code);
      assert.equal(error.availability, result.availability ?? 'version_changed');
      return true;
    });
  }
  const damaged = createConversationPager({
    read: async () => ({ ok: false, code: 'HISTORY_CORRUPT', availability: 'damaged' as const }),
    publish: () => {},
  });
  await assert.rejects(damaged.refresh(), (error: unknown) => {
    assert.equal(error instanceof ConversationTransientError, false);
    assert.match((error as Error).message, /HISTORY_CORRUPT/);
    return true;
  });
});

test('three older pages, switch away and back, then scroll down through 9871 to 9999 without a gap', async () => {
  const rows = Array.from({ length: 10_000 }, (_, i) => ({ id: String(i), role: 'user', content: String(i), createdAt: '2026-12-12' }));
  let ids: string[] = [], detached = false, reads = 0;
  const ports = {
    read: async ({ before, limit }: { before?: string; limit: number }) => {
      reads++;
      const end = before ? Number(before) : rows.length;
      const start = Math.max(0, end - limit);
      return { ok: true, messages: rows.slice(start, end), nextCursor: start ? String(start) : null };
    },
    publish(snapshot: { messages: readonly { id: string }[]; detached: boolean }) {
      ids = snapshot.messages.map(message => message.id);
      detached = snapshot.detached;
    },
  };
  const first = createConversationPager(ports);
  await first.refresh();
  for (let n = 0; n < 3; n++) await first.older();
  const seed = first.windowFor('9847')!;
  first.stop();
  const resumed = createConversationPager({ ...ports, seed });
  await resumed.refresh();
  assert.equal(detached, true);
  assert.equal(ids.at(-1), '9871');
  const before = reads;
  await Promise.all([resumed.newer(), resumed.newer()]);
  assert.equal(reads - before, 2);
  assert.equal(detached, false);
  assert.deepEqual(ids, rows.slice(9822).map(row => row.id));
  await resumed.older();
  assert.deepEqual(ids, rows.slice(9800).map(row => row.id));
  assert.equal(ids.at(-1), '9999');
});
