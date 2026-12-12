import assert from 'node:assert/strict';
import test from 'node:test';
import fc from 'fast-check';
import { propertyOptions } from '../../../scripts/test-support/property-options.ts';
import {
  normalizeWorkbenchOpenMap,
  resolveWorkbenchOpen,
  updateWorkbenchOpen,
} from './workbenchOpenState.ts';
import {
  clampWorkbenchWidth,
  resolveWorkbenchResizeStage,
  WORKBENCH_MAXIMIZE_RATIO,
  WORKBENCH_MAXIMIZE_RESTORE_RATIO,
  WORKBENCH_SIDEBAR_COLLAPSE_RATIO,
  WORKBENCH_SIDEBAR_RESTORE_RATIO,
} from './workbenchResizeStages.ts';
import {
  activateDirectoryTabState,
  closeDirectoryTabState,
  createDirectoryTabState,
  directoryTabKey,
  normalizeDirectoryTabState,
  openDirectoryTabState,
  updateDirectoryTabReference,
  type BotDirectoryReference,
} from './directoryTabSessionState.ts';
import {
  activateDocumentTab,
  closeDocumentTab,
  createDocumentSessionState,
  createDocumentTabSession,
  normalizeDocumentSessionMap,
  normalizeDocumentSessionState,
  openDocumentTab,
  updateDocumentTabMode,
  type WorkbenchFileMode,
} from './documentSessionState.ts';

test('property_workbench_open_state_prototype_safe_and_idempotent', () => {
  const keyArb = fc.oneof(
    fc.constantFrom('__proto__', 'constructor', 'prototype', 'toString', 'valueOf', 'hasOwnProperty', ''),
    fc.string({ maxLength: 24 }),
    fc.constant(null),
  );
  fc.assert(fc.property(
    fc.dictionary(fc.oneof(fc.constantFrom('__proto__', 'constructor', 'prototype', 'toString'), fc.string({ maxLength: 12 })), fc.oneof(fc.boolean(), fc.string(), fc.integer())),
    keyArb,
    fc.boolean(),
    (raw, convId, fallback) => {
      const normalized = normalizeWorkbenchOpenMap(raw);
      assert.deepEqual(normalizeWorkbenchOpenMap(normalized), normalized);
      assert.equal(Object.hasOwn(normalized, '__proto__'), false);
      assert.equal(Object.hasOwn(normalized, 'constructor'), false);
      assert.equal(Object.hasOwn(normalized, 'prototype'), false);
      const resolved = resolveWorkbenchOpen(normalized, convId, fallback);
      assert.equal(typeof resolved, 'boolean');
      const updated = updateWorkbenchOpen(normalized, convId, !resolved);
      assert.equal(resolveWorkbenchOpen(updated, convId, fallback), !resolved);
    },
  ), propertyOptions);
});

test('property_workbench_resize_stages_hysteresis_and_transient_zero', () => {
  fc.assert(fc.property(
    fc.oneof(fc.integer({ min: 400, max: 3000 }), fc.constantFrom(0, -1, Number.NaN)),
    fc.integer({ min: 0, max: 3500 }),
    fc.boolean(),
    fc.boolean(),
    fc.boolean(),
    (viewportWidth, workbenchWidth, sidebarOpen, sidebarAutoCollapsed, maximized) => {
      const stage = resolveWorkbenchResizeStage({
        viewportWidth,
        workbenchWidth,
        sidebarOpen,
        sidebarAutoCollapsed,
        maximized,
      });
      if (!sidebarOpen) {
        assert.equal(stage.sidebarAutoCollapsed, false, 'sidebarAutoCollapsed must clear when sidebarOpen is false');
      }
      if (!Number.isFinite(viewportWidth) || viewportWidth <= 0) {
        assert.equal(stage.maximized, maximized, 'transient 0-width viewport must preserve maximized');
        assert.equal(stage.sidebarAutoCollapsed, sidebarOpen ? sidebarAutoCollapsed : false);
      } else {
        const r = workbenchWidth / viewportWidth;
        if (r >= WORKBENCH_MAXIMIZE_RATIO) assert.equal(stage.maximized, true);
        if (r <= WORKBENCH_MAXIMIZE_RESTORE_RATIO) assert.equal(stage.maximized, false);
        if (r > WORKBENCH_MAXIMIZE_RESTORE_RATIO && r < WORKBENCH_MAXIMIZE_RATIO) {
          assert.equal(stage.maximized, maximized);
        }
        if (sidebarOpen) {
          if (r >= WORKBENCH_SIDEBAR_COLLAPSE_RATIO) assert.equal(stage.sidebarAutoCollapsed, true);
          if (r <= WORKBENCH_SIDEBAR_RESTORE_RATIO) assert.equal(stage.sidebarAutoCollapsed, false);
          if (r > WORKBENCH_SIDEBAR_RESTORE_RATIO && r < WORKBENCH_SIDEBAR_COLLAPSE_RATIO) {
            assert.equal(stage.sidebarAutoCollapsed, sidebarAutoCollapsed);
          }
        }
        const clamped = clampWorkbenchWidth(workbenchWidth, viewportWidth, 320);
        assert.ok(clamped >= 320 && clamped <= Math.max(320, Math.floor(viewportWidth)));
      }
    },
  ), propertyOptions);
});

test('property_directory_tab_session_invariants_and_roundtrip', () => {
  const refArb: fc.Arbitrary<BotDirectoryReference> = fc.record({
    workspaceId: fc.constantFrom('ws-1', 'ws-2'),
    path: fc.constantFrom('.', 'src', 'docs', 'packages', 'apps/desktop'),
    relativeTo: fc.option(fc.constantFrom('workspace', 'repo'), { nil: undefined }),
  }).map(({ workspaceId, path, relativeTo }) => ({
    kind: 'directory' as const,
    workspaceId,
    path,
    ...(relativeTo ? { relativeTo } : {}),
  }));
  const opArb = fc.oneof(
    fc.record({ kind: fc.constant('open' as const), id: fc.constantFrom('t1', 't2', 't3', 't4'), ref: refArb }),
    fc.record({ kind: fc.constant('activate' as const), idx: fc.nat(10) }),
    fc.record({ kind: fc.constant('close' as const), idx: fc.nat(10) }),
    fc.record({ kind: fc.constant('update' as const), idx: fc.nat(10), ref: refArb }),
  );
  fc.assert(fc.property(fc.array(opArb, { minLength: 1, maxLength: 60 }), (ops) => {
    let state = createDirectoryTabState();
    for (const op of ops) {
      if (op.kind === 'open') {
        state = openDirectoryTabState(state, { id: op.id, reference: op.ref });
      } else if (op.kind === 'activate' && state.tabs.length > 0) {
        state = activateDirectoryTabState(state, state.tabs[op.idx % state.tabs.length]!.id);
      } else if (op.kind === 'close' && state.tabs.length > 0) {
        state = closeDirectoryTabState(state, state.tabs[op.idx % state.tabs.length]!.id);
      } else if (op.kind === 'update' && state.tabs.length > 0) {
        state = updateDirectoryTabReference(state, state.tabs[op.idx % state.tabs.length]!.id, op.ref);
      }
      assert.ok(state.tabs.length <= 32);
      const ids = state.tabs.map(t => t.id);
      const keys = state.tabs.map(t => directoryTabKey(t));
      assert.equal(new Set(ids).size, ids.length, 'duplicate directory tab IDs');
      assert.equal(new Set(keys).size, keys.length, 'duplicate directory tab keys');
      if (state.tabs.length === 0) assert.equal(state.activeTabId, null);
      else assert.ok(ids.includes(state.activeTabId!));
      assert.deepEqual(normalizeDirectoryTabState(state), state);
    }
  }), propertyOptions);

  // Leading invalid items must not displace valid items below MAX_TABS (32)
  fc.assert(fc.property(fc.integer({ min: 1, max: 40 }), (garbageCount) => {
    const rawTabs: unknown[] = Array.from({ length: garbageCount }, () => ({ bad: true }));
    rawTabs.push({ id: 'valid-1', reference: { kind: 'directory', workspaceId: 'ws-1', path: 'src' } });
    const normalized = normalizeDirectoryTabState({ tabs: rawTabs, activeTabId: 'valid-1' });
    assert.equal(normalized.tabs.length, 1);
    assert.equal(normalized.activeTabId, 'valid-1');
  }), propertyOptions);
});

test('property_document_session_invariants_and_canonical_dedupe', () => {
  const modeArb = fc.constantFrom<WorkbenchFileMode>('preview', 'source', 'diff');
  const pathArb = fc.constantFrom('/repo/a.md', '/repo/b.ts', '/repo/c.json', '/repo/d.txt');
  const sha = 'a'.repeat(40);
  const sha2 = 'b'.repeat(40);
  const opArb = fc.oneof(
    fc.record({
      kind: fc.constant('openPlain' as const),
      id: fc.constantFrom('d1', 'd2', 'd3'),
      absPath: pathArb,
      mode: modeArb,
    }),
    fc.record({
      kind: fc.constant('openRevision' as const),
      id: fc.constantFrom('d1', 'd2', 'd3'),
      absPath: pathArb,
      mode: modeArb,
    }),
    fc.record({
      kind: fc.constant('openComparison' as const),
      absPath: pathArb,
      flipOrder: fc.boolean(),
    }),
    fc.record({ kind: fc.constant('mode' as const), idx: fc.nat(8), mode: modeArb }),
    fc.record({ kind: fc.constant('activate' as const), idx: fc.nat(8) }),
    fc.record({ kind: fc.constant('close' as const), idx: fc.nat(8) }),
  );
  fc.assert(fc.property(fc.array(opArb, { minLength: 1, maxLength: 60 }), (ops) => {
    let state = createDocumentSessionState();
    for (const op of ops) {
      if (op.kind === 'openPlain') {
        state = openDocumentTab(state, createDocumentTabSession(op.absPath, { id: op.id, mode: op.mode }), { replaceMode: true });
      } else if (op.kind === 'openRevision') {
        state = openDocumentTab(state, createDocumentTabSession(op.absPath, {
          id: op.id,
          mode: op.mode,
          reference: { workspaceId: 'ws-1', path: op.absPath, revision: { kind: 'git', commit: sha } },
        }), { replaceMode: true });
      } else if (op.kind === 'openComparison') {
        const comparison = op.flipOrder
          ? ({ toRef: sha2, fromRef: sha } as const)
          : ({ fromRef: sha, toRef: sha2 } as const);
        state = openDocumentTab(state, createDocumentTabSession(op.absPath, { mode: 'diff', comparison }));
      } else if (op.kind === 'mode' && state.tabs.length > 0) {
        state = updateDocumentTabMode(state, state.tabs[op.idx % state.tabs.length]!.id, op.mode);
      } else if (op.kind === 'activate' && state.tabs.length > 0) {
        state = activateDocumentTab(state, state.tabs[op.idx % state.tabs.length]!.id);
      } else if (op.kind === 'close' && state.tabs.length > 0) {
        state = closeDocumentTab(state, state.tabs[op.idx % state.tabs.length]!.id);
      }
      const ids = state.tabs.map(t => t.id);
      assert.equal(new Set(ids).size, ids.length, 'duplicate document tab IDs');
      for (const tab of state.tabs) {
        if (tab.reference?.revision) assert.notEqual(tab.mode, 'diff', 'revision tab must never have diff mode');
        if (tab.draftId) assert.equal(tab.mode, 'source', 'draft tab must stay in source mode');
      }
      // Normalization must preserve every reachable tab
      const normalized = normalizeDocumentSessionState(state);
      assert.equal(normalized.tabs.length, state.tabs.length);
      assert.equal(normalized.activeTabId, state.activeTabId);
    }
    // Prototype-pollution keys stripped from session map
    const map = normalizeDocumentSessionMap({ __proto__: state, constructor: state, prototype: state, safe: state });
    assert.equal(Object.hasOwn(map, 'constructor'), false);
    assert.equal(Object.hasOwn(map, 'prototype'), false);
    assert.ok(Object.hasOwn(map, 'safe'));
  }), propertyOptions);
});
