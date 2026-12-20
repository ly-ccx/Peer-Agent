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

test('useBotList merges authoritative search hits into catalog so clicking a newly created bot before project-agent:changed opens cleanly', async () => {
  const created = { workspaceId: 'wave-5', profile: { workspaceId: 'wave-5', displayName: 'Wave Five' } };
  const initial = [{ workspaceId: 'main', profile: { workspaceId: 'main', displayName: 'Main' } }];
  let currentCatalog = initial;
  let openedId: string | null = null;
  const searchEffects: (() => void)[] = [];
  const api = {
    projectAgentList: async () => ({ ok: true, items: initial }),
    projectAgentSearch: async () => ({ ok: true, items: [created], hits: [] }),
    projectAgentGet: async ({ workspaceId }: { workspaceId: string }) => ({ ok: true, item: workspaceId === 'wave-5' ? created : initial[0] }),
    onProjectAgentChanged: () => {},
    onProjectAgentConversationChanged: () => {},
    workspaceList: async () => ({ workspaces: [] }),
  };
  const identity = (x: unknown) => x;
  let stateIndex = 0;
  const dependencies = {
    useEffect: (fn: () => void) => {
      if (fn.toString().includes('projectAgentSearch')) searchEffects.push(fn);
    },
    useCallback: identity,
    useMemo: (fn: () => unknown) => fn(),
    useRef: (current: unknown) => ({ current }),
    useState: (value: unknown) => {
      const slot = stateIndex++;
      // slot 1 = catalog, slot 3 = query, slot 5 = openedId
      if (slot === 1) return [currentCatalog, (v: typeof initial) => { currentCatalog = v; }];
      if (slot === 3) return ['Wave Five', () => {}];
      if (slot === 5) return [openedId, (v: string | null | ((cur: string | null) => string | null)) => {
        openedId = typeof v === 'function' ? v(openedId) : v;
      }];
      return [value, () => {}];
    },
    useGlobalBotPreferences: () => ({}),
    clientApi: api,
    visibleBotList: identity,
    filterBotList: (items: unknown[]) => items,
    mergeBotSearch: (_cat: unknown[], items: unknown[]) => items,
    applyBotRefresh: (items: typeof initial, updates: { workspaceId: string; item: typeof created | null }[]) => {
      const next = [...items];
      for (const u of updates) {
        if (u.item && !next.some(row => row.workspaceId === u.workspaceId)) next.push(u.item);
      }
      return next;
    },
    retainSelectedId: (selected: string | null, items: typeof initial) =>
      selected && items.some(row => row.workspaceId === selected) ? selected : null,
    retainProfileReceipts: (_a: unknown, _b: unknown, next: unknown) => next,
    reconcileFacts: (_old: unknown, next: unknown) => next,
    isGlobalBotProfile: () => false,
    isBotDisplayInvalidation: () => false,
    botSwitchViewCache: { retained: () => [] },
    readBotDetails: Object.assign((workspaceId: string) => api.projectAgentGet({ workspaceId }), { invalidate() {} }),
    createConversationRefresh: (read: () => Promise<void>) => createConversationRefresh(read, { active: false }),
  };
  const source = readFileSync(new URL('useBotList.ts', import.meta.url), 'utf8');
  const exports = {} as { useBotList: () => { openBot: (id: string) => void } };
  runInNewContext(ts.transpileModule(source, { compilerOptions: {
    module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022,
  } }).outputText, { exports, require: () => dependencies, setTimeout, clearTimeout });
  const result = exports.useBotList();
  assert.equal(searchEffects.length, 1, 'search effect must register');
  searchEffects[0]!();
  await new Promise(resolve => setTimeout(resolve, 100));
  assert.ok(currentCatalog.some(item => item.workspaceId === 'wave-5'), 'search-discovered bot must enter catalog');
  result.openBot('wave-5');
  assert.equal(openedId, 'wave-5');
});
