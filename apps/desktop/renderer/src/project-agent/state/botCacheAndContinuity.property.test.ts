import assert from 'node:assert/strict';
import test from 'node:test';
import fc from 'fast-check';
import type { BotAccessPolicyResult } from '@peer-agent/protocol';
import { propertyOptions } from '../../../../scripts/test-support/property-options.ts';
import { createComposerEditTransactions } from '../../chat/state/composerEditTransactions.ts';
import { beginBotSwitchAccessRead } from './botSwitchAccess.ts';
import { BOT_SWITCH_LIMIT, botSwitchViewCache, directConversationViewCache } from './botSwitchViewCache.ts';
import {
  initialNavigationState,
  navigateBack,
  navigateForward,
  navigateTo,
  pruneDeletedWorkspace,
  viewsEqual,
  type ShellView,
} from './botNavigationState.ts';
import { continuousReplyRows } from './botReplyContinuity.ts';
import type { BotChatMessage, ConversationDisplayRow } from './botConversationState.ts';
import {
  CONVERSATION_HEAVY_CHAR_LIMIT,
  CONVERSATION_LIGHT_ROW_LIMIT,
  conversationOffsets,
  conversationViewport,
  conversationVirtualizeAfter,
} from './conversationWindow.ts';

function accessResult(
  workspaceId: string,
  conversationId: string,
  accessLevel: string,
  revision: number,
): BotAccessPolicyResult {
  return {
    ok: true,
    inherited: false,
    policy: {
      workspaceId,
      conversationId,
      accessLevel: accessLevel as 'restricted_local',
      source: 'local_ui',
      revision,
      updatedAt: '2026-01-01T00:00:00Z',
    },
  };
}

test('property_bot_switch_cache_isolation_and_fail_closed_access', () => {
  const wsArb = fc.constantFrom('ws-a', 'ws-b', 'ws-c', 'ws-d', 'ws-e', 'ws-f');
  const levelArb = fc.constantFrom('restricted_local', 'ask_before_local', 'session_local', 'full_local', 'unknown_future_level');
  const opArb = fc.oneof(
    fc.record({ kind: fc.constant('visitPrimary' as const), ws: wsArb }),
    fc.record({ kind: fc.constant('visitDirect' as const), ws: wsArb, conv: fc.constantFrom('c1', 'c2') }),
    fc.record({ kind: fc.constant('evict' as const), ws: wsArb }),
    fc.record({ kind: fc.constant('accessDirect' as const), ws: wsArb, conv: fc.constantFrom('c1', 'c2'), level1: levelArb, level2: levelArb }),
  );
  fc.assert(fc.property(fc.array(opArb, { minLength: 1, maxLength: 40 }), (ops) => {
    botSwitchViewCache.reset();
    directConversationViewCache.reset();
    for (const op of ops) {
      if (op.kind === 'visitPrimary') {
        const identity = { workspaceId: op.ws, conversationId: `primary-${op.ws}` };
        const slot = botSwitchViewCache.lookup(identity) ?? botSwitchViewCache.create(identity);
        botSwitchViewCache.visit(slot);
        const t1 = slot.begin('cards');
        const t2 = slot.begin('cards');
        assert.equal(t1.commit([{ id: 'stale' }]), false, 'stale ticket must never commit');
        assert.equal(t2.commit([{ id: 'fresh' }]), true);
      } else if (op.kind === 'visitDirect') {
        const identity = { workspaceId: op.ws, conversationId: op.conv };
        const slot = directConversationViewCache.lookup(identity) ?? directConversationViewCache.create(identity);
        directConversationViewCache.visit(slot);
      } else if (op.kind === 'evict') {
        const directBefore = directConversationViewCache.lookup({ workspaceId: op.ws, conversationId: 'c1' });
        const pending = directBefore?.begin('cards');
        botSwitchViewCache.evict(op.ws);
        // Primary eviction MUST also evict matching direct conversation slots
        assert.equal(botSwitchViewCache.lookup({ workspaceId: op.ws, conversationId: `primary-${op.ws}` }), undefined);
        assert.equal(directConversationViewCache.lookup({ workspaceId: op.ws, conversationId: 'c1' }), undefined);
        assert.equal(directConversationViewCache.lookup({ workspaceId: op.ws, conversationId: 'c2' }), undefined);
        if (pending) assert.equal(pending.commit([{ id: 'after-evict' }]), false);
      } else {
        const id = { workspaceId: op.ws, conversationId: op.conv };
        const slot = directConversationViewCache.lookup(id) ?? directConversationViewCache.create(id);
        directConversationViewCache.visit(slot);
        beginBotSwitchAccessRead(slot, () => true).commit(accessResult(op.ws, op.conv, op.level1, 1));
        const primaryBefore = botSwitchViewCache.lookup({ workspaceId: op.ws, conversationId: `primary-${op.ws}` });
        beginBotSwitchAccessRead(slot, () => true).commit(accessResult(op.ws, op.conv, op.level2, 2));
        // Direct slot access downgrade MUST NEVER poison primary botSwitchViewCache with a direct slot!
        const primaryAfter = botSwitchViewCache.lookup({ workspaceId: op.ws, conversationId: `primary-${op.ws}` });
        if (primaryAfter) {
          assert.notEqual(primaryAfter, slot, 'direct slot must never be inserted into primary botSwitchViewCache');
        }
        // Unknown future level after a valid level must fail closed (evict prior generation)
        const validLevels = new Set(['restricted_local', 'ask_before_local', 'session_local', 'full_local']);
        if (validLevels.has(op.level1) && !validLevels.has(op.level2)) {
          assert.equal(primaryBefore ? botSwitchViewCache.lookup({ workspaceId: op.ws, conversationId: `primary-${op.ws}` }) : undefined, undefined);
        }
      }
      assert.ok(botSwitchViewCache.stats().length <= BOT_SWITCH_LIMIT);
      assert.ok(directConversationViewCache.stats().length <= BOT_SWITCH_LIMIT);
    }
    botSwitchViewCache.reset();
    directConversationViewCache.reset();
  }), propertyOptions);
});

test('property_conversation_window_invariants_and_cache_equivalence', () => {
  fc.assert(fc.property(
    fc.array(fc.integer({ min: 20, max: 300 }), { minLength: 1, maxLength: 80 }),
    fc.integer({ min: 0, max: 20000 }),
    fc.integer({ min: 100, max: 1200 }),
    fc.integer({ min: 1, max: 24 }),
    fc.integer({ min: 0, max: 30 }),
    (heights, top, viewHeight, minRows, virtualizeAfter) => {
      const keys = heights.map((_, i) => `k${i}`);
      const heightMap = new Map(keys.map((k, i) => [k, heights[i]!]));
      const offsets = conversationOffsets(keys, heightMap);
      const totalHeight = offsets[offsets.length - 1]!;
      const vp = conversationViewport(offsets, top, viewHeight, { overscan: 4, minRows, virtualizeAfter });
      assert.ok(vp.start >= 0 && vp.start <= vp.end && vp.end <= heights.length);
      const visibleHeight = offsets[vp.end]! - offsets[vp.start]!;
      assert.equal(vp.before + visibleHeight + vp.after, totalHeight);
      if (heights.length > virtualizeAfter) {
        assert.ok(vp.end - vp.start >= Math.min(heights.length, minRows),
          `expected >= ${Math.min(heights.length, minRows)} rows, got ${vp.end - vp.start} at top=${top}/${totalHeight}`);
      }
    },
  ), propertyOptions);

  // WeakMap cached weight must match uncached fresh computation even when row content changes
  fc.assert(fc.property(
    fc.array(fc.integer({ min: 0, max: 2000 }), { minLength: 1, maxLength: 20 }),
    (lengths) => {
      const rows: ConversationDisplayRow[] = lengths.map((len, i) => ({
        type: 'message',
        message: {
          id: `m-${i}`,
          kind: 'agent_reply',
          role: 'assistant',
          content: 'x'.repeat(len),
          replyTo: [],
          dispositions: [],
          cards: [],
          meta: {},
          createdAt: '2026-01-01T00:00:00Z',
        } as unknown as BotChatMessage,
      }));
      const totalChars = lengths.reduce((a, b) => a + b, 0);
      const expected = totalChars > CONVERSATION_HEAVY_CHAR_LIMIT ? 0 : CONVERSATION_LIGHT_ROW_LIMIT;
      assert.equal(conversationVirtualizeAfter(rows), expected);
      // Second call exercises WeakMap hit path
      assert.equal(conversationVirtualizeAfter(rows), expected);
    },
  ), propertyOptions);
});

test('property_bot_navigation_stack_invariants_and_prune_dedupe', () => {
  const wsArb = fc.constantFrom('ws-1', 'ws-2', 'ws-3');
  const viewArb: fc.Arbitrary<ShellView> = fc.oneof(
    wsArb.map(workspaceId => ({ kind: 'bot' as const, workspaceId })),
    fc.record({
      kind: fc.constant('matter' as const),
      workspaceId: wsArb,
      matter: fc.record({
        matterId: fc.constantFrom('m1', 'm2'),
        number: fc.constantFrom(1, 2),
        title: fc.constant('Matter'),
        dossier: fc.constantFrom('report' as const, 'spec' as const, 'diff' as const, 'timeline' as const),
        focusDecision: fc.boolean(),
      }),
    }),
    fc.record({
      kind: fc.constant('task' as const),
      workspaceId: wsArb,
      sessionId: fc.constantFrom('s1', 's2'),
    }),
  );
  const opArb = fc.oneof(
    fc.record({ kind: fc.constant('nav' as const), view: viewArb }),
    fc.record({ kind: fc.constant('back' as const) }),
    fc.record({ kind: fc.constant('fwd' as const) }),
    fc.record({ kind: fc.constant('prune' as const), ws: wsArb }),
  );
  fc.assert(fc.property(fc.array(opArb, { minLength: 1, maxLength: 80 }), (ops) => {
    let state = initialNavigationState('ws-1');
    for (const op of ops) {
      if (op.kind === 'nav') {
        const prev = state;
        state = navigateTo(state, op.view);
        const cur = state.stack[state.index];
        assert.ok(cur);
        if (op.view.kind === 'matter' && cur.kind === 'matter') {
          assert.equal(cur.matter.dossier, op.view.matter.dossier);
          assert.equal(cur.matter.focusDecision, op.view.matter.focusDecision);
        }
        assert.ok(state.stack.length <= 50);
        if (prev.stack[prev.index] && viewsEqual(prev.stack[prev.index]!, op.view)) {
          assert.equal(state.stack.length, prev.stack.length);
        }
      } else if (op.kind === 'back') {
        state = navigateBack(state);
      } else if (op.kind === 'fwd') {
        state = navigateForward(state);
      } else {
        state = pruneDeletedWorkspace(state, op.ws);
        assert.ok(!state.stack.some(entry => entry.workspaceId === op.ws));
      }
      assert.ok(state.stack.length <= 50);
      if (state.stack.length === 0) {
        assert.equal(state.index, -1);
      } else {
        assert.ok(state.index >= 0 && state.index < state.stack.length);
      }
      for (let i = 1; i < state.stack.length; i += 1) {
        assert.equal(
          viewsEqual(state.stack[i - 1]!, state.stack[i]!),
          false,
          `adjacent duplicate at index ${i - 1}/${i}`,
        );
      }
    }
  }), propertyOptions);
});

test('property_bot_reply_continuity_unique_paragraph_ids', () => {
  fc.assert(fc.property(
    fc.array(fc.stringMatching(/^[a-z0-9 ]{1,20}$/), { minLength: 1, maxLength: 8 }),
    (texts) => {
      const userMsg = {
        id: 'u-1',
        kind: 'user_input',
        role: 'user',
        inputId: 'in-1',
        content: 'hello',
        replyTo: [],
        dispositions: [],
        cards: [],
        meta: {},
        createdAt: '2026-01-01T00:00:00Z',
      } as unknown as BotChatMessage;
      const replies = texts.map((content, idx) => ({
        id: `r-${idx}`,
        kind: 'agent_reply',
        role: 'assistant',
        turnId: 'same-turn',
        content,
        replyTo: ['u-1'],
        dispositions: [],
        cards: [],
        meta: {},
        createdAt: `2026-01-01T00:00:0${idx}Z`,
      } as unknown as BotChatMessage));
      const messages = [userMsg, ...replies];
      const rows: ConversationDisplayRow[] = messages.map(message => ({ type: 'message', message }));
      const viewRows = continuousReplyRows(rows, messages, [], []);
      for (const row of viewRows) {
        if (row.type !== 'reply') continue;
        const ids = row.paragraphs.map(p => p.id);
        assert.equal(new Set(ids).size, ids.length, `duplicate paragraph ids: ${ids.join(',')}`);
      }
    },
  ), propertyOptions);
});

test('property_composer_edit_transactions_undo_redo_and_clock_safety', () => {
  const stepArb = fc.oneof(
    fc.record({ kind: fc.constant('type' as const), text: fc.stringMatching(/^[a-z]{0,12}$/), dt: fc.integer({ min: -5000, max: 2000 }), typing: fc.boolean() }),
    fc.record({ kind: fc.constant('undo' as const) }),
    fc.record({ kind: fc.constant('redo' as const) }),
  );
  fc.assert(fc.property(fc.array(stepArb, { minLength: 1, maxLength: 50 }), (steps) => {
    let clock = 10_000;
    const tx = createComposerEditTransactions(() => clock);
    let current = { text: '', start: 0, end: 0 };
    tx.reset(current);
    for (const step of steps) {
      if (step.kind === 'type') {
        clock += step.dt;
        const next = { text: step.text, start: step.text.length, end: step.text.length };
        tx.record(current, next, step.typing ? 'typing' : 'edit');
        current = next;
      } else if (step.kind === 'undo') {
        const beforeUndo = current.text;
        const undone = tx.undo(current.text);
        if (undone) {
          assert.notEqual(undone.text, beforeUndo, 'undo must never be a no-op returning identical text');
          const redone = tx.redo(undone.text);
          assert.ok(redone);
          assert.equal(redone.text, beforeUndo, 'redo immediately after undo must restore exact text');
          // Step back to undone state
          const undoneAgain = tx.undo(redone.text);
          assert.ok(undoneAgain);
          current = undoneAgain;
        }
      } else {
        const redone = tx.redo(current.text);
        if (redone) current = redone;
      }
    }
  }), propertyOptions);
});
