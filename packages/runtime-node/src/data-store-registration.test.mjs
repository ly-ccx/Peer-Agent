import assert from 'node:assert/strict';
import {test} from 'node:test';
import {DATA_STORE_ENTRIES} from './data-store.mjs';
test('remote binding identity and project input receipts stay device-scoped',()=>{
  assert.deepEqual(DATA_STORE_ENTRIES.remoteBinding,{rel:'remote-binding.sqlite',kind:'file',scope:'device'});
  assert.equal(DATA_STORE_ENTRIES.projectRuntime.scope,'device');
});

test('Matter artifact files stay on the device next to the Matter database', () => {
  assert.deepEqual(DATA_STORE_ENTRIES.matterFiles, {
    rel: 'project-runtime/matters',
    kind: 'dir',
    scope: 'device',
  });
});

test('Matter SQLite and sidecars are local device entries', () => {
  for (const [key, suffix] of [['matters', ''], ['mattersWal', '-wal'], ['mattersShm', '-shm']]) {
    assert.deepEqual(DATA_STORE_ENTRIES[key], {
      rel: `project-runtime/matters.sqlite${suffix}`,
      kind: 'file',
      scope: 'device',
    });
  }
});
