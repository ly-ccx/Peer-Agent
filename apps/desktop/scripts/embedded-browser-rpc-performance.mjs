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
    const { model, bots, seeded, launch } = await desktopFixture(t);
    const { app, page } = await launch();
    const workspaceId = bots[0],
      conversationId = seeded.bots[0].conversationId;
    const api = (method, payload) => page.evaluate(([m, p]) => window.peerAgent[m](p), [method, payload]);
    const site = createServer((req, res) => {
      res.setHeader('Content-Type', 'text/html');
      res.end('<title>Station ' + req.url.slice(1) + '</title><h1>Water level</h1>');
    });
    await new Promise((r) => site.listen(0, '127.0.0.1', r));
    t.after(() => site.close());
    await page.locator('[data-entry="bot:' + workspaceId + '"]').click();
    await page.getByRole('button', { name: '工作区', exact: true }).click();
    const result = { cold: [], hot: [] };
    const known = new Set();
    const seen = new Set();
    for (let i = 0; i < 30; i++) {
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
      for (const label of ['cold', 'hot']) {
        let duration;
        model.responses.push(
          { name: 'browser_session', args: { action: 'open', targetKind: 'embedded_workbench' } },
          (req) => {
            const entry = JSON.parse(req.messages.findLast((x) => x.role === 'tool').content);
            duration = entry.contextCreationMicros / 1000;
            assert.ok(Number.isFinite(duration), JSON.stringify(entry));
            return 'Station timing ' + i + ' ' + label + ' complete.';
          },
        );
        assert.ok(
          (
            await api('projectAgentSubmitInput', {
              workspaceId,
              inputId: randomUUID(),
              surface: 'desktop',
              text: 'Open station ' + i + ' ' + label,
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
          return duration !== undefined;
        }, 'authenticated Core receipt');
        await until(
          () => app.evaluate(({ webContents }, id) => !webContents.fromId(id).debugger.isAttached(), id),
          'previous lease released',
        );
        assert.equal(await guest.evaluate((view) => view.getWebContentsId()), id);
        result[label].push(duration);
        console.log('SAMPLE', i, label, duration);
      }
    }
    function stats(samples) {
      const sorted = [...samples].sort((a, b) => a - b);
      return { samples, p50Ms: sorted[14], p95Ms: sorted[28] };
    }
    const timing = {
      cold: stats(result.cold),
      hot: stats(result.hot),
      guestCount: known.size,
      source:
        'Rust contextCreationMicros in browser_session result, including authenticated NDJSON attach and visible guest acknowledgment',
    };
    console.log(JSON.stringify(timing));
    assert.ok(timing.cold.p95Ms <= 80 && timing.hot.p95Ms <= 80);
  },
);
