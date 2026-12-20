import { createRequire } from 'node:module';
import { rmSync } from 'node:fs';
import { cp, mkdtemp, mkdir, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const builtFixtureCache = new Map();

async function ensureBuiltFixture(fixture, installFixtureApi) {
  const key = `${fixture}\0${installFixtureApi.toString()}`;
  const cached = builtFixtureCache.get(key);
  if (cached) return cached;
  const cacheDir = await mkdtemp(path.join(tmpdir(), 'peer-craft-build-'));
  process.once('exit', () => {
    try { rmSync(cacheDir, { recursive: true, force: true }); } catch {}
  });
  const pending = (async () => {
    const id = '\0peer-craft-fixture.tsx';
    await build({
      root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error',
      plugins: [{ name: 'peer-craft-fixture', enforce: 'pre',
        resolveId(specifier, importer) {
          if (specifier === id) return id;
          if (importer === id && specifier.startsWith('./')) return path.resolve(desktop, specifier);
        },
        load(specifier) { if (specifier === id) return transformWithEsbuild(fixture, id, { loader: 'tsx', jsx: 'automatic' }); },
      }],
      build: { outDir: cacheDir, emptyOutDir: true, cssCodeSplit: false, rollupOptions: { input: id,
        output: { entryFileNames: 'fixture.js' } } },
    });
    const css = (await readdir(path.join(cacheDir, 'assets'))).filter(name => name.endsWith('.css'))
      .map(name => `<link rel="stylesheet" href="./assets/${name}">`).join('');
    await writeFile(path.join(cacheDir, 'index.html'), `<!doctype html><html><meta charset="utf-8">${css}
      <body><div id="root"></div><script>(${installFixtureApi.toString()})();</script><script type="module" src="./fixture.js"></script></body></html>`);
    return cacheDir;
  })();
  builtFixtureCache.set(key, pending);
  return pending;
}

async function buildFixture(output, fixture, installFixtureApi) {
  const cacheDir = await ensureBuiltFixture(fixture, installFixtureApi);
  await cp(cacheDir, output, { recursive: true });
}

export async function openCraftFixture(t, fixture, installFixtureApi, { width = 1100, height = 760, focusable = true, env = {}, useContentSize = false } = {}) {
  const shots = process.env.PEER_CRAFT_SCREENSHOTS;
  const output = await mkdtemp(path.join(tmpdir(), 'peer-craft-'));
  let app;
  // Node runs after hooks in registration order and stops on failure. Close
  // Chromium's profile writers before removing their directory.
  t.after(async () => {
    try {
      await app?.close();
    } finally {
      await rm(output, { recursive: true, force: true, maxRetries: 3, retryDelay: 30 });
    }
  });
  await buildFixture(output, fixture, installFixtureApi);
  const launcher = path.join(output, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(output, 'profile'))});
    app.whenReady().then(() => createWindow({ width: ${width}, height: ${height}, focusable: ${focusable}, skipTaskbar: !${focusable}, useContentSize: ${useContentSize}, webPreferences: { sandbox: true, contextIsolation: true } })
      .loadFile(${JSON.stringify(path.join(output, 'index.html'))}));`);
  app = await launchElectronTest({ args: [launcher], env: { ...process.env, ...env }, executablePath: require('electron') });
  const page = await app.firstWindow();
  page.setDefaultTimeout(8_000);
  async function open(view, theme = 'light', lang = 'zh-CN') {
    const url = pathToFileURL(path.join(output, 'index.html'));
    url.search = new URLSearchParams({ view, theme, lang }).toString();
    await page.goto(url.href);
  }
  async function capture(name) {
    if (!shots) return;
    await mkdir(shots, { recursive: true });
    await page.screenshot({ path: path.join(shots, name), animations: 'disabled' });
  }

  return { app, page, open, capture };
}
