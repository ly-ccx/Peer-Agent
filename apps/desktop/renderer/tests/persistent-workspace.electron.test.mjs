import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { _electron } from 'playwright-core';
import { CredentialHelperClient, createSubprocessCredentialTransport } from '@peer-agent/credential-helper';
import { createLlmConfigStore } from '../../electron/main/llm-config-store.mjs';
import { seedBotShellHome } from '../../scripts/seed-bot-shell-home.mjs';

const desktop = fileURLToPath(new URL('../../', import.meta.url));
const core = path.resolve(desktop, '../../target/debug/peer-native');
const vault = path.resolve(desktop, '../../target/debug/examples/vault-fixture');
const output = process.env.PEER_PHASE2A_SCREENSHOTS;
const names = ['peer-dev', 'kxt', 'QA 验收', 'Wendy Marvell', 'SillyTavern'];
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function until(read, description, timeout = 18_000) {
  const deadline = Date.now() + timeout;
  do {
    const value = await read();
    if (value) return value;
    await wait(75);
  } while (Date.now() < deadline);
  assert.fail(description);
}

// Only the model stream is scripted. Production main, preload, daemon, storage and renderer handle every action.
async function modelFixture() {
  const responses = [];
  const server = createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const request = JSON.parse(Buffer.concat(chunks));
    if (!request.stream) {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: 'ready' } }] }));
      return;
    }
    if (JSON.stringify(request.messages?.at(-1)).includes('CANCEL_FIXTURE_TURN')) {
      await wait(4000);
      if (res.destroyed) return;
    }
    const response = responses.shift() ?? '已核对。';
    const id = randomUUID();
    res.writeHead(200, { 'Content-Type': 'text/event-stream' });
    const delta =
      typeof response === 'string'
        ? { role: 'assistant', content: response }
        : {
            role: 'assistant',
            tool_calls: [
              {
                index: 0,
                id,
                type: 'function',
                function: { name: response.name, arguments: JSON.stringify(response.args) },
              },
            ],
          };
    for (const [part, finish] of [
      [delta, null],
      [{}, typeof response === 'string' ? 'stop' : 'tool_calls'],
    ]) {
      res.write(
        'data: ' + JSON.stringify({ id, choices: [{ index: 0, delta: part, finish_reason: finish }] }) + '\n\n',
      );
    }
    res.end('data: [DONE]\n\n');
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  return {
    responses,
    url: 'http://127.0.0.1:' + server.address().port + '/v1',
    close: () =>
      new Promise((resolve) => {
        server.close(resolve);
        server.closeAllConnections();
      }),
  };
}

test('compiled desktop projects the persistent workspace end to end', { timeout: 240_000 }, async (t) => {
  const root = await mkdtemp(path.join(tmpdir(), 'peer-workspace-'));
  const home = path.join(root, 'data');
  const chromium = path.join(root, 'chromium');
  await mkdir(home);
  await mkdir(chromium);
  const model = await modelFixture();
  let app, page, capture;
  const env = {
    ...process.env,
    TMPDIR: root,
    PEER_AGENT_HOME: home,
    PEER_WORKSPACE_ROOT: home,
    PEER_CORE_BINARY_PATH: core,
    PEER_CREDENTIAL_HELPER_PATH: vault,
    PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
    PEER_CORE_ENGINE: 'rust',
    PEER_CORE_CLASSIC: '1',
    PEER_CORE_DAEMON: '1',
    NO_PROXY: '127.0.0.1,localhost',
    no_proxy: '127.0.0.1,localhost',
  };
  for (const key of [
    'ELECTRON_RUN_AS_NODE',
    'VITE_DEV_SERVER_URL',
    'PEER_MODEL_API_KEY',
    'PEER_MODEL_BASE_URL',
    'PEER_MODEL_ID',
  ])
    delete env[key];
  async function closeApp() {
    if (!app) return;
    const process = app.process();
    const watchdog = setTimeout(() => process.kill('SIGKILL'), 5000);
    try {
      await app.close();
    } finally {
      clearTimeout(watchdog);
      app = undefined;
    }
  }
  t.after(async () => {
    await closeApp();
    spawnSync(core, ['core', 'stop'], { env, timeout: 8000 });
    await model.close();
    await rm(root, { recursive: true, force: true });
  });
  const seeded = seedBotShellHome({ home, scale: { bots: 5, messages: 2, inboxEvents: 0, memories: 0 } });
  const bots = seeded.bots.map((bot) => bot.workspaceId);
  const config = path.join(home, 'settings.json');
  const settings = JSON.parse(await readFile(config, 'utf8'));
  Object.assign(settings, {
    locale: 'zh-CN',
    appearance: { mode: 'light', palette: 'default' },
    projectAgent: { shell: 'bots', shellIntroDismissed: true },
  });
  await writeFile(config, JSON.stringify(settings));
  for (const [i, botId] of bots.entries()) {
    const profile = path.join(home, 'projects', botId, 'profile.json');
    await writeFile(
      profile,
      JSON.stringify({ ...JSON.parse(await readFile(profile, 'utf8')), displayName: names[i] }),
    );
  }
  await writeFile(path.join(home, '.native-cli-fixture'), 'isolated');
  await writeFile(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 46), { mode: 0o600 });
  createLlmConfigStore({
    configFile: path.join(home, 'llm-providers.json'),
    credentialClient: new CredentialHelperClient(
      createSubprocessCredentialTransport({ explicitPath: vault, dataHome: home }),
    ),
  }).addProvider({
    provider: 'openai',
    groupId: 'phase2a-test',
    model: 'peer-desktop-fixture',
    name: 'Desktop fixture',
    apiKey: 'fixture',
    baseUrl: model.url,
    wireOverride: 'openai-chat',
  });
  const entry = path.join(root, 'entry.mjs');
  await writeFile(
    entry,
    `import {app} from 'electron';app.setPath('home',${JSON.stringify(root)});app.setPath('userData',${JSON.stringify(chromium)});app.getVersion=()=>${JSON.stringify(JSON.parse(await readFile(path.join(desktop, 'package.json'), 'utf8')).version)};await import(${JSON.stringify(new URL('../../electron/main/main.mjs', import.meta.url).href)});`,
  );
  const errors = [];
  async function launch() {
    app = await _electron.launch({ args: [entry], cwd: desktop, env });
    const main = (w) => w.url().includes('/dist/index.html') && !new URL(w.url()).searchParams.has('window');
    page = app.windows().find(main) ?? (await app.waitForEvent('window', { predicate: main }));
    page.on('pageerror', (error) => errors.push(error.message));
    const window = await app.browserWindow(page);
    await window.evaluate((win) => win.setContentSize(1440, 960));
    // Size only the main surface. Device emulation also overrides the independently sized webview guest.
    capture = await page.context().newCDPSession(page);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    page.setDefaultTimeout(12000);
    await page.locator('.ws-pin').first().waitFor();
    await capture.send('Emulation.setVisibleSize', { width: 1440, height: 960 });
  }
  const api = (name, params) => page.evaluate(([name, params]) => window.peerAgent[name](params), [name, params]);
  const rpc = async (method, params = {}) => {
    const result = await page.evaluate(
      ([m, p]) => window.peerAgent.projectAgentWorkspaceRequest(m, p),
      [method, params],
    );
    assert.equal(result.ok, true, method + ' ' + result.code);
    return result;
  };
  const button = (name) => page.getByRole('button', { name, exact: true });
  const entryRow = (key) => page.locator('[data-entry="' + key + '"]');
  const pins = () => page.locator('.ws-pin').evaluateAll((nodes) => nodes.map((el) => el.dataset.entry));
  const theme = async (mode) => {
    if ((await page.locator('html').getAttribute('data-theme')) !== mode)
      await page.locator('.bot-dock-theme').click();
    await page.waitForFunction((m) => document.documentElement.dataset.theme === m, mode);
  };
  const geometry = {};
  async function shot(name, targets = [], hover = false) {
    await capture.send('Emulation.setVisibleSize', { width: 1440, height: 960 });
    if (!hover) await page.mouse.move(1000, 54);
    await wait(240);
    const metrics = await page.evaluate((selectors) => {
      const rect = (el) => {
        const r = el.getBoundingClientRect();
        return { x: r.x, y: r.y, width: r.width, height: r.height };
      };
      const visible = (el) => {
        const r = el.getBoundingClientRect();
        const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
        return (
          r.width > 0 &&
          r.height > 0 &&
          r.x >= 0 &&
          r.y >= 0 &&
          r.right <= innerWidth + 1 &&
          r.bottom <= innerHeight + 1 &&
          (el.contains(hit) || hit?.contains(el))
        );
      };
      return {
        size: [innerWidth, innerHeight],
        theme: document.documentElement.dataset.theme,
        horizontalOverflow: document.documentElement.scrollWidth - innerWidth,
        idleRight: document.querySelector('.bot-work-panel')?.getBoundingClientRect().width ?? 0,
        idleBar: !!document.querySelector('.bot-tb-status.is-idle'),
        tiles: [...document.querySelectorAll('.ws-pin-portrait')].filter((el) => el.closest('.ws-pins')).map(rect),
        textOverflow: [
          ...document.querySelectorAll(
            '.ws-pin-name,.ws-group-top b,.ws-copy b,.ws-utils button,.ws-owner .ws-actions button,.ws-matter>header>b,.matter-decision button,.ws-bubble,.ws-member-strip span',
          ),
        ]
          .filter((el) => {
            const r = el.getBoundingClientRect();
            return (
              r.width > 0 &&
              r.height > 0 &&
              el.scrollWidth > el.clientWidth + 1 &&
              getComputedStyle(el).textOverflow !== 'ellipsis'
            );
          })
          .map((el) => el.className),
        targets: selectors.flatMap((selector) => {
          const els = [...document.querySelectorAll(selector)];
          return els.length
            ? els.map((el) => ({ selector, visible: visible(el), rect: rect(el) }))
            : [{ selector, visible: false }];
        }),
      };
    }, targets);
    assert.deepEqual(metrics.size, [1440, 960]);
    assert.equal(metrics.horizontalOverflow, 0);
    assert.deepEqual(metrics.textOverflow, []);
    assert.ok(
      metrics.targets.every((t) => t.visible),
      name + ' ' + JSON.stringify(metrics.targets),
    );
    t.diagnostic(name);
    geometry[name] = metrics;
    const canvas = metrics.targets.find((target) => target.selector === '.ws-canvas')?.rect;
    if (output || canvas) {
      // Capture the composited surface at native scale before resizing the finished image for review.
      const { data } = await capture.send('Page.captureScreenshot', {
        format: 'png',
        captureBeyondViewport: false,
      });
      const result = await app.evaluate(
        ({ nativeImage }, { data, canvas, size, save }) => {
          const native = nativeImage.createFromBuffer(Buffer.from(data, 'base64'));
          const image = native.resize({ width: size[0], quality: 'best' });
          let canvasFilled;
          if (canvas) {
            // The fixture has a solid background below its diagram. Skip the resampled hairline on either edge.
            const row = image
              .crop({
                x: Math.ceil(canvas.x) + 5,
                y: Math.floor(canvas.y + canvas.height) - 20,
                width: Math.floor(canvas.width) - 10,
                height: 1,
              })
              .toBitmap();
            const outside = image
              .crop({
                x: Math.floor(canvas.x) - 2,
                y: Math.floor(canvas.y + canvas.height) - 20,
                width: 1,
                height: 1,
              })
              .toBitmap();
            canvasFilled =
              !row.subarray(0, 4).equals(outside) && row.every((byte, index) => byte === row[index % 4]);
          }
          return {
            size: image.getSize(),
            canvasFilled,
            png: save ? image.toPNG().toString('base64') : undefined,
          };
        },
        { data, canvas, size: metrics.size, save: !!output },
      );
      assert.deepEqual(result.size, { width: 1440, height: 960 });
      if (output) {
        await mkdir(output, { recursive: true });
        await writeFile(path.join(output, name + '.png'), Buffer.from(result.png, 'base64'));
        await writeFile(path.join(output, 'geometry.json'), JSON.stringify(geometry, null, 2));
      }
      if (canvas) assert.equal(result.canvasFilled, true, 'Canvas paints across the full preview width');
    }
    return metrics;
  }
  await launch();
  const peer = (await pins())[0];
  await entryRow(peer).click();
  const idle = await shot('01-idle-disappearing-paper', ['.ws-pin-portrait']);
  assert.equal(idle.tiles[0].height, 72);
  assert.equal(idle.tiles[0].width, 72);
  assert.equal(idle.idleRight, 0);
  assert.equal(idle.idleBar, false);
  await theme('dark');
  await shot('02-idle-disappearing-obsidian', ['.ws-pin-portrait']);
  await page.locator('.bot-work-panel-toggle').click();
  await page.locator('.bot-work-panel:not([hidden])').waitFor();
  await page.locator('.bot-work-panel-toggle').click();
  const team = await api('projectAgentBotTeamsGet', {});
  assert.equal(
    (
      await api('projectAgentBotTeamsUpdate', {
        expectedRevision: team.revision,
        operationId: randomUUID(),
        groups: [
          { id: randomUUID(), title: 'Peer 核心研发', collapsed: false, memberBotIds: bots.slice(0, 3) },
          { id: randomUUID(), title: '知识与生态', collapsed: false, memberBotIds: bots.slice(3) },
        ],
      })
    ).ok,
    true,
  );
  await button('新建群聊').click();
  const dialog = page.locator('dialog.ws-dialog');
  await dialog.locator('input:not([type=checkbox])').fill('RC.51 联调群');
  const members = dialog.locator('input[type=checkbox]');
  await dialog.getByRole('checkbox', { name: new RegExp(names[0]) }).check();
  assert.equal(await dialog.getByRole('button', { name: '保存' }).isDisabled(), true);
  await dialog.getByRole('checkbox', { name: new RegExp(names[1]) }).check();
  await dialog.getByRole('button', { name: '保存' }).click();
  await dialog.waitFor({ state: 'hidden' });
  await page.locator('.ws-group-top button').click();
  await members.first().waitFor();
  assert.equal(await members.count(), 6);
  for (const input of await members.all()) await input.check();
  await dialog.locator('select').selectOption(bots[0]);
  await dialog.getByRole('button', { name: '保存' }).click();
  await dialog.waitFor({ state: 'hidden' });
  const group = await until(
    async () => (await rpc('group.chat.list')).items.find((g) => g.effectiveMembers.length === 6),
    'six members',
  );
  const groupId = group.meta.id;
  await page.locator('.ws-group-top button').click();
  for (const id of [peer.slice(4), ...bots.slice(3)])
    await dialog
      .getByRole('checkbox', { name: new RegExp(id === peer.slice(4) ? 'Peer' : names[bots.indexOf(id)]) })
      .uncheck();
  await dialog.getByRole('button', { name: '保存' }).click();
  await dialog.waitFor({ state: 'hidden' });
  await until(
    async () => (await rpc('group.chat.get', { groupChatId: groupId })).effectiveMembers.length === 3,
    'three members',
  );
  await rpc('group.chat.create', {
    operationId: randomUUID(),
    title: '发布与文档组',
    memberBotIds: bots.slice(2, 5),
    coordinatorBotId: bots[2],
  });
  const teamHeader = page.getByRole('button', { name: /知识与生态/ });
  await teamHeader.click();
  await page.waitForFunction(() => document.querySelector('.ws-team[aria-expanded=false]'));
  await teamHeader.click();
  const dragTop = async (key) => {
    await entryRow(key).dragTo(page.locator('.ws-pins'), { targetPosition: { x: 3, y: 3 } });
    await until(async () => (await pins()).includes(key), 'drop ' + key);
  };
  await dragTop('bot:' + bots[0]);
  await dragTop('bot:' + bots[1]);
  await dragTop('group:' + groupId);
  const before = await pins();
  await entryRow(before.at(-1)).dragTo(entryRow(before[0]), { targetPosition: { x: 2, y: 12 } });
  await until(async () => (await pins())[0] === before.at(-1), 'tile reorder');
  await entryRow('bot:' + bots[1]).dragTo(page.locator('.ws-group-head'));
  await until(async () => !(await pins()).includes('bot:' + bots[1]), 'unpin on drop');
  await dragTop('bot:' + bots[1]);
  const order = await pins();
  await closeApp();
  await launch();
  assert.deepEqual(await pins(), order);
  await entryRow(peer).click();
  await page.mouse.move(700, 134);
  await wait(240);
  const hoverRow = entryRow('bot:' + bots[0]);
  await hoverRow.evaluate((el) => {
    el.addEventListener(
      'pointerenter',
      () => {
        const start = performance.now();
        const observer = new MutationObserver(() => {
          if (document.querySelector('.ws-pop[role=tooltip]')) {
            el.dataset.hoverTime = String(performance.now() - start);
            observer.disconnect();
          }
        });
        observer.observe(document.body, { childList: true, subtree: true });
      },
      { once: true },
    );
  });
  await hoverRow.hover();
  await page.locator('.ws-pop[role=tooltip]').waitFor();
  assert.ok(Number(await hoverRow.getAttribute('data-hover-time')) >= 195, 'hover waits for the 200 ms dwell');
  assert.ok(
    (await shot('03-multipin-3col-teams-obsidian', ['.ws-pop', '.ws-pins .ws-collage'], true)).tiles.every(
      (r) => r.width === 56,
    ),
  );
  await theme('light');
  await hoverRow.hover();
  await page.locator('.ws-pop').waitFor();
  await shot('04-multipin-3col-teams-paper', ['.ws-pop', '.ws-collage'], true);
  await entryRow('group:' + groupId).click();
  const send = async (text) => {
    await page.locator('.ws-composer textarea').fill(text);
    await page.locator('.ws-composer textarea').press('Enter');
  };
  const groupWindow = () => rpc('group.chat.window', { groupChatId: groupId, limit: 100 });
  const ready = () =>
    until(async () => !(await rpc('group.chat.get', { groupChatId: groupId })).turnId, 'group turn settlement');
  const doc = await rpc('page.create', {
    operationId: randomUUID(),
    title: 'RC.51 接力画布',
    format: 'html_canvas',
    ownerBotId: bots[0],
    content:
      '<style>body{color-scheme:light dark;font:18px system-ui;background:Canvas;color:CanvasText;padding:26px}span{padding:12px;border:1px solid;border-radius:10px}</style><h2>RC.51 联调流程</h2><p>从公开群消息到任务书与审计回执</p><span>接力</span> → <span>任务手册</span> → <span>验收</span><canvas width="1" height="1"></canvas>',
  });
  model.responses.push(
    '群聊协议已核对。\n' +
      JSON.stringify({ group_handoff: { targetBotId: bots[1], reason: '请核对页面修订与验收范围' } }),
    {
      name: 'create_matter',
      args: {
        brief: {
          title: 'RC.51 群聊联调验收',
          goal: '核对群聊审批、画布离线渲染和交付证据。',
          constraints: [],
          doneMeans: '提交实测记录并核对每项验收标准。',
        },
      },
    },
    '已建立联调任务书。',
  );
  await page.locator('.ws-composer textarea').fill('@peer');
  await page.getByRole('option', { name: '@peer-dev' }).click();
  await page.locator('.ws-composer textarea').press('End');
  await page.locator('.ws-composer textarea').pressSequentially('review');
  await page.locator('.ws-composer textarea').press('Enter');
  await page.locator('.ws-handoff').waitFor();
  await button('分栏打开').click();
  await page.locator('.ws-matter .matter-heading').waitFor();
  const stream = await groupWindow();
  assert.equal(stream.events.find((e) => e.type === 'user_input').payload.mentions[0].botId, bots[0]);
  const matter = stream.events.find((e) => e.type === 'matter_ref').payload;
  const target = { workspaceId: matter.workspaceId, matterId: matter.matterId };
  assert.equal(target.workspaceId, bots[1]);
  await ready();
  async function requestApproval() {
    const current = await rpc('page.get', { pageId: doc.record.id });
    model.responses.push(
      {
        name: 'update_page',
        args: {
          pageId: doc.record.id,
          expectedRevision: current.record.revision,
          patch: { title: 'RC.51 接力流程画布' },
        },
      },
      '已记录页面修订结果。',
    );
    await send('请核对并修订接力流程画布标题。');
    await button('始终允许（写入 Vault）').waitFor();
  }
  await requestApproval();
  const owner = page.locator('.ws-owner').last();
  assert.match(await owner.innerText(), /审批归属原发言 Bot · peer-dev/);
  assert.equal(await owner.locator('.ws-approval-scope').innerText(), '作用范围：页面 · ' + doc.record.id);
  assert.equal(await page.locator('.ws-matter>header>b svg, .ws-events .ws-line .inline-icon').count(), 2);
  assert.equal(
    await page.locator('.ws-composer textarea').evaluate((el) => getComputedStyle(el).resize),
    'none',
  );
  const approval = (await groupWindow()).events.find((e) => e.type === 'approval_ref');
  assert.equal(approval.authorBotId, bots[0]);
  const other = await api('projectAgentListApprovals', {
    workspaceId: bots[1],
    conversationId: approval.payload.conversationId,
    directTurn: true,
  });
  assert.ok(!JSON.stringify(other.directCards ?? []).includes(approval.payload.approvalId));
  await button('始终允许（写入 Vault）').scrollIntoViewIfNeeded();
  for (const [mode, name] of [
    ['dark', '05-group-chat-split-matter-obsidian'],
    ['light', '06-group-chat-split-matter-paper'],
  ]) {
    await theme(mode);
    const styled = await owner.evaluate((el) => {
      const probe = document.createElement('span');
      probe.style.cssText =
        'color:var(--chrome-keycap-fg);background:var(--chrome-keycap-bg);border-color:var(--state-danger)';
      el.append(probe);
      const tokens = getComputedStyle(probe);
      const allow = getComputedStyle(el.querySelector('[data-decision="allow_once"]'));
      const deny = getComputedStyle(el.querySelector('[data-decision="deny"]'));
      const matches =
        allow.backgroundColor === tokens.backgroundColor &&
        allow.color === tokens.color &&
        deny.color === tokens.borderTopColor;
      probe.remove();
      return matches;
    });
    assert.ok(styled, mode + ' approval actions use the Frost keycap and danger tokens');
    await shot(name, ['.ws-member-strip', '.ws-handoff', '.ws-owner .ws-actions button', '.ws-matter>header']);
  }
  await button('始终允许（写入 Vault）').click();
  const rule = await until(
    async () =>
      (await rpc('vault.rules.list')).items.find((r) => r.source.approvalId === approval.payload.approvalId),
    'rule committed',
  );
  assert.equal(rule.botScope.botId, bots[0]);
  await button('去 Vault 撤销 →').click();
  await theme('dark');
  assert.equal(
    await page.getByRole('textbox', { name: 'GLOBAL_RULES.md' }).evaluate((el) => getComputedStyle(el).resize),
    'none',
  );
  await shot('08b-vault-rule-before-revoke-obsidian', ['.ws-paper button[id], .ws-line button']);
  await button('撤销').click();
  await until(
    async () =>
      (await rpc('vault.rules.list', { includeRevoked: true })).items.find((r) => r.id === rule.id)?.revokedAt,
    'rule revoked',
  );
  await entryRow('group:' + groupId).click();
  await ready();
  await requestApproval();
  await button('拒绝').click();
  await ready();
  assert.equal((await rpc('vault.rules.list')).items.length, 0);
  await requestApproval();
  await button('允许一次').click();
  await ready();
  assert.equal((await rpc('vault.rules.list')).items.length, 0);
  const dossier = () => api('projectMatter', { method: 'get', ...target });
  const detail = await dossier();
  model.responses.push(
    {
      name: 'dispatch_matter_run',
      args: {
        matterId: target.matterId,
        revision: detail.matter.revision,
        run: {
          executionMode: 'read_only_research',
          instruction: '审阅联调验收范围。',
          requiredCapabilities: [],
          isolation: 'none',
        },
      },
    },
    '已派发验收审阅。',
    '已核对联调记录。',
  );
  assert.equal(
    (
      await api('projectAgentSubmitInput', {
        ...target,
        inputId: randomUUID(),
        surface: 'desktop',
        text: '请派发只读审阅。',
      })
    ).ok,
    true,
  );
  const run = await until(
    async () => (await dossier()).runs.find((r) => r.state === 'settled'),
    'worker settlement',
  );
  const decision = {
    context: '第一轮审阅已完成，请确定交付范围。',
    question: '本轮验收采用哪种方案？',
    options: ['分阶段验收', '全量验收', '补充证据', '复核风险', '延期评审'].map((label, i) => ({
      id: 'opt' + i,
      label,
      recommended: i === 0,
    })),
  };
  assert.equal(
    (
      await api('projectMatter', {
        method: 'update',
        ...target,
        operationId: randomUUID(),
        revision: (await dossier()).matter.revision,
        patch: { decision },
      })
    ).ok,
    true,
  );
  await button('分栏打开').click();
  await button('全宽 ⤢').click();
  await theme('light');
  await page.locator('.matter-decision button').first().waitFor();
  assert.equal(await page.locator('.matter-decision button').count(), 5);
  await page.locator('.matter-decision').scrollIntoViewIfNeeded();
  await shot('07-matter-decision-and-run-paper', [
    '.matter-run-open',
    '.matter-decision button',
    '.ws-matter>header',
  ]);
  await page.locator('.matter-run-open').click();
  await button('← 返回任务手册').waitFor();
  await until(
    async () => (await page.locator('.matter-breadcrumbs').innerText()).includes('RC.51'),
    'run breadcrumb',
  );
  await page.locator('.bot-task-workspace').waitFor();
  await shot('07b-matter-child-run-paper', ['.matter-breadcrumbs', '.bot-task-workspace']);
  assert.ok(run.sessionId && Number.isInteger(run.followUpEpoch));
  await button('← 返回任务手册').click();
  await page.locator('.matter-decision button').nth(4).click();
  await until(
    async () => (await dossier()).activityPage.items.some((e) => e.kind === 'decision_answered'),
    'decision receipt',
  );
  await button('静默备注').click();
  await page.locator('.matter-composer textarea').fill('现场备注已核对。');
  await page.locator('.matter-composer textarea').press('Enter');
  await until(
    async () =>
      (await dossier()).activityPage.items.some(
        (e) => e.kind === 'matter_comment' && e.body === '现场备注已核对。',
      ),
    'silent comment',
  );
  await button('← 缩回右侧抽屉').click();
  await button('返回群聊消息 →').click();
  await send('/new');
  await until(
    async () => (await groupWindow()).events.some((e) => e.type === 'context_boundary'),
    'group conversation boundary',
  );
  await button('文档').click();
  await page.locator('.ws-paper select').selectOption('html_canvas');
  await button('RC.51 接力流程画布').click();
  await theme('dark');
  await page.locator('.ws-canvas').waitFor();
  await until(
    async () =>
      app.evaluate(({ webContents }) =>
        webContents
          .getAllWebContents()
          .some((w) => w.getType() === 'webview' && w.mainFrame.frames.some((f) => f.url === 'about:srcdoc')),
      ),
    'sandbox attached',
  );
  async function canvasSize(accept = () => true) {
    return until(async () => {
      const container = await page.locator('.ws-canvas').evaluate((el) => el.clientWidth);
      const sizes = await app.evaluate(async ({ webContents }) => {
        const guest = webContents.getAllWebContents().find((w) => w.getType() === 'webview');
        const [frame] = guest.mainFrame.frames;
        return {
          guest: await guest.executeJavaScript('innerWidth'),
          iframe: await guest.executeJavaScript("document.querySelector('iframe').clientWidth"),
          document: await frame.executeJavaScript('document.documentElement.scrollWidth'),
        };
      });
      return (
        accept(container) &&
        Object.values(sizes).every((width) => width === container) && { container, ...sizes }
      );
    }, 'Canvas container, guest, iframe and document widths agree');
  }
  const initial = await canvasSize();
  await button('收起侧栏').click();
  const expanded = await canvasSize((width) => width > initial.container);
  assert.ok(expanded.container > initial.container);
  await button('展开侧栏').click();
  assert.deepEqual(await canvasSize((width) => width === initial.container), initial);
  t.diagnostic('Canvas widths ' + JSON.stringify({ initial, expanded }));
  await shot('08-pages-canvas-and-vault-obsidian', ['.ws-canvas']);
  await button('源码').click();
  assert.match(await page.locator('.ws-document pre').innerText(), /联调流程/);
  await button('修订历史').click();
  await page.getByRole('button', { name: /^v1 ·/ }).click();
  await button('恢复此修订').click();
  await until(
    async () => (await rpc('page.get', { pageId: doc.record.id })).version.restoredFrom === 1,
    'revision restored',
  );
  const routine = (
    await rpc('routine.create', {
      operationId: randomUUID(),
      definition: {
        name: '联调日报',
        prompt: '汇总联调进展',
        trigger: { kind: 'manual' },
        targetKind: 'bot',
        targetId: bots[2],
        outputMode: 'chat_only',
        enabled: true,
        misfirePolicy: 'skip_to_next',
      },
    })
  ).routine;
  await button('例行').click();
  await page.getByRole('switch').click();
  await until(
    async () => (await rpc('routine.list')).items.find((row) => row.id === routine.id)?.enabled === false,
    'routine disabled',
  );
  await page.getByRole('switch', { checked: false }).click();
  await page.getByRole('switch', { checked: true }).waitFor();
  await button('立即运行').click();
  await page.getByRole('heading', { name: '运行历史' }).waitFor();
  const history = await until(
    async () => (await rpc('routine.runs', { routineId: routine.id })).items[0],
    'routine run',
  );
  await page.locator('.ws-paper section .ws-line button').first().click();
  await page.locator('.ws-run-receipt').waitFor();
  assert.match(await page.locator('.ws-run-receipt').innerText(), new RegExp(history.id));
  const skillName = 'release-handoff';
  await entryRow('group:' + groupId).click();
  await page.locator('.ws-message[data-author="bot"] .ws-save').first().click();
  await page.getByRole('textbox', { name: 'Skill name' }).fill(skillName);
  await button('保存').click();
  await page.getByRole('textbox', { name: 'Skill name' }).waitFor({ state: 'hidden' });
  const skill = await readFile(
    path.join(home, 'fixture-projects', 'project-000', 'skills', skillName, 'SKILL.md'),
    'utf8',
  );
  assert.ok(skill.includes(groupId));
  await send('CANCEL_FIXTURE_TURN');
  await button('停止').click();
  await ready();
  assert.ok((await groupWindow()).events.some((e) => e.type === 'turn_state' && e.payload.state === 'cancelled'));
  await page.locator('.ws-group-top button').click();
  const editDialog = page.locator('dialog.ws-dialog');
  await editDialog.locator('input:not([type=checkbox])').fill('交付记录');
  await editDialog.getByRole('button', { name: '保存' }).click();
  await editDialog.waitFor({ state: 'hidden' });
  await page.locator('.ws-group-top button').click();
  await button('归档群聊').click();
  await until(async () => !(await pins()).includes('group:' + groupId), 'archived group removed from pins');
  assert.deepEqual(errors, []);
});
