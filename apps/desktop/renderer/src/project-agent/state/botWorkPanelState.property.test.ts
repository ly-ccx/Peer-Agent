import assert from 'node:assert/strict';
import test from 'node:test';
import fc from 'fast-check';
import type { MatterList, MatterSummary } from '@peer-agent/protocol';
import { propertyOptions } from '../../../../scripts/test-support/property-options.ts';
import { workPanelGroups, workPanelPreviewLimit, type WorkPanelLane } from './botWorkPanelState.ts';
import { indexBotWork } from './botWorkState.ts';
import { readDrawerSession } from './drawerState.ts';

const facts = fc.uniqueArray(fc.record({
  id: fc.uuid(),
  isMatter: fc.boolean(),
  copies: fc.integer({ min: 1, max: 3 }),
  order: fc.integer(),
}), { minLength: 8, maxLength: 8, selector: fact => fact.id });

test('work panel counts unique business entities before previewing five doing rows', () => {
  fc.assert(fc.property(facts, entries => {
    // Five active entities plus aliases have zero overflow. A sixth independent entity has one.
    for (const doingCount of [5, 6]) {
      const sessions = [];
      const list: MatterSummary[] = [];
      const expected: Record<WorkPanelLane, Set<string>> = { doing: new Set(), needsYou: new Set(), closed: new Set() };
      for (const [index, fact] of entries.entries()) {
        if (index === 5 && doingCount === 5) continue;
        const lane = index === 6 ? 'needsYou' : index === 7 ? 'closed' : 'doing';
        // Include at least one Matter with a linked delegated session and one standalone session.
        const isMatter = index === 0 || (index > 1 && fact.isMatter);
        expected[lane].add((isMatter ? 'matter:' : 'session:') + fact.id);
        const session = readDrawerSession({
          sessionId: isMatter ? 'child-' + fact.id : fact.id, title: 'Shared title',
          status: lane === 'closed' ? 'accepted' : 'running',
          ...(isMatter ? { matterId: fact.id } : {}),
          ...(lane === 'needsYou' ? { followUp: { owner: 'user', inCurrentList: true, reason: 'awaiting_human_gate' } } : {}),
        })!;
        for (let copy = 0; copy < fact.copies; copy++) {
          sessions.push({ order: fact.order, session });
          if (isMatter) list.push({
            matterId: fact.id, title: session.title, number: index + 1, status: lane === 'closed' ? 'delivered' : 'in_progress',
            revision: 1, briefRevision: 1, needsYou: lane === 'needsYou', waitReason: null, cancelReason: null,
            cancelSettling: false, lastEffectiveChangeAt: '2026-12-02T10:00:00Z',
          });
        }
      }
      const byRank = sessions.sort((a, b) => a.order - b.order).map(row => row.session);
      const project = (matters: MatterSummary[], rows: typeof byRank) => {
        const page: MatterList = {
          active: matters.filter(m => m.status === 'in_progress'), needsYou: matters.filter(m => m.needsYou),
          delivered: matters.filter(m => m.status === 'delivered'), cancelled: [],
          activeCount: expected.doing.size, cancelledCount: 0, activeCursor: null, needsYouCursor: null,
          deliveredCursor: null, cancelledCursor: null,
        };
        return workPanelGroups(page, indexBotWork(rows, true));
      };
      const groups = project(list, byRank);
      const reordered = project([...list].reverse(), [...byRank].reverse());
      for (const lane of ['doing', 'needsYou', 'closed'] as const) {
        const ids = groups[lane].map(row => row.id);
        assert.equal(ids.length, expected[lane].size);
        assert.deepEqual(new Set(ids), expected[lane]);
        assert.deepEqual(reordered[lane].map(row => row.id), ids);
      }
      const preview = groups.doing.slice(0, workPanelPreviewLimit('doing'));
      assert.equal(preview.length, 5);
      assert.equal(groups.doing.length - preview.length, doingCount - 5);
    }
  }), propertyOptions);
});
