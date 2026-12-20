import assert from 'node:assert/strict';
import test from 'node:test';
import fc from 'fast-check';
import { emptyInputDraft, type ProjectInputRecoveryPort } from '@peer-agent/protocol';
import { createProjectInputRecovery } from './projectInputRecovery.ts';
import { propertyOptions } from '../../../../scripts/test-support/property-options.ts';
import { createConversationPager } from './conversationPager.ts';

function gate() {
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  return { release, pending };
}

const visits = fc.array(fc.record({
  workspace: fc.constantFrom('a', 'b', 'c'), order: fc.integer(), text: fc.string({ maxLength: 24 }),
}), { minLength: 2, maxLength: 8 });

test('only the live conversation generation publishes its delta after switching Bots', async () => {
  await fc.assert(fc.asyncProperty(visits, async sequence => {
    const pending = [];
    const published: string[][] = [];
    let current: ReturnType<typeof createConversationPager> | undefined;
    for (const [generation, visit] of sequence.entries()) {
      current?.stop();
      const base = visit.workspace + '-' + generation;
      const started = gate();
      const response = gate();
      current = createConversationPager({
        seed: { latest: { messages: [], nextCursor: null, sourceVersion: base } },
        read: async ({ sourceVersion }) => {
          assert.equal(sourceVersion, base);
          started.release();
          await response.pending;
          return {
            ok: true, status: 'delta', sourceVersion: base + '-next', baseSourceVersion: base, hasMore: false,
            messages: [{ id: base, kind: 'agent_reply', role: 'assistant', content: visit.text }],
          };
        },
        publish: ({ messages }) => published.push(messages.map(row => row.id)),
      });
      pending.push({ generation, base, response, order: visit.order, refresh: current.refresh() });
      await started.pending;
    }
    const expected: string[][] = [];
    for (const request of pending.sort((a, b) => a.order - b.order)) {
      request.response.release();
      await request.refresh;
      if (request.generation === sequence.length - 1) expected.push([request.base]);
      assert.deepEqual(published, expected);
    }
    current?.stop();
  }), propertyOptions);
});

test('late draft saves and subsequent reads retain the original workspace', async () => {
  await fc.assert(fc.asyncProperty(visits, async sequence => {
    const saved = new Map<string, { text: string; revision: number }>();
    const gates = new Map<string, ReturnType<typeof gate>>();
    const port: ProjectInputRecoveryPort = {
      async read({ workspaceId }) {
        const row = saved.get(workspaceId);
        return { ok: true, snapshot: {
          revision: row?.revision ?? 0, draft: { ...emptyInputDraft(), text: row?.text ?? '' }, pending: [],
        } };
      },
      async write({ workspaceId, draft, revision }) {
        await gates.get(workspaceId)?.pending;
        if (revision !== (saved.get(workspaceId)?.revision ?? 0)) throw Error('stale draft revision');
        saved.set(workspaceId, { text: draft.text, revision: revision + 1 });
        return { ok: true, revision: revision + 1 };
      },
      submit: async () => { throw Error('editing must never submit a draft'); },
    };
    const sessionFor = (workspaceId: string) => createProjectInputRecovery({
      workspaceId, surface: 'desktop', port, createId: () => { throw Error('unexpected submission'); },
    });
    const sessions = new Map<string, ReturnType<typeof sessionFor>>();
    const expected = new Map<string, string>();
    const flushes = [];
    for (const [index, visit] of sequence.entries()) {
      const workspace = index < 2 ? ['a', 'b'][index] : visit.workspace;
      let session = sessions.get(workspace);
      if (!session) {
        session = sessionFor(workspace);
        assert.ok(await session.load());
        sessions.set(workspace, session);
        gates.set(workspace, gate());
      }
      const text = workspace + '-' + index + visit.text;
      session.edit({ text });
      expected.set(workspace, text);
      flushes.push(session.flush());
    }
    // Return old acknowledgments while every composer still owns its newer edits.
    for (const visit of [...sequence].sort((a, b) => a.order - b.order)) {
      gates.get(visit.workspace)?.release();
      await Promise.resolve();
      for (const [id, session] of sessions) assert.equal(session.getSnapshot().draft.text, expected.get(id));
    }
    for (const response of gates.values()) response.release();
    assert.ok((await Promise.all(flushes)).every(Boolean));
    for (const [id, session] of sessions) {
      assert.ok(await session.dispose());
      const reopened = sessionFor(id);
      assert.ok(await reopened.load());
      assert.equal(reopened.getSnapshot().draft.text, expected.get(id));
      await reopened.dispose();
    }
  }), propertyOptions);
});
