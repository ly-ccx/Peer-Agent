// Run with the compiled Desktop, debug Core and vault fixture. Each measurement includes a real reverse RPC.
import test from 'node:test';
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { createServer } from 'node:http';
import { desktopFixture, until } from '../renderer/tests/desktop-test-fixture.mjs';
test(
  'registered guest cold and hot attach through authenticated reverse NDJSON',
  { timeout: 390000 },
  async (t) => {
    const site = createServer((req, res) => {
      res.setHeader('Content-Type', 'text/html');
      res.end('<title>Station ' + req.url.slice(1) + '</title><h1>Water level</h1>');
    });
    await new Promise((r) => site.listen(0, '127.0.0.1', r));
    t.after(() => site.close());
    const result = { cold: [], hot: [] };
    let guestCount = 0;
    // Each independent home bounds conversation history while preserving the cold/hot guest pair.
    for (let batch = 0; batch < 3; batch++) {
      await t.test('ten registered guest pairs in home ' + batch, async (batchTest) => {
        let activeSample;
        function respond(request) {
          const user = request.messages.findLastIndex((message) => message.role === 'user');
          if (!activeSample || request.messages[user]?.content !== activeSample.prompt) return 'Ready.';
          const last = request.messages.at(-1);
          if (last.role === 'user' && !activeSample.dispatched) {
            activeSample.dispatched = true;
            return { name: 'browser_session', args: { action: 'open', targetKind: 'embedded_workbench' } };
          }
          if (last.role === 'tool' && activeSample.dispatched && activeSample.duration === undefined) {
            const call = request.messages
              .slice(user + 1)
              .flatMap((message) => message.tool_calls ?? [])
              .find((candidate) => candidate.id === last.tool_call_id);
            assert.equal(call?.function.name, 'browser_session');
            const entry = JSON.parse(last.content);
            assert.ok(
              Number.isFinite(entry.contextCreationMicros) && entry.contextCreationMicros > 0,
              'Missing guest creation timing',
            );
            activeSample.duration = entry.contextCreationMicros / 1000;
          }
          return 'Complete.';
        }
        const { model, bots, seeded, launch } = await desktopFixture(batchTest, [], respond);
        const { app, page } = await launch();
        const workspaceId = bots[0],
          conversationId = seeded.bots[0].conversationId;
        const api = (method, payload) => page.evaluate(([m, p]) => window.peerAgent[m](p), [method, payload]);
        await page.locator('[data-entry="bot:' + workspaceId + '"]').click();
        await page.getByRole('button', { name: '工作区', exact: true }).click();
        const known = new Set();
        const seen = new Set();
        for (let i = batch * 10; i < (batch + 1) * 10; i++) {
          const url = 'http://127.0.0.1:' + site.address().port + '/station-' + i;
          await page.getByRole('button', { name: '新标签页', exact: true }).click();
          const address = page.locator('.resource-address input');
          await address.fill(url);
          await address.press('Enter');
          const guest = page.locator('webview.browser-webview[data-active="true"]');
          const id = await until(
            async () =>
              guest
                .evaluate((view, expected) => {
                  try {
                    return view.getURL() === expected && view.getWebContentsId();
                  } catch {
                    return false;
                  }
                }, url)
                .catch(() => false),
            'fresh registered guest',
          );
          assert.ok(!known.has(id));
          known.add(id);
          guestCount++;
          for (const label of ['cold', 'hot']) {
            activeSample = { prompt: 'Open station ' + i + ' ' + label };
            assert.ok(
              (
                await api('projectAgentSubmitInput', {
                  workspaceId,
                  inputId: randomUUID(),
                  surface: 'desktop',
                  text: activeSample.prompt,
                })
              ).ok,
            );
            await until(async () => {
              assert.deepEqual(model.errors, []);
              for (const row of (
                await api('projectAgentListApprovals', { workspaceId, conversationId, directTurn: true })
              ).directCards ?? []) {
                if (!row.allowedDecisions || seen.has(row.refs.approvalId)) continue;
                seen.add(row.refs.approvalId);
                assert.ok(
                  (
                    await api('projectAgentDecideApproval', {
                      workspaceId,
                      approvalId: row.refs.approvalId,
                      decision: 'approve',
                      duration: 'once',
                    })
                  ).ok,
                );
              }
              return activeSample.duration !== undefined;
            }, 'authenticated Core receipt');
            await until(
              () => app.evaluate(({ webContents }, id) => !webContents.fromId(id).debugger.isAttached(), id),
              'previous lease released',
            );
            assert.equal(await guest.evaluate((view) => view.getWebContentsId()), id);
            result[label].push(activeSample.duration);
            console.log('SAMPLE', i, label, activeSample.duration);
            activeSample = undefined;
          }
        }
      });
    }
    function stats(samples) {
      const sorted = [...samples].sort((a, b) => a - b);
      return { samples, p50Ms: sorted[14], p95Ms: sorted[28] };
    }
    const timing = {
      cold: stats(result.cold),
      hot: stats(result.hot),
      guestCount,
      source:
        'Rust contextCreationMicros in browser_session result, including authenticated NDJSON attach and visible guest acknowledgment',
    };
    assert.equal(guestCount, 30);
    assert.equal(result.cold.length, 30);
    assert.equal(result.hot.length, 30);
    console.log(JSON.stringify(timing));
    assert.ok(timing.cold.p95Ms <= 80 && timing.hot.p95Ms <= 80);
  },
);
