import { setBotTheme } from '../../scripts/bot-theme-settings.mjs';
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { mkdir, readFile, realpath, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import path from 'node:path';
import test from 'node:test';
import { createFixtureGoalPlanStore as createGoalPlanStore } from '../../scripts/fixture-data-seeder.mjs';
import { desktopFixture, until } from './desktop-test-fixture.mjs';

test(
  'embedded approval cards preserve Goal capture, independent upload selection and click refusal',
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
        '<title>Station</title><main><h1>Station log</h1><button onclick="this.dataset.saved = 1">Save station view</button><label>Attach station log <input type="file" aria-label="Attach station log"></label></main>',
      );
    });
    await new Promise((resolve) => site.listen(0, '127.0.0.1', resolve));
    t.after(() => {
      site.close();
      site.closeAllConnections();
    });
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
      const opened = lastTool(request);
      profileId = opened.profileId;
      assert.ok(profileId, 'browser_session result: ' + JSON.stringify(opened));
      return { name: 'browser_navigate', args: { profileId, url: origin + '/', localPreview: true } };
    };
    const observe = (extra = {}) => ({
      name: 'browser_observe',
      args: { profileId, origin, localPreview: true, screenshot: true, ...extra },
    });
    const seen = new Set();
    async function approveUntil(predicate, stopAt = 'local.browser.transfer') {
      return until(
        async () => {
          assert.deepEqual(model.errors, []);
          for (const row of (await cards()).directCards ?? []) {
            const id = row.refs.approvalId;
            if (!row.allowedDecisions || seen.has(id)) continue;
            if (row.refs.capabilityId === stopAt) return row;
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

    const observedElement = (request, label) => {
      const observation = JSON.parse(lastTool(request).summary);
      const ref = observation.text.split('\n').find(line => line.includes(label) && line.includes('@e'))?.match(/@e\d+/)?.[0];
      assert.ok(ref);
      return { ref, snapshotRev: observation.snapshotRev };
    };
    model.responses.push(
      start,
      navigate,
      () => observe(),
      (request) => ({
        name: 'browser_transfer',
        args: {
          profileId,
          origin,
          localPreview: true,
          ...observedElement(request, 'Attach station log'),
          action: 'upload',
          path: 'station.txt',
        },
      }),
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

    await page.getByText('Station file selected.', { exact: true }).first().waitFor();
    model.responses.push(
      start,
      navigate,
      () => observe(),
      (request) => ({
        name: 'browser_interact',
        args: { profileId, origin, localPreview: true, action: 'click', ...observedElement(request, 'Save station view') },
      }),
      'Station review complete.',
    );
    await until(() => page.locator('.bot-composer textarea').isEnabled(), 'composer idle');
    assert.ok((await send('请在本地预览中点击保存当前视图。')).ok);
    const click = await approveUntil(() => false, 'local.browser.interact');
    const clickCard = page.locator('[data-card-id=' + JSON.stringify(click.cardId) + ']');
    await clickCard.getByText('在本地预览页执行点击', { exact: true }).waitFor();
    assert.equal(await clickCard.locator('.approval-card-target-value').textContent(), origin);
    assert.equal(await clickCard.locator('.approval-card-action-pill').textContent(), '点击元素');
    assert.match(await clickCard.locator('.approval-card-meta').innerText(), /受管本地预览会话.*不离开本机网络/);
    assert.deepEqual(await clickCard.locator('.approval-card-actions button').allTextContents(), ['拒绝', '仅这一次']);
    assert.equal(await clickCard.locator('.approval-card-actions button:disabled').count(), 0);
    assert.doesNotMatch(await clickCard.innerText(), /local\.browser\.interact|browser_interact|仅支持本次|额外来源/);
    const parameters = clickCard.getByRole('button', { name: '参数', exact: true });
    assert.equal(await parameters.getAttribute('aria-expanded'), 'false');
    assert.equal(await clickCard.locator('pre').isVisible(), false);
    await parameters.click();
    const raw = await clickCard.locator('pre').innerText();
    assert.match(raw, /^Capability: local\.browser\.interact/);
    assert.deepEqual(JSON.parse(raw.slice(raw.indexOf('\n') + 1)), JSON.parse(click.approvalReview));
    await parameters.click();
    assert.equal(await clickCard.locator('pre').isVisible(), false);

    const shots = process.env.PEER_APPROVAL_CARD_SHOTS;
    if (shots) {
      await mkdir(shots, { recursive: true });
      for (const theme of ['light', 'dark']) {
        if (await page.locator('html').getAttribute('data-theme') !== theme) await setBotTheme(page, theme);
        await page.waitForFunction(mode => document.documentElement.dataset.theme === mode, theme);
        await clickCard.scrollIntoViewIfNeeded();
        await page.mouse.move(12, 90);
        await page.screenshot({ path: path.join(shots, 'browser-local-' + theme + '.png'), animations: 'disabled' });
      }
    }
    await clickCard.getByRole('button', { name: '拒绝', exact: true }).click();
    await clickCard.getByText('已拒绝', { exact: true }).waitFor();
    assert.equal(await clickCard.locator('.approval-card-actions').count(), 0);
    assert.equal(await app.evaluate(async ({ webContents }, origin) => {
      const guest = webContents.getAllWebContents().find(window =>
        window.getType() === 'webview' && window.getURL() === origin + '/');
      return guest?.executeJavaScript("document.querySelector('button')?.dataset.saved === undefined");
    }, origin), true, 'the refused click did not reach the embedded page');

  },
);
