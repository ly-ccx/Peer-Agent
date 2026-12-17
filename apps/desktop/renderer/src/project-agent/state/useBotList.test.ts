import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { createConversationRefresh } from './conversationRefresh.ts';

for (const failure of ['timeout', 'rejected']) {
  test(`useBotList reloads the full catalog after ${failure} and a scoped event`, async () => {
    let reads = 0;
    let change!: (event: { workspaceIds: string[] }) => void;
    let refresh!: ReturnType<typeof createConversationRefresh>;
    const effects: (() => void)[] = [];
    const items = ['main', 'changed'].map(workspaceId => ({ workspaceId, profile: { workspaceId } }));
    const states: unknown[] = [];
    const api = {
      projectAgentList: async () => {
        if (++reads > 1) return { ok: true, items };
        if (failure === 'rejected') throw Error('disconnected');
        return { ok: false, code: 'TIMEOUT' };
      },
      onProjectAgentChanged: (fn: typeof change) => { change = fn; },
      onProjectAgentConversationChanged: () => {},
      workspaceList: async () => ({ workspaces: [] }),
    };
    const identity = (x: unknown) => x;
    const dependencies = {
      useEffect: (fn: () => void) => effects.push(fn), useCallback: identity,
      useMemo: (fn: () => unknown) => fn(), useRef: (current: unknown) => ({ current }),
      useState: (value: unknown) => [value, (v: unknown) => states.push(v)],
      useGlobalBotPreferences: () => ({}), clientApi: api,
      visibleBotList: identity, retainProfileReceipts: (_a: unknown, _b: unknown, next: unknown) => next, reconcileFacts: (_old: unknown, next: unknown) => next,
      isGlobalBotProfile: () => false, isBotDisplayInvalidation: () => false,
      botSwitchViewCache: { retained: () => [] },
      readBotDetails: Object.assign(() => assert.fail('partial catalog'), { invalidate() {} }),
      createConversationRefresh: (read: () => Promise<void>) => (refresh = createConversationRefresh(read, { active: false })),
    };
    const source = readFileSync(new URL('useBotList.ts', import.meta.url), 'utf8');
    const exports = {} as { useBotList: () => void };
    runInNewContext(ts.transpileModule(source, { compilerOptions: {
      module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022,
    } }).outputText, { exports, require: () => dependencies });
    exports.useBotList();
    effects[0]();
    await refresh.setActive(true);
    assert.ok(states.includes('error'));
    await refresh.setActive(false);
    change({ workspaceIds: ['changed'] });
    await refresh.setActive(true);
    assert.equal(reads, 2);
    assert.ok(states.includes(items));
    assert.equal(states.at(-1), 'ready');
  });
}
