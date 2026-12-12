import assert from 'node:assert/strict';
import { test, beforeEach, afterEach } from 'node:test';
import { mkdtempSync, mkdirSync, rmSync, existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

import { createSettingsStore } from './settings-store.mjs';

let tmpRoot;
let settingsFile;

beforeEach(() => {
  tmpRoot = mkdtempSync(path.join(os.tmpdir(), 'peer-settings-'));
  settingsFile = path.join(tmpRoot, 'settings.json');
});

afterEach(() => {
  rmSync(tmpRoot, { recursive: true, force: true });
});

test('getAll returns {} when file is absent', () => {
  const store = createSettingsStore({ settingsFile });
  assert.deepEqual(store.getAll(), {});
});

test('runtime policy rereads external changes and admits neither identity nor credentials', () => {
  const store=createSettingsStore({settingsFile});
  writeFileSync(settingsFile,JSON.stringify({schemaVersion:3,workspaces:[{id:'private-id',path:'/private/path'}],remoteAccess:{token:'secret'},apiKey:'secret',
    modelRouting:{tiers:{strong:{primary:'model-strong',fallbacks:[],secret:'secret'}},roles:{project_agent:{mode:'tier',tier:'strong',apiKey:'secret'}},secret:'secret'},
    projectAgent:{shell:'bots',concurrency:2,interactiveResults:true,managedRoot:'/private',quietHours:{enabled:true,start:'23:00',end:'06:00',apiKey:'secret'}},memory:{enabled:true,learnPreferences:true,secret:'secret'}}));
  const first=store.getRuntimePolicy();assert.equal(first.projectAgent.concurrency,2);assert.equal(first.memory, undefined);
  assert.equal(first.projectAgent.interactiveResults, true);
  assert.equal(first.modelRouting.tiers.strong.primary, 'model-strong');
  assert.equal(first.modelRouting.roles.project_agent.tier, 'strong');
  assert.equal(JSON.stringify(first).includes('private'),false);assert.equal(JSON.stringify(first).includes('secret'),false);
  writeFileSync(settingsFile,JSON.stringify({schemaVersion:3,projectAgent:{shell:'classic',concurrency:1},memory:{enabled:false,learnPreferences:false}}));
  const next=store.getRuntimePolicy();assert.equal(Object.hasOwn(next.projectAgent,'shell'),false);assert.equal(next.projectAgent.concurrency,1);assert.equal(next.memory, undefined);
  assert.equal(next.projectAgent.interactiveResults, false);
  assert.equal(first.projectAgent.concurrency,2);
});

test('200 migrated workspaces policy reads do not scan or repair Registry, while getAll still repairs identity', () => {
  mkdirSync(path.join(tmpRoot,'projects'));const registry=path.join(tmpRoot,'projects','registry.json');writeFileSync(registry,'{broken');
  writeFileSync(settingsFile,JSON.stringify({schemaVersion:3,workspaces:Array.from({length:200},(_,i)=>({path:path.join(tmpRoot,`project-${i}`)})),projectAgent:{shell:'bots'}}));
  const store=createSettingsStore({settingsFile});
  for(let i=0;i<200;i++) assert.equal(Object.hasOwn(store.getRuntimePolicy().projectAgent,'shell'),false);
  assert.equal(readFileSync(registry,'utf8'),'{broken');assert.deepEqual(readdirSync(path.dirname(registry)),['registry.json']);
  assert.ok(store.getAll().workspaces.every(item=>typeof item.id==='string'));
  assert.equal(JSON.parse(readFileSync(registry,'utf8')).projects.length,200);
});

test('runtime policy upgrades an older schema through existing backup and atomic migration', () => {
  const store=createSettingsStore({settingsFile});const original=JSON.stringify({schemaVersion:1,memory:{enabled:false},workspaces:[{path:tmpRoot,name:'project'}]});
  writeFileSync(settingsFile,original);assert.equal(Object.hasOwn(store.getRuntimePolicy().projectAgent,'shell'),false);
  const migrated=JSON.parse(readFileSync(settingsFile,'utf8'));assert.equal(migrated.schemaVersion,3);assert.ok(migrated.workspaces[0].id);
  const backup=readdirSync(tmpRoot).find(name=>name.startsWith('settings.json.bak-v1-'));assert.ok(backup);assert.equal(readFileSync(path.join(tmpRoot,backup),'utf8'),original);
  assert.equal(store.getAll().memory.enabled,false);
});

test('merge writes file and is shallow (only overrides given keys)', () => {
  const store = createSettingsStore({ settingsFile });
  store.merge({ appearance: { mode: 'dark', density: 'comfortable' } });
  store.merge({ appMode: 'work' });

  const all = store.getAll();
  assert.deepEqual(all.appearance, { mode: 'dark', density: 'comfortable' });
  assert.equal(all.appMode, 'work');
  assert.ok(existsSync(settingsFile));
});

test('merge overrides only the top-level key, leaves siblings intact', () => {
  const store = createSettingsStore({ settingsFile });
  store.merge({ appearance: { mode: 'light' }, appMode: 'thinking' });
  store.merge({ appearance: { mode: 'dark' } });

  const all = store.getAll();
  assert.deepEqual(all.appearance, { mode: 'dark' });
  assert.equal(all.appMode, 'thinking', 'sibling key preserved');
});

test('merge ignores non-object payloads', () => {
  const store = createSettingsStore({ settingsFile });
  store.merge({ appMode: 'work' });
  assert.deepEqual(store.merge(null), {
    appMode: 'work',
    schemaVersion: 3,
    projectAgent: { shell: 'bots' },
  });
  assert.deepEqual(store.merge('garbage'), {
    appMode: 'work',
    schemaVersion: 3,
    projectAgent: { shell: 'bots' },
  });
});

test('ignores retired Quick Chat settings on read and save without losing other shortcuts', () => {
  const store = createSettingsStore({ settingsFile });
  const legacy = {
    schemaVersion: 3,
    'quick-chat': { draft: 'historical' },
    quickChat: { enabled: true },
    shortcuts: { quickChat: 'CommandOrControl+Shift+N', 'quick-chat': 'Control+Shift+N', newTask: 'CommandOrControl+T' },
    appshots: { enabled: false },
  };
  writeFileSync(settingsFile, JSON.stringify(legacy));
  const read = store.getAll();
  assert.equal(Object.hasOwn(read, 'quick-chat'), false);
  assert.equal(Object.hasOwn(read, 'quickChat'), false);
  assert.deepEqual(read.shortcuts, { newTask: 'CommandOrControl+T' });
  assert.deepEqual(read.appshots, legacy.appshots);

  const saved = store.merge({ shortcuts: { quickChat: 'Control+Shift+N' }, appMode: 'work' });
  assert.deepEqual(saved.shortcuts, read.shortcuts);
  assert.equal(saved.appMode, 'work');
  assert.deepEqual(JSON.parse(readFileSync(settingsFile, 'utf8')), saved);
  assert.deepEqual(store.getAll(), saved);
});

test('getAll tolerates corrupted file', () => {
  const store = createSettingsStore({ settingsFile });
  store.merge({ appMode: 'work' });
  // 手动写坏
  writeFileSync(settingsFile, '{ not json', 'utf8');
  assert.deepEqual(store.getAll(), {});
});

test('settings migration and merge preserve a malformed memory setting byte for byte', () => {
  const store = createSettingsStore({ settingsFile });
  const original = '{ "schemaVersion": 1, "memory": { "enabled": "false" }, "locale": "en-US" }\n';
  writeFileSync(settingsFile, original);
  assert.equal(store.getAll().locale, 'en-US');
  assert.throws(() => store.merge({ locale: 'zh-CN' }), /invalid_memory_settings/);
  assert.equal(readFileSync(settingsFile, 'utf8'), original);
});

test('R5-03 reading metadata round-trips in existing workbench settings without touching execution policy', () => {
  const store = createSettingsStore({ settingsFile });
  writeFileSync(settingsFile, JSON.stringify({ schemaVersion: 3, memory: { enabled: false } }));
  store.merge({ localAccessLevel: 'ask', memory: { enabled: true }, workbench: { width: 420, open: false,
    browserSessions: { A: { tabs: [{ id: 'page', url: 'https://example.com', title: 'Page', visited: true }], activeTabId: 'page' } },
    directorySessions: { botA: { source: 'Peer-Knowledge', readings: [{ root: '/synthetic/knowledge', expanded: ['knowledge'],
      selected: 'knowledge/guide.md', filter: 'guide', top: 250, left: 0 }] } } } });
  const restored = createSettingsStore({ settingsFile }).getAll();
  assert.equal(restored.workbench.directorySessions.botA.readings[0].top, 250);
  assert.equal(restored.workbench.browserSessions.A.tabs[0].visited, true);
  assert.equal(restored.localAccessLevel, 'ask'); assert.equal(restored.memory.enabled, false);
  assert.equal(restored.workbench.open, false);
});

test('merge invokes onChange with partial and next settings and isolates listener errors', () => {
  const seen = [];
  const store = createSettingsStore({
    settingsFile,
    onChange: (partial, next) => {
      seen.push({ partial, shell: next.projectAgent?.shell });
      if (partial.throwMe) throw new Error('boom');
    },
  });
  store.merge({ schemaVersion: 3, projectAgent: { shell: 'classic' } });
  const res = store.merge({ throwMe: true, appMode: 'work' });
  assert.equal(res.appMode, 'work');
  assert.deepEqual(seen, [
    { partial: { schemaVersion: 3, projectAgent: { shell: 'classic' } }, shell: 'classic' },
    { partial: { throwMe: true, appMode: 'work' }, shell: 'classic' },
  ]);
});

test('legacy Desktop shell preferences stay on disk and are absent from runtime policy', () => {
  const legacy = {
    schemaVersion: 3,
    locale: 'zh-CN',
    shellMode: 'classic',
    projectAgent: { shell: 'classic', shellIntroPending: true, concurrency: 2 },
    shortcuts: { sendMessage: 'mod-enter' },
    appearance: { mode: 'dark' },
  };
  const original = JSON.stringify(legacy, null, 2);
  writeFileSync(settingsFile, original);
  const store = createSettingsStore({ settingsFile });

  assert.deepEqual(store.getAll(), legacy);
  const { projectAgent } = store.getRuntimePolicy();
  assert.equal(projectAgent.concurrency, 2);
  assert.equal(Object.hasOwn(projectAgent, 'shell'), false);
  assert.equal(Object.hasOwn(projectAgent, 'shellIntroPending'), false);
  assert.equal(readFileSync(settingsFile, 'utf8'), original);

  store.merge({ locale: 'en-US' });
  assert.deepEqual(JSON.parse(readFileSync(settingsFile, 'utf8')), { ...legacy, locale: 'en-US' });
});

test('runtime policy retains engine-aware targets without widening the settings projection', () => {
  const store = createSettingsStore({ settingsFile });
  const target = { runtimeId: 'codex-default', modelId: 'gpt-5.4', reasoningEffort: 'high' };
  writeFileSync(settingsFile, JSON.stringify({
    schemaVersion: 3,
    modelRouting: {
      tiers: { strong: { primaryTarget: { ...target, apiKey: 'secret' }, fallbackTargets: [{ modelId: 'local-provider' }] } },
      roles: { verifier: { mode: 'fixed', target, savedAutoPool: ['local-provider'] } },
    },
  }));
  const routing = store.getRuntimePolicy().modelRouting;
  assert.deepEqual(routing.tiers.strong.primaryTarget, target);
  assert.deepEqual(routing.tiers.strong.fallbackTargets, [{ runtimeId: 'local:peer', modelId: 'local-provider' }]);
  assert.deepEqual(routing.roles.verifier, { mode: 'fixed', target, savedAutoPool: ['local-provider'] });
  assert.ok(!JSON.stringify(routing).includes('secret'));
});

test('settings writes omit null role deletion markers from disk and the runtime policy', () => {
  const store = createSettingsStore({ settingsFile });
  const compactor = { mode: 'tier', tier: 'economy' };
  store.merge({ modelRouting: { roles: { compactor, input_predictor: { mode: 'tier', tier: 'fast' } } } });
  assert.equal(store.getRuntimePolicy().modelRouting.roles.input_predictor.tier, 'fast');

  store.merge({ modelRouting: { roles: { compactor, input_predictor: null } } });
  assert.deepEqual(JSON.parse(readFileSync(settingsFile, 'utf8')).modelRouting.roles, { compactor });
  assert.deepEqual(store.getRuntimePolicy().modelRouting.roles, { compactor });
});
