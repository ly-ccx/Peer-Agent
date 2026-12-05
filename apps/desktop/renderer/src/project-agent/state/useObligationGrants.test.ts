import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { conversationValuesEqual } from './conversationValueEquality.ts';

test('polling and obligation events retain equal grant and writer references', async () => {
  let grantedTitle = 'Review';
  let poll = () => {};
  let changed = (_event: { workspaceId: string }) => {};
  const state: unknown[] = [];
  const modules = {
    react: {
      useState(initial: unknown) {
        const index = state.push(initial) - 1;
        return [initial, (value: unknown) => {
          state[index] = typeof value === 'function' ? value(state[index]) : value;
        }];
      },
      useEffect: (effect: () => void) => effect(),
      useCallback: (callback: unknown) => callback,
    },
    '../../clientApi': { clientApi: {
      async projectAgentListObligationGrants() {
        return {
          ok: true,
          grants: [{ grantId: 'grant', status: 'pending', items: [{ sessionId: 'task', displayTitle: grantedTitle,
            gaps: ['host_epoch_mismatch'], actions: ['confirm'] }] }],
          writer: { ok: false, code: 'coordination_unavailable' },
        };
      },
      onProjectAgentObligationGrants(callback: typeof changed) { changed = callback; return () => {}; },
    } },
    './conversationValueEquality': { conversationValuesEqual },
  };
  const exports = {} as { useObligationGrants: (workspaceId: string) => void };
  const source = readFileSync(new URL('./useObligationGrants.ts', import.meta.url), 'utf8');
  runInNewContext(ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS } }).outputText, {
    exports,
    require: (name: keyof typeof modules) => modules[name],
    window: { setInterval: (callback: typeof poll) => { poll = callback; } },
  });
  exports.useObligationGrants('bot');
  await setImmediate();
  const [grants, , writer] = state;
  assert.ok(Array.isArray(grants) && grants.length === 1);
  assert.ok(writer);
  poll();
  changed({ workspaceId: 'bot' });
  await setImmediate();
  assert.equal(state[0], grants);
  assert.equal(state[2], writer);

  grantedTitle = 'Follow up';
  changed({ workspaceId: 'bot' });
  await setImmediate();
  assert.notEqual(state[0], grants);
  assert.equal(state[2], writer);
});
