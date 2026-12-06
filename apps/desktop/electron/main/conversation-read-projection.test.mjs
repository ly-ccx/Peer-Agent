import test from 'node:test';
import assert from 'node:assert/strict';
import { createConversationReadProjection } from './conversation-read-projection.mjs';
const child = {id:'child',role:'work_session',workspaceId:'w',delegation:{sessionId:'s'},effort:'high',modelProviderId:'old'};
const frozen = {planId:'p',conversationId:'child',delegationOrigin:{workspaceId:'w',sessionId:'s',modelSelection:{worker:{modelProviderId:'worker',reasoningEffort:'max'},verifier:{modelProviderId:'verifier',reasoningEffort:'low'}}}};
function read(conversation=child, plan=frozen) {
  return createConversationReadProjection({conversationStore:{getConversation:()=>conversation},goalPlanStore:{listPlansByConversation:()=>[{planId:'p'}],getPlan:()=>plan},llmConfigStore:{listProviders:()=>[]}})('child');
}
test('legacy child metadata is projected from frozen worker, without rewriting preferences or borrowing verifier effort',()=>{
  assert.deepEqual(read().meta,{...child,modelProviderId:'worker',effort:'max'});
  assert.equal(child.effort,'high');
  assert.equal(read(child,{...frozen,delegationOrigin:{...frozen.delegationOrigin,modelSelection:{worker:{modelProviderId:'worker'}}}}).meta.effort,'default');
  assert.deepEqual(read().window,[]);
  assert.equal(read().hasMore,false);
});
test('ordinary conversations, absent snapshots and foreign task identities retain their own preference',()=>{
  assert.equal(read({...child,role:'project_agent'}).meta.effort,'high');
  for(const plan of [null,{...frozen,conversationId:'foreign'}, {...frozen,delegationOrigin:{...frozen.delegationOrigin,workspaceId:'other'}}, {...frozen,delegationOrigin:{...frozen.delegationOrigin,sessionId:'other'}}]) assert.deepEqual(read(child,plan).meta,child);
});

test('context accounting follows the frozen worker window, retaining occupied-token truth',()=>{
  const snapshot={version:1,contextWindow:100,inputBudget:100,compactionThresholdTokens:80,percent:24,authoritativeInputTokens:24};
  const projection=createConversationReadProjection({conversationStore:{getConversation:()=>({...child,contextSnapshot:snapshot})},
    goalPlanStore:{listPlansByConversation:()=>[{planId:'p'}],getPlan:()=>frozen},
    llmConfigStore:{listProviders:()=>[{id:'old',contextWindow:100},{id:'worker',contextWindow:200}]}});
  const view=projection('child');assert.equal(view.meta.modelProviderId,'worker');assert.equal(view.meta.contextSnapshot.contextWindow,200);
  assert.equal(view.meta.contextSnapshot.percent,12);assert.equal(view.meta.contextSnapshot.authoritativeInputTokens,24);assert.equal(snapshot.contextWindow,100);
  assert.equal(Object.hasOwn(view.meta,'messages'),false);
});

test('committed Bot notifications read a bounded tail of a 21 MiB conversation', async t => {
  const fs = (await import('node:fs')).default;
  const path = (await import('node:path')).default;
  const { tmpdir } = await import('node:os');
  const { syncBuiltinESMExports } = await import('node:module');
  const { createConversationStore } = await import('@peer-agent/conversation-store');
  const { createConversationNotificationReader } = await import('./conversation-read-projection.mjs');
  const storeDir = fs.mkdtempSync(path.join(tmpdir(), 'peer-notification-tail-'));
  t.after(() => fs.rmSync(storeDir, { recursive: true, force: true }));
  const store = createConversationStore({ storeDir });
  const at = '2026-12-01T01:00:00.000Z';
  const meta = id => ({ id, role: 'project_agent', title: id, contentRevision: 25, createdAt: at, updatedAt: at });
  const message = (id, content) => ({ id, role: 'assistant', kind: 'agent_reply', createdAt: at, content, meta: { surfacing: {} } });
  const ids = Array.from({ length: 200 }, (_, index) => 'bot-' + index);
  fs.writeFileSync(path.join(storeDir, 'index.jsonl'), ids.map(id => JSON.stringify(meta(id))).join('\n') + '\n');
  const file = path.join(storeDir, 'bot-0.jsonl');
  for (const id of ids.slice(1)) fs.writeFileSync(path.join(storeDir, id + '.jsonl'), JSON.stringify(message('short', 'short')) + '\n');
  for (let index = 0; index < 22; index++) fs.appendFileSync(file, JSON.stringify(message('old-' + index, 'x'.repeat(1024 * 1024))) + '\n');
  for (const id of ['first', 'second', 'third', 'active']) fs.appendFileSync(file, JSON.stringify(message(id, '末尾')) + '\n');
  fs.writeFileSync(path.join(storeDir, 'bot-0.stream.json'), JSON.stringify({ version: 1, conversationId: 'bot-0', messageId: 'active', patch: { content: 'stream' } }));

  // Measure the original strict whole-history call on exactly the same fixture.
  const baselineStart = performance.now();
  const expected = store.getPersistedConversationHistory('bot-0').messages.slice(-3);
  const baseline = performance.now() - baselineStart;
  const originalRead = fs.readSync;
  let bytes = 0;
  t.mock.method(fs, 'readSync', (...args) => {
    const read = originalRead(...args);
    bytes += read;
    return read;
  });
  syncBuiltinESMExports(); t.after(() => { t.mock.restoreAll(); syncBuiltinESMExports(); });
  const read = createConversationNotificationReader(store);
  const started = performance.now();
  const received = read('bot-0');
  const elapsed = performance.now() - started;
  assert.deepEqual(received, expected);
  assert.deepEqual(received.map(row => row.id), ['first', 'second', 'third']);
  assert.ok(elapsed < 15, 'notification projection took ' + elapsed.toFixed(2) + ' ms');
  assert.ok(bytes <= 512 * 1024 + 4096, 'notification history byte limit');
  t.diagnostic('22 MiB transcript and 200 conversations, full ' + baseline.toFixed(2) + ' ms, tail ' + elapsed.toFixed(2) + ' ms, observed ' + bytes + ' read bytes');
});
