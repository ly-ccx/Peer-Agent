import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { createBotDetailsReader } from './botModelState.ts';
import { createBotSwitchViewCache } from './botSwitchViewCache.ts';

const compiled = ts.transpileModule(readFileSync(new URL('./botDetails.ts', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
}).outputText;

test('change notifications supersede settled detail reads and share one fresh host projection', async () => {
  const cache = createBotSwitchViewCache();
  cache.visit(cache.create({ workspaceId: 'a', conversationId: 'thread' }));
  let preview = 'before', calls = 0;
  const ports: Record<string, unknown> = {
    '../../clientApi': { clientApi: { async projectAgentGet() {
      calls++;
      return { ok: true, path: '/a', item: { preview, profile: { workspaceId: 'a', agentConversationId: 'thread' } } };
    } } },
    './botModelState': { createBotDetailsReader },
    './botSwitchViewCache': { botSwitchViewCache: cache },
  };
  const exported = {} as typeof import('./botDetails');
  runInNewContext(compiled, { exports: exported, require(id: string) { return ports[id]; } });
  const { readBotDetails } = exported;

  const open = readBotDetails('a', true);
  assert.equal(readBotDetails('a'), open);
  assert.equal((await open).item?.preview, 'before');
  assert.equal((await readBotDetails('a')).item?.preview, 'before');
  assert.equal(calls, 1);

  preview = 'after';
  readBotDetails.invalidate('a'); // The catalog invokes this at notification admission.
  assert.equal(cache.get('a')?.read('detail')?.value?.item?.preview, 'before', 'display remains available');
  const next = readBotDetails('a');
  assert.equal(readBotDetails('a'), next);
  assert.equal((await next).item?.preview, 'after');
  assert.equal(calls, 2);
});
