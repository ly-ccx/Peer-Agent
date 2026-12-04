import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { readFile, realpath, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import path from 'node:path';
import test from 'node:test';
import { createGoalPlanStore } from '@peer-agent/runtime-node';
import { desktopFixture, until } from './desktop-test-fixture.mjs';

test(
  'approved masked Goal capture and independently selected upload reach their original embedded target',
  { timeout: 90000 },
  async (t) => {
    const { bots, seeded, home, model, launch } = await desktopFixture(t, { windowMode: 'inactive' });
    const workspaceId = bots[0];
    const { conversationId, path: workspace } = seeded.bots[0];
    const folder = path.join(home, 'goal-plans');
    const plans = createGoalPlanStore({ storeDir: folder });
    const plan = plans.createPlan({
      conversationId,
      targetWorkspacePath: workspace,
      title: 'Station',
      goal: 'Review station record',
      tasks: [{ taskId: 'observe', title: 'Observe', status: 'pending', evidenceRefs: [] }],
    });
    const file = path.join(workspace, 'station.txt');
    await writeFile(file, 'Synthetic station notes');
    const selected = await realpath(file);
    const site = createServer((_req, res) => {
      res.setHeader('Content-Type', 'text/html;charset=utf-8');
      res.end(
        '<title>Station</title><main><h1>Station log</h1><label>Attach station log <input type="file" aria-label="Attach station log"></label></main>',
      );
    });
    await new Promise((resolve) => site.listen(0, '127.0.0.1', resolve));
    t.after(() => site.close());
    const origin = 'http://127.0.0.1:' + site.address().port;
    const { app, page } = await launch();
    const api = (method, payload) => page.evaluate(([m, p]) => window.peerAgent[m](p), [method, payload]);
    await page.locator('[data-entry="bot:' + workspaceId + '"]').click();
    const send = (text) =>
      api('projectAgentSubmitInput', { workspaceId, inputId: randomUUID(), surface: 'desktop', text });
    const cards = () => api('projectAgentListApprovals', { workspaceId, conversationId, directTurn: true });
    let profileId;
    const lastTool = (request) => JSON.parse(request.messages.findLast((item) => item.role === 'tool').content);
    const start = { name: 'browser_session', args: { action: 'open', targetKind: 'embedded_workbench' } };
    const navigate = (request) => {
      profileId = lastTool(request).profileId;
      assert.ok(profileId);
      return { name: 'browser_navigate', args: { profileId, url: origin + '/', localPreview: true } };
    };
    const observe = (extra = {}) => ({
      name: 'browser_observe',
      args: { profileId, origin, localPreview: true, screenshot: true, ...extra },
    });
    const seen = new Set();
    async function approveUntil(predicate) {
      return until(
        async () => {
          assert.deepEqual(model.errors, []);
          for (const row of (await cards()).directCards ?? []) {
            const id = row.refs.approvalId;
            if (!row.allowedDecisions || seen.has(id)) continue;
            if (row.refs.capabilityId === 'local.browser.transfer') return row;
            seen.add(id);
            assert.ok(
              (
                await api('projectAgentDecideApproval', {
                  workspaceId,
                  approvalId: id,
                  decision: 'approve',
                  duration: 'once',
                })
              ).ok,
            );
          }
          return predicate();
        },
        'the expected approved turn or pending upload',
        30000,
      );
    }
    model.responses.push(start, navigate, () => observe({ planId: plan.planId }), 'Goal image registered.');
    assert.ok((await send('Save an observation to the station plan.')).ok);
    await approveUntil(() => !model.responses.length);
    await page.getByText('Goal image registered.', { exact: true }).first().waitFor();
    assert.ok(
      plans
        .listEvidenceIndexForPlan(plan)
        .some(
          (row) =>
            row.capabilityId === 'local.browser.observe' &&
            row.planId === plan.planId &&
            row.artifactRefs.some((ref) => ref.startsWith('local-web-ui-artifact://')),
        ),
    );

    model.responses.push(
      start,
      navigate,
      () => observe(),
      (request) => {
        const observation = JSON.parse(lastTool(request).summary);
        const ref = observation.text
          .split('\n')
          .find((line) => line.includes('Attach station log') && line.includes('@e'))
          ?.split(' ')
          .at(-1);
        assert.ok(ref);
        return {
          name: 'browser_transfer',
          args: {
            profileId,
            origin,
            localPreview: true,
            ref,
            snapshotRev: observation.snapshotRev,
            action: 'upload',
            path: 'station.txt',
          },
        };
      },
      'Station file selected.',
    );
    await until(() => page.locator('.bot-composer textarea').isEnabled(), 'composer idle');
    assert.ok((await send('Select the station record for this upload.')).ok);
    const pending = await approveUntil(() => false);
    assert.ok(pending.refs.approvalId);
    // Replace only the native picker UI. Main passes its independent choice to the live Core.
    await app.evaluate(({ dialog }, chosen) => {
      globalThis.stationPickerCalls = 0;
      dialog.showOpenDialog = async () => {
        globalThis.stationPickerCalls++;
        return { canceled: false, filePaths: [chosen] };
      };
    }, selected);
    await page.getByRole('button', { name: /选择文件并允许本次/ }).click();
    await until(
      () =>
        app.evaluate(async ({ webContents }) => {
          const guest = webContents.getAllWebContents().find((w) => w.getType() === 'webview');
          return (
            globalThis.stationPickerCalls === 1 &&
            (await guest?.executeJavaScript("document.querySelector('input[type=file]')?.files.length === 1"))
          );
        }),
      'the physical site input received one chosen file',
    );
    assert.equal(JSON.stringify(await cards()).includes(selected), false);
    const ledger = await readFile(path.join(home, 'project-runtime', workspaceId, 'approvals.jsonl'), 'utf8');
    assert.ok(ledger.includes(pending.refs.approvalId));
    assert.equal(ledger.includes(selected), false);
  },
);
