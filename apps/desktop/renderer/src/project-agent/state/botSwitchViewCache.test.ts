import assert from 'node:assert/strict';
import test from 'node:test';
import { BOT_TIMELINE_BYTES, botSwitchViewCache, boundedConversationWindow, createBotSwitchViewCache } from './botSwitchViewCache.ts';
import { beginBotSwitchAccessRead } from './botSwitchAccess.ts';
import { conversationDisplaySnapshot, createConversationPager } from './conversationPager.ts';
import { conversationReadingMemory } from './conversationReadingMemory.ts';
import type { BotAccessPolicy } from '@peer-agent/protocol';

const visit = (cache: ReturnType<typeof createBotSwitchViewCache>, workspaceId: string, conversationId = workspaceId + '-conversation') => {
  const identity = { workspaceId, conversationId };
  const slot = cache.lookup(identity) ?? cache.create(identity);
  cache.visit(slot);
  return slot;
};
const raw = (id: string, content = id) => ({ id, role: 'user', kind: 'user_input', createdAt: '2026-12-02', content });
const page = (id: string, content?: string) => conversationDisplaySnapshot({ ok: true, messages: [raw(id, content)], sourceVersion: id });
const emptyMatter = { needsYou: [], active: [], delivered: [], cancelled: [], activeCount: 0, cancelledCount: 0,
  needsYouCursor: null, activeCursor: null, cancelledCursor: null, deliveredCursor: null };

test('returning to a Bot synchronously selects its independent display snapshots', () => {
  const cache = createBotSwitchViewCache();
  const a = visit(cache, 'a');
  const latest = page('a-msg');
  a.bindPath('/a');
  a.begin('detail').commit({ path: '/a', modelOptions: [], modelViews: {} });
  a.begin('timeline').commit({ latest });
  a.begin('sessions').commit([]);
  a.begin('matter').commit(emptyMatter);
  a.begin('git').commit({ ok: true, mode: 'none', repos: [] });
  a.begin('delivery').commit({ pendingInputs: [] });
  a.begin('cards').commit([{ id: 'a-card' }]);

  const b = visit(cache, 'b');
  b.begin('timeline').commit({ latest: page('b-msg') });
  assert.equal(b.read('matter'), undefined);
  assert.equal(b.read('detail'), undefined);

  assert.equal(visit(cache, 'a'), a);
  assert.equal(a.read('timeline')?.value?.latest, latest);
  assert.equal(a.read('detail')?.value?.path, '/a');
  assert.equal(a.recent('detail', 180)?.path, '/a');
  a.expire('detail');
  assert.equal(a.recent('detail', 180), undefined);
  assert.equal(a.read('detail')?.value?.path, '/a', 'saving a profile expires reuse without removing the display');
  assert.deepEqual(a.read('sessions')?.value, []);
  assert.equal(a.read('matter')?.value, emptyMatter);
  assert.equal(a.read('git')?.value?.mode, 'none');
  assert.deepEqual(a.read('delivery')?.value?.pendingInputs, []);
  assert.equal(a.read('cards')?.value?.[0]?.id, 'a-card');
  assert.equal(cache.lookup({ workspaceId: 'a', conversationId: 'recreated' }), undefined);

  const refresh = a.begin('timeline');
  assert.equal(a.read('timeline')?.phase, 'refreshing');
  assert.equal(a.read('timeline')?.value?.latest, latest);
  refresh.fail('TEMPORARILY_UNAVAILABLE');
  assert.equal(a.read('timeline')?.phase, 'errored');
  assert.equal(a.read('timeline')?.value?.latest, latest);
});

test('late replies remain scoped and a second visit fences the older request', () => {
  const cache = createBotSwitchViewCache();
  const a = visit(cache, 'a');
  const old = a.begin('timeline');
  const b = visit(cache, 'b');
  b.begin('timeline').commit({ latest: page('b') });
  const aWork = a.begin('sessions');
  assert.equal(aWork.commit([]), true);
  assert.equal(b.read('sessions'), undefined);

  visit(cache, 'a');
  const current = a.begin('timeline');
  current.commit({ latest: page('new') });
  assert.equal(old.commit({ latest: page('old') }), false);
  old.fail('ARCHIVED');
  assert.equal(a.read('timeline')?.value?.latest.sourceVersion, 'new');
  assert.equal(b.read('timeline')?.value?.latest.sourceVersion, 'b');
});

test('limits tabs by recency, drops the anchor first, and removes evicted geometry', () => {
  const cache = createBotSwitchViewCache();
  const [a, b] = ['a', 'b', 'c', 'd'].map(id => visit(cache, id));
  const snapshot = { following: false, top: 50, anchor: { key: 'key', delta: -12, messageId: 'old' }, heights: [] };
  const bIdentity = b!.readingIdentity();
  conversationReadingMemory.save(bIdentity, snapshot);
  const pending = b!.begin('git');
  visit(cache, 'a');
  visit(cache, 'e');
  assert.deepEqual(cache.stats().map(row => row.workspaceId), ['c', 'd', 'a', 'e']);
  assert.equal(conversationReadingMemory.read(bIdentity), undefined);
  assert.equal(pending.commit({ ok: true, mode: 'none', repos: [] }), false);

  const latest = page('latest', '中'.repeat(120_000));
  const anchor = page('old', 'é'.repeat(100_000));
  const bounded = boundedConversationWindow({ latest, anchor });
  assert.deepEqual(bounded, { latest });
  assert.deepEqual(boundedConversationWindow({ latest, anchor: latest }), { latest });
  assert.equal(boundedConversationWindow({ latest: page('oversize', '中'.repeat(180_000)), anchor }), undefined);
  a!.begin('timeline').commit(bounded!);
  assert.ok(cache.stats().every(row => row.timelineBytes <= BOT_TIMELINE_BYTES && row.pages <= 2));
  assert.equal(cache.stats().find(row => row.workspaceId === 'a')?.pages, 1);
});

test('archive, deletion, rebind, scope errors and root reset clear old identity and tickets', () => {
  const cache = createBotSwitchViewCache();
  const slot = visit(cache, 'a');
  const identity = slot.readingIdentity();
  conversationReadingMemory.save(identity, { following: true, top: 120, anchor: null, heights: [] });
  slot.bindPath('/old');
  const old = slot.begin('matter');
  slot.begin('timeline').commit({ latest: page('old') });
  slot.bindPath('/new');
  assert.equal(slot.path(), '/new');
  assert.equal(slot.read('timeline'), undefined);
  assert.equal(conversationReadingMemory.read(identity), undefined);
  assert.equal(old.commit(emptyMatter), false);
  assert.notEqual(slot.readingIdentity(), identity);

  for (const code of ['ARCHIVED', 'NOT_FOUND', 'PERMISSION_REVOKED', 'UNSUPPORTED_SCHEMA', 'POLICY_UNAVAILABLE']) {
    const current = visit(cache, 'a');
    current.begin('timeline').commit({ latest: page('latest') });
    current.begin('access').fail(code);
    assert.equal(cache.get('a'), undefined);
    assert.equal(current.read('timeline'), undefined);
  }
  const current = visit(cache, 'a');
  const request = current.begin('timeline');
  cache.reset();
  assert.equal(request.commit({ latest: page('stale root') }), false);
  assert.equal(cache.stats().length, 0);
});

test('a confirmed downgrade purges the prior view and only the selected Bot can cache fresh reads', t => {
  const workspaceId = 'access-downgrade';
  t.after(() => botSwitchViewCache.evict(workspaceId));
  const slot = visit(botSwitchViewCache, workspaceId);
  const policy = (revision: number, accessLevel: BotAccessPolicy['accessLevel']) => ({
    ok: true as const, inherited: false, policy: { workspaceId, conversationId: slot.conversationId!, revision, accessLevel,
      source: 'local_ui' as const, updatedAt: '2026-12-02T00:00:00Z' },
  });
  beginBotSwitchAccessRead(slot).commit(policy(1, 'full_local'));
  slot.begin('timeline').commit({ latest: page('old') });
  const oldRead = slot.begin('sessions');
  const readingIdentity = slot.readingIdentity();
  conversationReadingMemory.save(readingIdentity, { following: false, top: 85, anchor: null, heights: [] });

  beginBotSwitchAccessRead(slot, () => true).commit(policy(2, 'ask_before_local'));
  assert.equal(botSwitchViewCache.get(workspaceId), slot);
  assert.equal(slot.read('access')?.value?.policy?.revision, 2);
  assert.equal(slot.read('timeline'), undefined);
  assert.equal(conversationReadingMemory.read(readingIdentity), undefined);
  assert.equal(oldRead.commit([]), false);
  assert.notEqual(slot.readingIdentity(), readingIdentity);
  assert.equal(slot.begin('timeline').commit({ latest: page('fresh') }), true);

  beginBotSwitchAccessRead(slot, () => false).commit(policy(3, 'restricted_local'));
  assert.equal(botSwitchViewCache.get(workspaceId), undefined);
  assert.equal(slot.read('timeline'), undefined);
  assert.equal(slot.begin('timeline').commit({ latest: page('denied') }), false);
});

test('an anchor more than two pages back opens without the latest tail and survives failed and successful revalidation', async () => {
  const initial = Array.from({ length: 280 }, (_, index) => raw(String(index)));
  let fail = false;
  let replaced = false;
  const displayed: string[][] = [];
  const ports = {
    async read({ before, limit }: { before?: string; limit: number }) {
      if (fail) return { ok: false, code: 'TEMPORARILY_UNAVAILABLE' };
      const end = before ? Number(before) : initial.length;
      const start = Math.max(0, end - limit);
      return { ok: true, messages: initial.slice(start, end), nextCursor: start ? String(start) : null, sourceVersion: String(initial.length) };
    },
    publish: ({ messages }: { messages: readonly { id: string }[] }) => displayed.push(messages.map(message => message.id)),
    onHistoryReplaced: () => { replaced = true; },
  };
  const first = createConversationPager(ports);
  await first.refresh();
  assert.equal(await first.locate('84'), true);
  const joined = first.windowFor('226')!;
  assert.equal(joined.joinLatest, true);
  assert.ok(joined.anchor?.messages.length);
  const latestIds = new Set(joined.latest.messages.map(message => message.id));
  assert.ok(joined.anchor?.messages.every(message => !latestIds.has(message.id)));
  const seed = first.windowFor('84')!;
  assert.equal(seed.latest.messages.length, 50);
  assert.equal(seed.anchor?.messages.length, 50);
  assert.ok(seed.anchor?.messages.some(message => message.id === '84'));
  assert.ok(!seed.anchor?.messages.some(message => message.id === '279'));
  assert.equal(seed.latest.sourceVersion, '280');

  const resumed = createConversationPager({ ...ports, seed });
  fail = true;
  const count = displayed.length;
  await assert.rejects(resumed.refresh(), /TEMPORARILY_UNAVAILABLE/);
  assert.equal(displayed.length, count);
  fail = false;
  initial.push(raw('280'));
  await resumed.refresh();
  assert.ok(displayed.at(-1)?.includes('84'));
  assert.ok(!displayed.at(-1)?.includes('280'));
  await resumed.older();
  assert.deepEqual(displayed.at(-1), [...new Set(displayed.at(-1))]);
  resumed.resumeLatest();
  assert.equal(displayed.at(-1)?.at(-1), '280');
  initial.length = 0;
  await resumed.refresh();
  assert.equal(replaced, true);
  assert.deepEqual(displayed.at(-1), []);
});

test('cache projection drops inline image bodies and raw tool rounds', () => {
  const snapshot = conversationDisplaySnapshot({ ok: true, messages: [{
    ...raw('legacy'),
    images: [{ id: 'image', name: 'legacy', dataUrl: 'data:image/png;base64,raw-bytes' }],
    attachments: [{ id: 'blob', name: 'ref.png', mimeType: 'image/png', kind: 'image',
      blobDigest: 'a'.repeat(64), dataUrl: 'data:image/png;base64,raw-bytes' }],
    rounds: [{ text: 'raw tool trace', toolCalls: [] }],
  }] });
  assert.doesNotMatch(JSON.stringify(snapshot), /raw-bytes|raw tool trace/);
});
