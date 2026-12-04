// Runs against a built renderer and native Core. Pass an artifact directory as argv[2].
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const repository = path.resolve(desktop, '../..');
const artifacts = path.resolve(process.argv[2] ?? '/tmp/rc51-cat-workshop');
const core = path.resolve(process.env.PEER_WORKSHOP_CORE_BINARY ?? path.join(repository, 'target/debug/peer-native'));
const vault = path.resolve(process.env.PEER_WORKSHOP_VAULT_BINARY ?? path.join(repository, 'target/debug/examples/vault-fixture'));
assert.ok(existsSync(core), 'Build peer-native or set PEER_WORKSHOP_CORE_BINARY');
assert.ok(existsSync(vault), 'Build the vault-fixture example with test-fixtures or set PEER_WORKSHOP_VAULT_BINARY');
const screenshots = path.join(artifacts, 'shots');
mkdirSync(screenshots, { recursive: true });
const root = mkdtempSync(path.join(artifacts, 'electron-'));
const measurements = { root, core, scenarios: [], consoleErrors: [], pageErrors: [] };

function prepare(theme, locale) {
  const top = path.join(root, `${theme}-${locale}`);
  const home = path.join(top, 'data');
  const chromium = path.join(top, 'chromium');
  const temp = path.join(top, 'tmp');
  for (const directory of [home, chromium, temp]) mkdirSync(directory, { recursive: true, mode: 0o700 });
  writeFileSync(path.join(home, 'settings.json'), JSON.stringify({
    schemaVersion: 3, locale,
    appearance: { mode: theme, palette: 'default' },
    projectAgent: { shell: 'bots', shellIntroDismissed: true },
  }));
  writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
  writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 46), { mode: 0o600 });
  const entry = path.join(top, 'entry.mjs');
  writeFileSync(entry, `
    import { app, ipcMain } from 'electron';
    app.setPath('userData', ${JSON.stringify(chromium)});
    app.setPath('home', ${JSON.stringify(top)});
    app.getVersion = () => ${JSON.stringify(JSON.parse(readFileSync(path.join(desktop, 'package.json'), 'utf8')).version)};
    const handle = ipcMain.handle.bind(ipcMain);
    globalThis.avatarWrites = [];
    globalThis.failNextAvatarWrite = false;
    ipcMain.handle = (channel, listener) => handle(channel, async (event, payload) => {
      if (channel === 'project-agent:update-profile' && payload?.avatarParts) {
        globalThis.avatarWrites.push(payload.avatarParts);
        if (globalThis.failNextAvatarWrite) {
          globalThis.failNextAvatarWrite = false;
          return { ok: false, code: 'FIXTURE_WRITE_FAILURE' };
        }
      }
      return listener(event, payload);
    });
    await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
  `);
  return { top, home, chromium, temp, entry };
}

async function launch({ top, home, temp, entry }, scenario, callback) {
  const env = {
    ...process.env, HOME: top, TMPDIR: temp,
    PEER_AGENT_DATA_HOME: home, PEER_AGENT_HOME: home, PEER_AGENT_DATA_DIR: home,
    PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1', PEER_WORKSPACE_ROOT: home,
    PEER_CORE_ENGINE: 'rust', PEER_CORE_CLASSIC: '1', PEER_CORE_DAEMON: '0',
    PEER_CORE_BINARY_PATH: core, PEER_CREDENTIAL_HELPER_PATH: vault,
  };
  for (const name of ['ELECTRON_RUN_AS_NODE', 'VITE_DEV_SERVER_URL', 'PEER_KNOWLEDGE_ROOT', 'PEER_MODEL_API_KEY', 'PEER_MODEL_ID', 'PEER_MODEL_BASE_URL']) delete env[name];
  const app = await launchElectronTest({ args: [entry], env, cwd: desktop, timeout: 30_000 });
  let active = true;
  let page;
  try {
    app.process().stderr?.on('data', chunk => process.stderr.write(chunk));
    const main = window => window.url().includes('/dist/index.html') && !new URL(window.url()).searchParams.has('window');
    page = app.windows().find(main) ?? await app.waitForEvent('window', { predicate: main, timeout: 30_000 });
    page.setDefaultTimeout(12_000);
    page.on('pageerror', error => { if (active) measurements.pageErrors.push({ scenario, error: error.message }); });
    page.on('console', msg => { if (active && msg.type() === 'error') measurements.consoleErrors.push({ scenario, error: msg.text() }); });
    const window = await app.browserWindow(page);
    await window.evaluate(win => win.setContentSize(1320, 950));
    await page.setViewportSize({ width: 1320, height: 950 });
    await page.emulateMedia({ reducedMotion: 'reduce' });
    return await callback(app, page);
  } catch (error) {
    await page?.screenshot({ path: path.join(root, `failure-${scenario}.png`) }).catch(() => {});
    throw error;
  } finally {
    active = false;
    await app.close();
  }
}

async function openWorkshop(page, { widthSteps = 3 } = {}) {
  const peer = page.locator('[data-entry^="bot:"]').filter({ hasText: /^Peer$/ });
  await peer.waitFor();
  const workspaceId = (await peer.getAttribute('data-entry')).slice('bot:'.length);
  await page.locator('.bot-main-title').filter({ hasText: /^Peer$/ }).waitFor();
  const toggle = page.getByRole('button', { name: /^(机器人设置|Bot settings)$/ });
  const workshop = page.locator('.bot-workshop-modal .bot-cat-studio');
  const customize = page.getByRole('button', { name: /^(更换形象|Customize avatar)$/ });
  if (await toggle.getAttribute('aria-expanded') !== 'true') await toggle.click();
  await customize.waitFor();
  assert.equal(await page.locator('.bot-settings-hero-avatar').count(), 1);
  assert.equal(await page.locator('.bot-overview-folder').count(), 0);
  if (widthSteps !== null) {
    const resizer = page.locator('.bot-drawer-resizer');
    await resizer.press('Home');
    for (let step = 0; step < widthSteps; step++) await resizer.press('ArrowLeft');
  }
  assert.equal(await workshop.count(), 0);
  await customize.click();
  await workshop.waitFor();
  await workshop.scrollIntoViewIfNeeded();
  return { workspaceId, workshop, customize };
}

const size = locator => locator.evaluate(node => {
  const rect = node.getBoundingClientRect();
  const css = getComputedStyle(node);
  return {
    width: rect.width, height: rect.height, radius: css.borderRadius, background: css.backgroundColor,
    color: css.color, border: css.borderTopColor, padding: css.padding, gap: css.gap, corner: css.cornerShape,
    columns: css.gridTemplateColumns, shadow: css.boxShadow, scrollWidth: node.scrollWidth, clientWidth: node.clientWidth,
    fill: css.fill, stroke: css.stroke, opacity: css.opacity,
  };
});

async function capture(page, name) {
  const file = path.join(screenshots, `workshop-${name}.png`);
  await page.locator('.bot-cat-studio').screenshot({ path: file, animations: 'disabled' });
  return file;
}

function readAvatar(file) {
  return JSON.parse(readFileSync(file, 'utf8')).avatar;
}

async function runTheme(theme) {
  const dirs = prepare(theme, 'zh-CN');
  const record = { theme, locale: 'zh-CN', screenshots: [] };
  measurements.scenarios.push(record);
  let file;
  let saved;
  await launch(dirs, theme, async (app, page) => {
    const viewport = page.viewportSize();
    const { workspaceId, workshop, customize } = await openWorkshop(page);
    const compactDrawer = await size(page.locator('.bot-drawer-body'));
    await page.setViewportSize({ width: 398, height: viewport.height });
    file = path.join(dirs.home, 'projects', workspaceId, 'profile.json');
    assert.deepEqual(readAvatar(file), { kind: 'generated', shape: 'star', color: '#6474e5', variant: 0, head: 'none', neck: 'moon', backdrop: true });
    assert.equal(await page.locator('html').getAttribute('data-theme'), theme);
    const drawer = page.locator('.bot-drawer-body');
    const hero = workshop.locator('.bot-cat-hero-portrait');
    const tab = name => workshop.getByRole('tab', { name, exact: true });
    const equipped = (part, value) => workshop.locator(`.bot-cat-hero-portrait [data-avatar-${part}="${value}"]`);
    async function clickTile(part, value) {
      const id = `avatar-${part}-${value}`;
      await workshop.getByTestId(id).click();
      await workshop.locator(`[data-testid="${id}"][aria-pressed="true"]`).waitFor();
    }

    assert.equal(await tab('毛色').getAttribute('aria-selected'), 'true');
    assert.equal(await equipped('neck', 'moon').count(), 1);
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await clickTile('coat', 'square');
    const animations = await hero.evaluate(node => node.getAnimations().map(animation => ({
      duration: animation.effect.getTiming().duration,
      easing: animation.effect.getTiming().easing,
      frames: animation.effect.getKeyframes().map(frame => frame.transform),
    })));
    assert.ok(animations.some(animation => animation.duration === 220
      && animation.easing === 'cubic-bezier(0.22, 1.28, 0.36, 1)'
      && animation.frames.join(',') === 'scale(0.94),scale(1)'), JSON.stringify(animations));
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await hero.evaluate(node => Promise.all(node.getAnimations().map(animation => animation.finished)));
    await workshop.getByRole('button', { name: '松石青', exact: true }).click();
    await workshop.getByRole('button', { name: '松石青', pressed: true, exact: true }).waitFor();
    assert.equal(await hero.evaluate(node => node.getAnimations().length), 0);
    record.motion = { animations, reducedMotionAnimations: 0 };
    await tab('毛色').press('ArrowRight');
    assert.equal(await tab('头饰').getAttribute('aria-selected'), 'true');
    await clickTile('head', 'vermeer');
    await tab('颈饰').click();
    await clickTile('neck', 'sweater');
    await workshop.getByText('已自动保存', { exact: true }).waitFor();
    await workshop.getByText('已保存', { exact: true }).waitFor();

    assert.equal(await workshop.locator('.bot-cat-tab-dot[data-equipped="true"]').count(), 2);
    assert.equal(await equipped('neck', 'sweater').count(), 1);
    assert.equal(await equipped('head', 'vermeer').count(), 1);
    assert.equal(await workshop.getByRole('button', { name: '全部卸下', exact: true }).count(), 1);
    const neckArt = workshop.getByTestId('avatar-neck-sweater').locator('svg[viewBox="0 0 48 48"]');
    assert.equal((await size(neckArt)).width, 44);
    assert.match(await neckArt.locator('path').first().getAttribute('fill'), /#55bac7/);
    assert.equal(await workshop.getByRole('tabpanel').getByRole('button').count(), 7);
    record.neck = await size(workshop.getByTestId('avatar-neck-sweater'));
    record.screenshots.push(await capture(page, `neck-${theme}`));

    await tab('头饰').click();
    assert.equal(await workshop.getByRole('tabpanel').getByRole('button').count(), 8);
    assert.equal(await workshop.locator('svg[viewBox="0 0 48 48"]').count(), 8);
    record.head = await size(workshop.getByTestId('avatar-head-vermeer'));
    const glasses = workshop.getByTestId('avatar-head-glasses').locator('svg g').first();
    assert.equal((await size(glasses)).stroke, theme === 'dark' ? 'rgb(226, 228, 234)' : 'rgb(36, 31, 30)');
    const band = workshop.getByTestId('avatar-head-headphones').locator('svg[viewBox="0 0 48 48"] path').first();
    assert.equal((await size(band)).stroke, theme === 'dark' ? 'rgb(214, 216, 224)' : 'rgb(36, 31, 30)');
    record.screenshots.push(await capture(page, `head-${theme}`));

    const pristine = readFileSync(file, 'utf8');
    const mtime = statSync(file).mtimeMs;
    const calls = await app.evaluate(() => globalThis.avatarWrites.length);
    await workshop.getByTestId('avatar-head-headphones').hover();
    await workshop.getByText('试穿 · 耳机', { exact: true }).waitFor();
    assert.equal(await equipped('head', 'headphones').count(), 1);
    assert.equal(await workshop.getByTestId('avatar-head-vermeer').getAttribute('aria-pressed'), 'true');
    if (theme === 'light') record.screenshots.push(await capture(page, 'hover-tryon-light'));
    await workshop.locator('.bot-cat-studio-title').hover();
    assert.equal(await workshop.locator('.bot-cat-preview-pill').getAttribute('data-visible'), 'false');
    assert.equal(await equipped('head', 'vermeer').count(), 1);
    assert.equal(await app.evaluate(() => globalThis.avatarWrites.length), calls);
    assert.equal(readFileSync(file, 'utf8'), pristine);
    assert.equal(statSync(file).mtimeMs, mtime);
    record.tryOn = { ipcWrites: 0, fileUnchanged: true, restored: true };

    await tab('毛色').click();
    assert.equal(await workshop.getByRole('tabpanel').getByRole('button').count(), 8);
    assert.equal(await workshop.getByTestId('avatar-coat-square').locator('g[transform="translate(-4 6) rotate(19 52 72)"]').count(), 1);
    record.screenshots.push(await capture(page, `coat-${theme}`));
    record.geometry = {
      drawer: await size(drawer), workshop: await size(workshop), hero: await size(hero),
      coat: await size(workshop.getByTestId('avatar-coat-square').locator('.bot-cat-tile-art')),
      tabs: await size(workshop.getByRole('tablist')),
      grid: await size(workshop.locator('.bot-cat-part-grid')),
      swatch: await size(workshop.getByRole('button', { name: '薄荷绿', exact: true })),
      selected: await size(workshop.getByTestId('avatar-coat-square')),
    };
    for (const node of [record.geometry.drawer, record.geometry.workshop]) assert.ok(node.scrollWidth <= node.clientWidth, JSON.stringify(node));
    assert.equal(compactDrawer.width, 368);
    assert.ok(record.geometry.workshop.width < 380);
    assert.ok(record.geometry.workshop.height <= 490);
    assert.deepEqual([record.geometry.hero.width, record.geometry.hero.height, record.geometry.hero.radius], [74, 74, '22px']);
    assert.deepEqual([record.geometry.coat.width, record.geometry.swatch.width, record.geometry.tabs.height, record.geometry.grid.gap], [40, 25, 36, '6px']);
    assert.equal(record.geometry.grid.columns.split(' ').length, 4);
    assert.equal(record.geometry.swatch.radius, '50%');
    assert.equal(record.geometry.swatch.corner, 'round');
    assert.equal(record.geometry.selected.border, 'rgb(85, 186, 199)');
    assert.equal(await workshop.getByRole('group', { name: '主题色' }).getByRole('button').count(), 8);
    const bubble = await workshop.locator('.bot-cat-bubble').evaluate(chip => {
      const sample = document.createElement('span');
      sample.style.backgroundColor = 'var(--bot-reply-background)';
      const conversation = document.querySelector('.bot-convo');
      conversation.append(sample);
      try { return { chip: getComputedStyle(chip).backgroundColor, conversation: getComputedStyle(sample).backgroundColor }; }
      finally { sample.remove(); }
    });
    assert.equal(bubble.chip, bubble.conversation);
    record.bubble = bubble;

    await workshop.getByRole('button', { name: '卸下珍珠耳饰', exact: true }).press('Enter');
    await workshop.getByRole('button', { name: '卸下珍珠耳饰', exact: true }).waitFor({ state: 'detached' });
    assert.equal(await tab('毛色').evaluate(node => node === document.activeElement), true);
    assert.equal(readAvatar(file).head, 'none');
    assert.equal(readAvatar(file).neck, 'sweater');
    await tab('头饰').click();
    await app.evaluate(() => { globalThis.failNextAvatarWrite = true; });
    await workshop.getByTestId('avatar-head-beret').click();
    await workshop.getByRole('alert').waitFor();
    assert.equal(readAvatar(file).head, 'none');
    await workshop.getByRole('alert').getByRole('button').click();
    await workshop.locator('[data-testid="avatar-head-beret"][aria-pressed="true"]').waitFor();
    assert.equal(readAvatar(file).head, 'beret');
    assert.equal(await workshop.getByRole('alert').count(), 0);
    assert.deepEqual((await app.evaluate(() => globalThis.avatarWrites)).slice(-2), [{ head: 'beret' }, { head: 'beret' }]);
    saved = readAvatar(file);
    assert.deepEqual(saved, { kind: 'generated', shape: 'square', color: '#55bac7', variant: 0, head: 'beret', neck: 'sweater', backdrop: true });
    record.persistence = { avatar: saved, failureRecovered: true };
    await page.setViewportSize(viewport);
    await page.keyboard.press('Escape');
    await workshop.waitFor({ state: 'detached' });
    assert.equal(await customize.evaluate(node => node === document.activeElement), true);
    const avatar = page.getByRole('button', { name: '小猫形象工坊', exact: true });
    await avatar.click();
    await workshop.waitFor();
    await page.locator('.bot-workshop-backdrop').click({ position: { x: 4, y: 4 } });
    await workshop.waitFor({ state: 'detached' });
    assert.equal(await avatar.evaluate(node => node === document.activeElement), true);

  });

  await launch(dirs, `${theme}-reload`, async (app, page) => {
    const { workshop } = await openWorkshop(page, { widthSteps: null });
    assert.deepEqual(readAvatar(file), saved);
    await workshop.getByRole('button', { name: '松石青', pressed: true, exact: true }).waitFor();
    const hero = workshop.locator('.bot-cat-hero-portrait');
    assert.equal(await hero.locator('[data-avatar-head="beret"]').count(), 1);
    assert.equal(await hero.locator('[data-avatar-neck="sweater"]').count(), 1);
    assert.equal(await app.evaluate(() => globalThis.avatarWrites.length), 0);
    record.persistence.reloaded = true;
  });
}

try {
  await runTheme('light');
  await runTheme('dark');
  const english = prepare('light', 'en-US');
  await launch(english, 'english', async (_app, page) => {
    const { workshop } = await openWorkshop(page, { widthSteps: 1 });
    assert.equal(await workshop.getAttribute('aria-label'), 'Cat avatar workshop');
    assert.equal(await workshop.getByRole('button', { name: 'Shuffle', exact: true }).count(), 1);
    await workshop.getByRole('tab', { name: 'Headwear', exact: true }).click();
    assert.equal(await workshop.getByText('No headwear', { exact: true }).count(), 1);
    assert.equal(await workshop.getByText('7 styles', { exact: true }).count(), 1);
    const drawer = await size(page.locator('.bot-drawer-body'));
    const card = await size(workshop);
    assert.ok(drawer.scrollWidth <= drawer.clientWidth);
    assert.ok(card.scrollWidth <= card.clientWidth);
    const modal = page.getByRole('dialog', { name: 'Cat avatar workshop' });
    await modal.getByRole('button', { name: 'Done', exact: true }).click();
    await modal.waitFor({ state: 'detached' });
    const resizer = page.locator('.bot-drawer-resizer');
    await resizer.press('End');
    await page.getByRole('button', { name: 'Customize avatar', exact: true }).click();
    assert.equal((await size(workshop.locator('.bot-cat-hero-portrait'))).width, 84);
    assert.equal((await size(workshop.getByRole('button', { name: 'Mint green', exact: true }))).width, 28);
    measurements.scenarios.push({ theme: 'light', locale: 'en-US', drawer, card, standardPortrait: 84, standardSwatch: 28 });
  });
  assert.deepEqual(measurements.consoleErrors, []);
  assert.deepEqual(measurements.pageErrors, []);
} catch (error) {
  measurements.failure = error.stack;
  throw error;
} finally {
  const report = path.join(artifacts, 'electron-measurements.json');
  writeFileSync(report, JSON.stringify(measurements, null, 2) + '\n');
  console.log(report);
}
