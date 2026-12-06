import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { conversationValuesEqual } from './conversationValueEquality.ts';

test('obligation and reconnect events reload while visible with zero interval reads', async () => {
  let grantedTitle = 'Review';
  let calls = 0;
  let hidden = false;
  const listeners = new Map<string, () => void>();
  const eventTarget = {
    addEventListener: (name: string, callback: () => void) => listeners.set(name, callback),
    removeEventListener: (name: string) => listeners.delete(name),
  };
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
      useRef: (current: unknown) => ({ current }),
      useCallback: (callback: unknown) => callback,
    },
    '../../clientApi': { clientApi: {
      async projectAgentListObligationGrants() {
        calls++;
        return {
          ok: true,
          grants: grantedTitle ? [{ grantId: 'grant', status: 'pending', items: [{ sessionId: 'task', displayTitle: grantedTitle,
            gaps: ['host_epoch_mismatch'], actions: ['confirm'] }] }] : [],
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
    document: { ...eventTarget, get hidden() { return hidden; } },
    window: { ...eventTarget, setInterval: () => assert.fail('empty grants scheduled a polling interval') },
  });
  exports.useObligationGrants('bot');
  await setImmediate();
  const [grants, , writer] = state;
  assert.ok(Array.isArray(grants) && grants.length === 1);
  assert.ok(writer);
  assert.equal(calls, 1);
  hidden = true;
  changed({ workspaceId: 'bot' });
  listeners.get('visibilitychange')?.();
  assert.equal(calls, 1);
  hidden = false;
  listeners.get('visibilitychange')?.();
  changed({ workspaceId: 'other' });
  assert.equal(calls, 2);
  await setImmediate();
  assert.equal(state[0], grants);
  assert.equal(state[2], writer);

  grantedTitle = 'Follow up';
  changed({ workspaceId: 'bot' });
  await setImmediate();
  assert.notEqual(state[0], grants);
  assert.equal(state[2], writer);
  grantedTitle = '';
  listeners.get('online')?.();
  await setImmediate();
  assert.equal(calls, 4);
  assert.equal((state[0] as unknown[]).length, 0);
});
