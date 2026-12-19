import { test } from 'node:test';
import assert from 'node:assert/strict';
import { quarantineMessage, acceptSnapshot, readSnapshot } from './projectionSnapshot.ts';
import type { ReadProjectionV1Response as Snapshot } from '@peer-agent/protocol';

const scope = {workspaceId:'w',botId:'b',logicalConversationId:'L'};
const base: Snapshot = {schemaVersion:1,generation:2,snapshotSeq:4,logicalConversationId:'L',segmentNo:1,sourceWatermarks:{},
  resetRequired:false,items:[],rail:[],actions:[],tombstones:[],attempts:[{inputId:'i',attemptId:'a',version:2,state:'failed',actionIds:[],retryable:false}]};
test('only complete same-scope pages publish, reset restarts at head', async () => {
  const pages = [{...base,nextCursor:'first'}, {...base,resetRequired:true}, {...base,nextCursor:'again'}, {...base,attempts:[]}];
  const cursors: (string | undefined)[] = [];
  const value = await readSnapshot(scope,'zh',async q => {cursors.push(q.cursor); return pages.shift()!;},()=>true);
  assert.deepEqual(cursors,[undefined,'first',undefined,'again']);
  assert.deepEqual(value?.attempts,base.attempts);
  await assert.rejects(readSnapshot(scope,'en',async () => ({...base,logicalConversationId:'other'}),()=>true));
  await assert.rejects(readSnapshot(scope,'en',async () => ({...base,nextCursor:'stuck'}),()=>true));
});
test('stale, missing and explicitly replaced attempts', () => {
  for (const revision of [{generation:1,snapshotSeq:90},{snapshotSeq:3}]) assert.equal(acceptSnapshot(base,{...base,...revision}),base);
  assert.deepEqual(acceptSnapshot(base,{...base,snapshotSeq:5,attempts:[]}).attempts,base.attempts);
  assert.deepEqual(acceptSnapshot(base,{...base,snapshotSeq:6,attempts:[],tombstones:['a']}).attempts,[]);
});
test('unknown diagnostics preserve the failed turn without exposing arbitrary text', async () => {
  const incoming = {...base, attempts: [{...base.attempts[0], failure: {causeCode:'NEW', stderr:'/private'}}]} as unknown as Snapshot;
  const value = await readSnapshot(scope,'zh',async () => incoming,()=>true);
  assert.deepEqual(value,base);
});

test('quarantine copy only renders localized, closed reasons', () => {
  for (const locale of ['zh', 'en'] as const) {
    const known = quarantineMessage('legacy_unknown', locale);
    const fallback = quarantineMessage(undefined, locale);
    assert.notEqual(known, fallback);
    for (const raw of ['["/private/tmp/profile.json"]', 'future_code', '未验证内容']) {
      assert.equal(quarantineMessage(raw, locale), fallback);
    }
    assert.match(known, locale === 'zh' ? /历史记录/ : /History/);
    assert.doesNotMatch(known + fallback, /[_/]/);
  }
});
