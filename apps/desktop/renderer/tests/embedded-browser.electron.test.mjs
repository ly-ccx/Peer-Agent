import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { desktopFixture, until, wait } from './desktop-test-fixture.mjs';

// Keep each turn within the real host tool budget. Each observation and each click requires
// independent grants for both exact origins. No browser command comes from the renderer.
for (const offset of [0, 5])
  test('Electron guest coordinate verification, series ' + (offset / 5 + 1), { timeout: 120000 }, async (t) => {
    const { model, seeded, bots, launch } = await desktopFixture(t, {
      args: ['--force-color-profile=srgb', '--site-per-process', '--force-device-scale-factor=2'],
      windowMode: 'inactive',
    });
    const { app, page } = await launch();
    await page.locator('[data-entry="bot:' + bots[0] + '"]').click();
    const api = (name, params) =>
      page.evaluate(([method, input]) => window.peerAgent[method](input), [name, params]);
    let childOrigin;
    const pageBody = () =>
      '<!doctype html><title>Coordinate fixture</title><style>*{margin:0}body{height:1800px}iframe{position:absolute;left:12px;top:220px;border:0;width:340px;height:380px}</style><h1>Station geometry</h1><iframe src="' +
      childOrigin +
      '/child"></iframe>';
    const childBody =
      '<!doctype html><title>Child frame</title><style>*{margin:0}section{height:150px;overflow:auto}article{position:relative;height:800px}button{position:absolute;left:12px;top:148px;width:80px;height:40px;border:0;background:rgb(10,60,110);color:transparent}button[data-hit]{background:rgb(32,170,90)}</style><section><article><button aria-label="Station target" onclick="this.dataset.hit=1;window.hit=[event.clientX,event.clientY]">Station target</button></article></section>';
    const fixture = createServer((req, res) => {
      res.setHeader('Content-Type', 'text/html; charset=utf-8');
      res.end(req.url === '/child' ? childBody : pageBody());
    });
    await new Promise((r) => fixture.listen(0, '127.0.0.1', r));
    t.after(() => fixture.close());
    const origin = 'http://127.0.0.1:' + fixture.address().port;
    childOrigin = 'http://localhost:' + fixture.address().port;
    const relatedOrigins = [{ origin: childOrigin, localPreview: true }];
    let profile;
    const samples = [];
    const last = (req) => JSON.parse(req.messages.findLast((m) => m.role === 'tool')?.content ?? '{}');
    const guard = (result) => {
      if (result.error || result.status === 'failed') throw Error(JSON.stringify(result));
    };
    model.responses.push(
      { name: 'browser_session', args: { action: 'open', targetKind: 'embedded_workbench' } },
      (req) => {
        profile = last(req).profileId;
        return {
          name: 'browser_navigate',
          args: { url: origin + '/', localPreview: true, relatedOrigins, profileId: profile },
        };
      },
    );
    for (let k = 0; k < 5; k++) {
      const zoom = [1, 1.25, 1.5, 2][(k + offset) % 4];
      model.responses.push(
        async (req) => {
          guard(last(req));
          await until(
            () =>
              app.evaluate(({ webContents }) => {
                const g = webContents.getAllWebContents().find((w) => w.getType() === 'webview');
                return g?.mainFrame.framesInSubtree.some((f) => f.url.endsWith('/child'));
              }),
            'child frame',
            4000,
          );
          const state = await app.evaluate(async ({ webContents }, zoom) => {
            const g = webContents.getAllWebContents().find((w) => w.getType() === 'webview');
            const f = g.mainFrame.framesInSubtree.find((f) => f.url.endsWith('/child'));
            await g.mainFrame.executeJavaScript('window.scrollTo(0,160)');
            const dpr = await f.executeJavaScript(
              'document.documentElement.style.zoom=' +
                zoom +
                ';document.querySelector("section").scrollTop=124;delete document.querySelector("button").dataset.hit;delete window.hit;devicePixelRatio',
            );
            return [dpr, g.mainFrame.processId, f.processId];
          }, zoom);
          assert.notEqual(state[1], state[2]);
          assert.equal(state[0], 2);
          return {
            name: 'browser_observe',
            args: { origin, profileId: profile, relatedOrigins, localPreview: true },
          };
        },
        (req) => {
          const result = last(req);
          guard(result);
          const obs = typeof result.summary === 'string' ? JSON.parse(result.summary) : result;
          const ref = obs.text
            ?.split('\n')
            .find((r) => r.includes('Station target') && r.includes('@e'))
            ?.match(/@e\d+/)?.[0];
          assert.ok(ref, JSON.stringify(result).slice(0, 1200));
          return {
            name: 'browser_interact',
            args: {
              action: 'click',
              origin,
              profileId: profile,
              relatedOrigins,
              localPreview: true,
              ref,
              snapshotRev: obs.snapshotRev,
            },
          };
        },
        async (req) => {
          const result = last(req);
          guard(result);
          const sample = await app.evaluate(async ({ webContents }) => {
            const g = webContents.getAllWebContents().find((w) => w.getType() === 'webview');
            const f = g.mainFrame.framesInSubtree.find((f) => f.url.endsWith('/child'));
            const b = await f.executeJavaScript(
              '(()=>{const r=document.querySelector("button").getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2,hit:window.hit,zoom:parseFloat(document.documentElement.style.zoom),dpr:devicePixelRatio,innerScroll:document.querySelector("section").scrollTop}})()',
            );
            const frame = await g.mainFrame.executeJavaScript(
              '(()=>{const r=document.querySelector("iframe").getBoundingClientRect();return [r.x,r.y,scrollY]})()',
            );
            const image = await g.capturePage({
              x: Math.round(frame[0] + b.x - 4),
              y: Math.round(frame[1] + b.y - 4),
              width: 1,
              height: 1,
            });
            const color = image.toBitmap({ scaleFactor: 1 });
            return {
              ...b,
              frame,
              pixel: Array.from(color.subarray(0, 3)).reverse(),
              offset: b.hit?.map((n, i) => n - [b.x, b.y][i]),
            };
          });
          t.diagnostic(JSON.stringify(sample));
          samples.push(sample);
          assert.equal(sample.frame[2], 160);
          assert.equal(sample.innerScroll, 124);
          assert.deepEqual(sample.offset, [0, 0]);
          assert.deepEqual(sample.pixel, [32, 170, 90]);
          if (k === 4) return '十个坐标样本已记录。';
          // The next observation uses its own Grant and fresh references.
          return await model.responses.shift()(req);
        },
      );
    }
    const sent = await api('projectAgentSubmitInput', {
      workspaceId: bots[0],
      inputId: randomUUID(),
      surface: 'desktop',
      text: '在工作台核对离线测试页面。',
    });
    assert.ok(sent.ok);
    const seen = new Set();
    for (let i = 0; i < 180; i++) {
      const cards = await api('projectAgentListApprovals', {
        workspaceId: bots[0],
        conversationId: seeded.bots[0].conversationId,
        directTurn: true,
      });
      for (const card of cards.directCards ?? []) {
        if (!card.allowedDecisions || seen.has(card.refs.approvalId)) continue;
        seen.add(card.refs.approvalId);
        assert.ok(
          (
            await api('projectAgentDecideApproval', {
              workspaceId: bots[0],
              approvalId: card.refs.approvalId,
              decision: 'approve',
              duration: 'once',
            })
          ).ok,
        );
      }
      if (model.errors.length) throw model.errors[0];
      if (samples.length === 5) break;
      await wait(250);
    }

    assert.equal(samples.length, 5);
    assert.deepEqual(model.errors, []);
  });

test(
  'B11 live guest state survives switching, with URL-only cold recovery and no crash replay',
  { timeout: 95000 },
  async (t) => {
    const fixture = await desktopFixture(t, { windowMode: 'inactive' });
    const workspaceId = fixture.bots[0];
    const responses = [];
    const site = createServer((req, res) => {
      responses.push({ method: req.method, url: req.url });
      res.setHeader('Content-Type', 'text/html;charset=utf-8');
      res.end(
        '<title>Survey</title><main style="min-height:4000px"><input name="draft"><button>Send</button></main>',
      );
    });
    await new Promise((resolve) => site.listen(0, '127.0.0.1', resolve));
    t.after(() => site.close());
    const url = 'http://127.0.0.1:' + site.address().port + '/survey';
    async function enter() {
      const run = await fixture.launch();
      await run.page.locator('[data-entry="bot:' + workspaceId + '"]').click();
      await run.page.getByRole('button', { name: '工作区', exact: true }).click();
      return run;
    }
    let { app, page } = await enter();
    const button = (name) => page.getByRole('button', { name, exact: true });
    async function open(target) {
      await button('新标签页').click();
      const address = page.locator('.resource-address input');
      await address.fill(target);
      await address.press('Enter');
    }
    const guest = () => page.locator('webview.browser-webview[data-active="true"]');
    const readGuest = (expression) => guest().evaluate((view, js) => view.executeJavaScript(js), expression);
    const ready = () =>
      until(
        () => readGuest("!!document.querySelector('input[name=draft]')").catch(() => false),
        'live fixture document',
      );
    await open(url);
    await ready();
    const id = await guest().evaluate((view) => view.getWebContentsId());
    await readGuest(`document.querySelector('input').value = 'unsent';
    window.fixtureNonce = crypto.randomUUID();
    history.pushState({ fixture: true }, '', '#mark');
    window.scrollTo(0, 420);`);
    const snapshot = () =>
      readGuest(
        `({ nonce:window.fixtureNonce, value:document.querySelector('input').value, history:history.state, scroll:scrollY })`,
      );
    const before = await snapshot();
    assert.equal(before.scroll, 420);
    await button('新标签页').click();
    await page.getByRole('tab', { name: /Survey/ }).click();
    assert.equal(await guest().evaluate((view) => view.getWebContentsId()), id);
    assert.deepEqual(await snapshot(), before);
    await until(async () => {
      const saved = JSON.parse(await readFile(path.join(fixture.home, 'settings.json'), 'utf8'));
      return Object.values(saved.workbench?.browserSessions ?? {}).some((session) =>
        session.tabs?.some((tab) => tab.url?.startsWith(url)),
      );
    }, 'registered URL persisted');
    await fixture.closeApp();
    ({ app, page } = await enter());
    await page.getByRole('tab', { name: /Survey/ }).click();
    await page.locator('.browser-recovery-notice').waitFor();
    await ready();
    assert.equal(await readGuest("document.querySelector('input').value"), '');
    assert.equal(await readGuest('typeof window.fixtureNonce'), 'undefined');
    assert.equal(await readGuest('history.state'), null);
    const reopenedId = await guest().evaluate((view) => view.getWebContentsId());
    await app.evaluate(
      ({ webContents }, guestId) => webContents.fromId(guestId).forcefullyCrashRenderer(),
      reopenedId,
    );
    await page.locator('.browser-error').waitFor();
    await guest().evaluate((view) => {
      view.dispatchEvent(new Event('did-stop-loading'));
      view.dispatchEvent(new Event('did-navigate'));
    });
    assert.ok(await page.locator('.browser-error').isVisible());
    await page.locator('.browser-error-retry').click();
    await ready();
    assert.equal(await readGuest("document.querySelector('input').value"), '');
    assert.ok(responses.every((request) => request.method === 'GET'));
  },
);

test(
  'B12/B21 native copy preserves its source and Design Mode admits only the original living draft',
  { timeout: 70000 },
  async (t) => {
    const { model, bots, seeded, launch } = await desktopFixture(t, { windowMode: 'inactive' });
    const { page, app } = await launch();
    const [workspaceId, other] = bots;
    const conversationId = seeded.bots[0].conversationId;
    const api = (method, payload) => page.evaluate(([m, p]) => window.peerAgent[m](p), [method, payload]);
    const button = (name) => page.getByRole('button', { name, exact: true });
    await page.locator('[data-entry="bot:' + workspaceId + '"]').click();
    const site = createServer((_req, res) => {
      res.setHeader('Content-Type', 'text/html;charset=utf-8');
      res.end(
        '<!doctype html><title>Station</title><style>body{background:teal}button{margin:40px;padding:20px}</style><button onclick="window.siteClicks++">Station log</button><script>window.siteClicks=0</script>',
      );
    });
    await new Promise((resolve) => site.listen(0, '127.0.0.1', resolve));
    t.after(() => site.close());
    const origin = 'http://127.0.0.1:' + site.address().port;
    const hold = Promise.withResolvers();
    let profileId;
    model.responses.push(
      { name: 'browser_session', args: { action: 'open', targetKind: 'embedded_workbench' } },
      (req) => {
        profileId = JSON.parse(req.messages.at(-1).content).profileId;
        assert.ok(profileId);
        return { name: 'browser_navigate', args: { url: origin + '/', profileId, localPreview: true } };
      },
      () => ({ name: 'browser_observe', args: { origin, profileId, localPreview: true, screenshot: true } }),
      async () => {
        await hold.promise;
        return 'Observed.';
      },
    );
    try {
      assert.ok(
        (
          await api('projectAgentSubmitInput', {
            workspaceId,
            inputId: randomUUID(),
            surface: 'desktop',
            text: 'Review the station.',
          })
        ).ok,
      );
      const approved = new Set();
      await until(async () => {
        assert.deepEqual(model.errors, []);
        const cards = await api('projectAgentListApprovals', { workspaceId, conversationId, directTurn: true });
        for (const card of cards.directCards ?? []) {
          const id = card.refs.approvalId;
          if (card.allowedDecisions && !approved.has(id)) {
            approved.add(id);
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
        }
        return model.responses.length === 0;
      }, 'approved observation');
      await button('接管').click();
      await page.locator('.browser-control-bar[data-phase="UserTakeover"]').waitFor();
      await button('设计拾取').click();
      await page.getByText('请点选网页元素').waitFor();
      const source = page.locator('webview.browser-webview[data-active="true"]');
      const guestId = await source.evaluate((view) => view.getWebContentsId());
      const frame = () =>
        app.evaluate(({ webContents }, id) => webContents.fromId(id).mainFrame.frameToken, guestId);
      const originalFrame = await frame();
      await app.evaluate(async ({ webContents }, id) => {
        const guest = webContents.fromId(id);
        const pt = await guest.executeJavaScript(
          '(()=>{const r=document.querySelector("button").getBoundingClientRect();return {x:Math.round(r.x+r.width/2),y:Math.round(r.y+r.height/2)}})()',
        );
        guest.focus();
        guest.sendInputEvent({ type: 'mouseMove', ...pt });
        guest.sendInputEvent({ type: 'mouseDown', button: 'left', clickCount: 1, ...pt });
        guest.sendInputEvent({ type: 'mouseUp', button: 'left', clickCount: 1, ...pt });
      }, guestId);
      await page.locator('.browser-selection-caption').waitFor();
      const draft = await until(
        async () =>
          (
            await api('projectAgentReadInputDraft', { workspaceId, surface: 'desktop' })
          ).snapshot?.draft.resourceFeedback?.find((row) => row.selection.kind === 'design'),
        'draft persistence',
      );
      assert.equal(await source.evaluate((view) => view.executeJavaScript('window.siteClicks')), 0);
      const submit = (owner, chip) =>
        api('projectAgentSubmitInput', {
          workspaceId: owner,
          inputId: randomUUID(),
          text: '',
          surface: 'desktop',
          resourceFeedback: [chip],
        });
      assert.equal((await submit(other, draft)).code, 'RESOURCE_FEEDBACK_SOURCE_CHANGED');
      const changed = structuredClone(draft);
      changed.selection.documentEpoch++;
      assert.equal((await submit(workspaceId, changed)).code, 'RESOURCE_FEEDBACK_SOURCE_CHANGED');
      assert.equal(
        (await api('projectAgentReadInputDraft', { workspaceId: other, surface: 'desktop' })).snapshot.draft
          .resourceFeedback?.length ?? 0,
        0,
      );
      await button('另开网址副本').click();
      await until(
        () =>
          app
            .evaluate(async ({ BrowserWindow }, expected) => {
              const win = BrowserWindow.getAllWindows().find((w) =>
                w.contentView.children.some((view) => view.webContents),
              );
              const view = win?.contentView.children.find((v) => v.webContents);
              if (!win?.isVisible() || !view || view.getBounds().height < 1) return false;
              const guest = view.webContents;
              if (guest.isLoading() || guest.getURL() !== expected) return false;
              const before = guest.mainFrame.frameToken;
              const chrome = await win.webContents.capturePage();
              const content = await guest.capturePage();
              if (chrome.isEmpty() || content.isEmpty() || before !== guest.mainFrame.frameToken) return false;
              win.close();
              return true;
            }, origin + '/')
            .catch((error) => {
              if (String(error).includes('UnknownVizError')) return false;
              throw error;
            }),
        'native chrome and guest capture from the same document',
      );
      assert.equal(await frame(), originalFrame);
      await button('撤销观测授权').click();
      await page.getByText('本次观测授权已撤销').waitFor();
      assert.equal((await submit(workspaceId, draft)).code, 'RESOURCE_FEEDBACK_SOURCE_CHANGED');
      await button('交还 Bot').click();
      await page.locator('.browser-control-bar[data-phase="ForceReobserve"]').waitFor();
    } finally {
      hold.resolve();
    }
  },
);

test('handback keeps the real Fetch supervisor and subsequent browser input alive', { timeout: 60000 }, async (t) => {
  const { model, bots: [workspaceId], seeded, launch } = await desktopFixture(t, { windowMode: 'inactive' });
  const { page, app } = await launch();
  await page.locator('[data-entry="bot:' + workspaceId + '"]').click();
  const seen = [];
  const site = createServer((req, res) => {
    seen.push(req.url);
    res.setHeader('Content-Type', 'text/html;charset=utf-8');
    res.end('<title>Handback</title><button onclick="window.clicked=true">Resume test</button>');
  });
  await new Promise((resolve) => site.listen(0, '127.0.0.1', resolve));
  t.after(() => site.close());
  const origin = 'http://127.0.0.1:' + site.address().port;
  const api = (method, input) => page.evaluate(([m, p]) => window.peerAgent[m](p), [method, input]);
  const result = (req) => {
    const tool = req.messages.findLast((m) => m.role === 'tool');
    assert.ok(tool, 'expected a structured browser tool result');
    const receipt = JSON.parse(tool.content);
    assert.ok(!receipt.error && receipt.status !== 'failed', JSON.stringify(receipt));
    return receipt;
  };
  let profileId;
  let clicked = false;
  model.responses.push(
    { name: 'browser_session', args: { action: 'open', targetKind: 'embedded_workbench' } },
    (req) => {
      profileId = result(req).profileId;
      return { name: 'browser_navigate', args: { url: origin + '/', profileId, localPreview: true } };
    },
    async () => {
      await until(() => seen.includes('/'), 'approved navigation');
      return { name: 'browser_session', args: { action: 'pause' } };
    },
    async () => {
      await page.locator('.browser-control-bar[data-phase="UserTakeover"]').waitFor();
      await page.getByRole('button', { name: '交还 Bot' }).click();
      await page.locator('.browser-control-bar[data-phase="ForceReobserve"]').waitFor();
      const rejected = await app.evaluate(async ({ webContents }) => {
        const guest = webContents.getAllWebContents().find((wc) => wc.getType() === 'webview');
        // The previous tool's grant has ended. A denied poll must settle even
        // before the next observeBegin, while the Core action gate is closed.
        return guest.executeJavaScript("fetch('/expired', {signal:AbortSignal.timeout(3000)}).then(()=>'sent', e=>e.name)");
      });
      assert.equal(rejected, 'TypeError', 'the expired grant blocks the poll before observation begins');
      await app.evaluate(({ webContents }) => {
        const guest = webContents.getAllWebContents().find((wc) => wc.getType() === 'webview');
        const send = guest.debugger.sendCommand.bind(guest.debugger);
        // Synchronize the fixture page with a live observation grant. The real
        // debugger, Rust supervisor and origin checks still handle each request.
        guest.debugger.sendCommand = async (method, ...args) => {
          if (method === 'Page.getFrameTree') {
            guest.debugger.sendCommand = send;
            await guest.executeJavaScript(`Promise.all([
              fetch('/allowed', {signal:AbortSignal.timeout(3000)}).then(r=>r.status, e=>e.name),
              fetch(location.origin.replace('127.0.0.1','localhost') + '/forbidden',
                {mode:'no-cors', signal:AbortSignal.timeout(3000)}).then(()=>'sent', e=>e.name)
            ]).then(r=>window.pollResults=r)`);
          }
          return send(method, ...args);
        };
      });
      return { name: 'browser_observe', args: { origin, profileId, localPreview: true } };
    },
    async (req) => {
      const receipt = result(req);
      const obs = typeof receipt.summary === 'string' ? JSON.parse(receipt.summary) : receipt;
      assert.match(obs.text, /Resume test/);
      const polls = await app.evaluate(({ webContents }) =>
        webContents.getAllWebContents().find((wc) => wc.getType() === 'webview').executeJavaScript('window.pollResults'));
      assert.deepEqual(polls, [200, 'TypeError']);
      assert.deepEqual(seen.filter((url) => ['/allowed', '/expired', '/forbidden'].includes(url)), ['/allowed']);
      await page.locator('.browser-control-bar[data-phase="AgentRunning"]').waitFor();
      return { name: 'browser_observe', args: { origin, profileId, localPreview: true } };
    },
    (req) => {
      const receipt = result(req);
      const obs = typeof receipt.summary === 'string' ? JSON.parse(receipt.summary) : receipt;
      const ref = obs.text.split('\n').find((line) => line.includes('Resume test'))?.match(/@e\d+/)?.[0];
      assert.ok(ref, obs.text);
      return { name: 'browser_interact', args: {
        action: 'click', profileId, origin, localPreview: true, snapshotRev: obs.snapshotRev, ref,
      } };
    },
    async (req) => {
      result(req);
      clicked = await app.evaluate(({ webContents }) =>
        webContents.getAllWebContents().find((wc) => wc.getType() === 'webview').executeJavaScript('window.clicked'));
      return 'Finished.';
    },
  );
  assert.ok((await api('projectAgentSubmitInput', {
    workspaceId, inputId: randomUUID(), surface: 'desktop', text: 'Check the local handback fixture.',
  })).ok);
  const approved = new Set();
  await until(async () => {
    if (model.errors.length) throw model.errors[0];
    const cards = await api('projectAgentListApprovals', {
      workspaceId, conversationId: seeded.bots[0].conversationId, directTurn: true,
    });
    for (const card of cards.directCards ?? []) {
      if (!card.allowedDecisions || approved.has(card.refs.approvalId)) continue;
      approved.add(card.refs.approvalId);
      assert.ok((await api('projectAgentDecideApproval', {
        workspaceId, approvalId: card.refs.approvalId, decision: 'approve', duration: 'once',
      })).ok);
    }
    return clicked;
  }, 'click using the fresh observation', 45000);
});
