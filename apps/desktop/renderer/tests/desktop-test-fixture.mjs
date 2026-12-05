import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launchElectronTest } from '../../scripts/electron-test-launch.mjs';
import { CredentialHelperClient, createSubprocessCredentialTransport } from '@peer-agent/credential-helper';
import { createLlmConfigStore } from '../../electron/main/llm-config-store.mjs';
import { seedBotShellHome } from '../../scripts/seed-bot-shell-home.mjs';

export const desktop = fileURLToPath(new URL('../../', import.meta.url));
const core = path.resolve(desktop, '../../target/debug/peer-native');
const vault = path.resolve(desktop, '../../target/debug/examples/vault-fixture');
export const names = ['peer-dev', 'kxt', 'QA 验收', 'Wendy Marvell', 'SillyTavern'];
export const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export async function until(read, description, timeout = 18_000) {
  const deadline = Date.now() + timeout;
  do {
    const value = await read();
    if (value) return value;
    await wait(75);
  } while (Date.now() < deadline);
  assert.fail(description);
}

// Only the model stream is scripted. Production main, preload, daemon, storage and renderer handle every action.
async function modelFixture(respondToStream) {
  const responses = [], errors = [];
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
    const next = respondToStream ?? responses.shift() ?? '已核对。';
    let response;
    try {
      response = typeof next === 'function' ? await next(request) : next;
    } catch (error) {
      errors.push(error);
      responses.length = 0;
      response = 'Fixture stopped.';
    }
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
    responses, errors,
    url: 'http://127.0.0.1:' + server.address().port + '/v1',
    close: () =>
      new Promise((resolve) => {
        server.close(resolve);
        server.closeAllConnections();
      }),
  };
}

export async function desktopFixture(t, { args = [], respondToStream, windowMode } = {}) {
  const root = await mkdtemp(path.join(tmpdir(), 'peer-workspace-'));
  const home = path.join(root, 'data');
  const chromium = path.join(root, 'chromium');
  await mkdir(home);
  await mkdir(chromium);
  const model = await modelFixture(respondToStream);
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
    app = await launchElectronTest({ args: [...args, entry], cwd: desktop, env }, windowMode);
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
    return { app, page, capture };
  }
  return { home, model, errors, bots, seeded, closeApp, launch };
}
