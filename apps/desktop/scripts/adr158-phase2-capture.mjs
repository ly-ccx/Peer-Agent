// Hidden, unfocused capture for inline canvas, math, diagrams, and the work-panel relay.
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdir, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const shots = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/screenshots-adr158-phase2';
const canvasHtml = `<!doctype html><html><body style="margin:0;background:var(--paper);color:var(--ink);font-family:var(--font-sans)"><main style="padding:18px 20px"><h1 style="margin:0 0 8px;font-size:20px;font-weight:600">性能对照</h1><p style="margin:0 0 12px;color:var(--ink-muted)">离线页面跟随纸面与曜石换色。</p><div style="height:72px;border-radius:10px;background:var(--paper-raised);border:1px solid var(--border)"></div></main></body></html>`;

const output = path.join(tmpdir(), `peer-adr158-phase2-${process.pid}`);
await rm(output, { recursive: true, force: true });
await build({
  root: desktop,
  configFile: path.join(desktop, 'vite.config.ts'),
  logLevel: 'error',
  build: {
    outDir: output,
    emptyOutDir: true,
    rollupOptions: {
      input: path.join(desktop, 'scripts/adr158-phase2-fixture.tsx'),
      output: { entryFileNames: 'fixture.js' },
    },
  },
});

const css = (await readdir(path.join(output, 'assets'))).filter((name) => name.endsWith('.css'))
  .map((name) => `<link rel="stylesheet" href="./assets/${name}">`).join('');
const html = `<!doctype html><html lang="zh-CN" data-theme="light"><head><meta charset="utf-8">${css}
<style>
  html,body{margin:0;background:var(--paper-base)}
  .adr-page,.adr-page *,.adr-page *::before,.adr-page *::after{transition:none !important;animation:none !important}
  .adr-scene,.adr-board{padding:28px;background:var(--paper-base)}
  .adr-thread{width:680px;display:flex;flex-direction:column;gap:14px}
  .adr-board{display:flex;gap:18px;align-items:flex-start}
  .adr-panel{width:440px;min-height:460px;border:1px solid var(--graphite-hairline);border-radius:16px;background:var(--paper-raised);overflow:hidden}
  .adr-panel-empty{margin:0;padding:16px;color:var(--graphite-mute);font-size:13px}
  .adr-oversize-clip{max-height:168px;overflow:hidden;border-radius:12px}
</style>
<script>
  const html = ${JSON.stringify(canvasHtml)};
  window.peerAgent = new Proxy({
    readInlineCanvas(params) {
      if (String(params && params.file || '').includes('huge')) {
        return Promise.resolve({ ok: false, code: 'OVERSIZE', bytes: 512 * 1024 + 1 });
      }
      return Promise.resolve({ ok: true, html, bytes: new TextEncoder().encode(html).length, fileName: 'perf.html' });
    },
  }, {
    get(target, key) {
      if (key in target) return target[key];
      return () => Promise.resolve({ ok: false });
    },
  });
</script>
</head><body class="adr-page"><div id="root"></div><script type="module" src="./fixture.js"></script></body></html>`;
await writeFile(path.join(output, 'index.html'), html);
const launcher = path.join(output, 'main.cjs');
await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
  const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
  app.setPath('userData',${JSON.stringify(path.join(output, 'profile'))});
  app.whenReady().then(() => createWindow({ width: 1280, height: 2400, webPreferences: { sandbox: true, contextIsolation: true } })
    .loadFile(${JSON.stringify(path.join(output, 'index.html'))}));`);
// Window is intentionally tall so every inline canvas in the first scene is inside the viewport.

await mkdir(shots, { recursive: true });
const app = await launchElectronTest({
  args: ['--force-device-scale-factor=2', launcher],
  executablePath: require('electron'),
  timeout: 60000,
});

const evidence = { window: null, paper: {}, obsidian: {}, edges: {}, popout: {}, problems: [] };
const files = {
  richPaper: '01-inline-canvas-and-rich-media-paper.png',
  richObsidian: '02-inline-canvas-and-rich-media-obsidian.png',
  edges: '03-source-toggle-and-edge-states-paper.png',
  popoutPaper: '04-popout-work-panel-paper.png',
  popoutObsidian: '05-popout-work-panel-obsidian.png',
};

function note(problem) {
  evidence.problems.push(problem);
}

function assertCopyRows(rows, label) {
  if (!rows?.length) {
    note(`${label} copy buttons missing`);
    return;
  }
  for (const row of rows) {
    const rowDisplay = row.display === 'inline-flex' || row.display === 'flex';
    if (!rowDisplay || row.direction !== 'row' || row.nowrap !== 'nowrap' || row.shrink !== '0' || row.gap !== '4px' || !row.sameRow) {
      note(`${label} copy wrapped ${JSON.stringify(row)}`);
    }
  }
}

function summarizeCopy(rows) {
  if (!rows?.length) return 'missing';
  const aligned = rows.filter((row) => row.sameRow && row.direction === 'row' && row.nowrap === 'nowrap').length;
  return `${aligned}/${rows.length} 同行`;
}

async function backgrounds(page) {
  const frames = page.frames().filter((frame) => frame !== page.mainFrame());
  const colors = [];
  for (const frame of frames) {
    try {
      colors.push(await frame.evaluate(() => getComputedStyle(document.body).backgroundColor));
    } catch (error) {
      colors.push(`unreadable:${error instanceof Error ? error.name : 'error'}`);
    }
  }
  return colors;
}

async function waitFor(page, predicate, label, timeout = 15000) {
  const start = Date.now();
  while (Date.now() - start < timeout) {
    if (await page.evaluate(predicate)) return true;
    await new Promise((resolve) => setTimeout(resolve, 120));
  }
  note(`${label} timed out`);
  return false;
}

try {
  const page = await app.firstWindow();
  const pageErrors = [];
  page.on('pageerror', (error) => pageErrors.push(String(error)));
  page.on('console', (message) => {
    if (message.type() === 'error') pageErrors.push(message.text());
  });
  page.setDefaultTimeout(15000);
  await page.waitForSelector('#scene-rich .peer-canvas-card');
  const nativeWindow = await app.browserWindow(page);
  evidence.window = await nativeWindow.evaluate((window) => ({ visible: window.isVisible(), focused: window.isFocused() }));
  if (evidence.window.visible || evidence.window.focused) note(`window visible=${evidence.window.visible} focused=${evidence.window.focused}`);
  if (process.platform === 'darwin') {
    const dockVisible = await app.evaluate(({ app: electronApp }) => electronApp.dock.isVisible());
    evidence.window.dockVisible = dockVisible;
    if (dockVisible) note('dock icon visible');
  }

  await waitFor(page, () => document.querySelectorAll('#scene-rich iframe').length >= 3, 'three rich iframes', 20000);
  await waitFor(page, () => {
    const height = Number(document.querySelector('#scene-rich [data-peer-canvas-height]')?.getAttribute('data-peer-canvas-height'));
    return height > 80 && height <= 1600;
  }, 'canvas resize callback');
  await waitFor(page, () => Boolean(document.querySelector('#scene-rich [data-peer-math] .katex')), 'katex', 20000);
  const mermaidReady = await waitFor(page, () => Boolean(document.querySelector('#scene-rich [data-peer-mermaid] svg')), 'mermaid', 40000);
  if (!mermaidReady && pageErrors.length) note(pageErrors.slice(0, 4).join(' | '));
  await page.evaluate(() => {
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    globalThis.copyRows = (root) => [...(root?.querySelectorAll('button.peer-canvas-action') ?? [])].flatMap((button) => {
      const icon = button.querySelector('svg');
      const label = [...button.querySelectorAll('span')].find((node) => node.textContent?.trim());
      if (!icon || !label) return [];
      const style = getComputedStyle(button);
      const iconBox = icon.getBoundingClientRect();
      const labelBox = label.getBoundingClientRect();
      return [{
        display: style.display,
        direction: style.flexDirection,
        nowrap: style.whiteSpace,
        shrink: style.flexShrink,
        gap: style.columnGap,
        sameRow: Math.abs((iconBox.top + iconBox.height / 2) - (labelBox.top + labelBox.height / 2)) <= 3 && labelBox.left > iconBox.left,
      }];
    });
  });

  const measure = () => {
    const active = document.querySelector('#scene-rich .peer-canvas-segment[aria-pressed="true"]');
    const style = active ? getComputedStyle(active) : null;
    const frame = document.querySelector('#scene-rich iframe');
    const heights = [...document.querySelectorAll('#scene-rich [data-peer-canvas-height]')].map((node) => Number(node.getAttribute('data-peer-canvas-height')));
    const copy = copyRows(document.querySelector('#scene-rich'));
    return {
      segment: style ? {
        borderTopWidth: style.borderTopWidth,
        borderLeftWidth: style.borderLeftWidth,
        outlineStyle: style.outlineStyle,
        backgroundColor: style.backgroundColor,
      } : null,
      sandbox: frame ? frame.getAttribute('sandbox') : null,
      referrer: frame ? frame.getAttribute('referrerpolicy') : null,
      heights,
      iframeCount: document.querySelectorAll('#scene-rich iframe').length,
      copy,
    };
  };
  evidence.paper.measured = await page.evaluate(measure);
  evidence.paper.backgrounds = await backgrounds(page);
  if (evidence.paper.measured.segment?.borderTopWidth !== '0px') note(`paper segment border ${evidence.paper.measured.segment?.borderTopWidth}`);
  if (evidence.paper.measured.sandbox !== 'allow-scripts') note(`sandbox ${evidence.paper.measured.sandbox}`);
  if (!evidence.paper.measured.heights.some((height) => height > 80 && height <= 1600)) note(`resize heights ${evidence.paper.measured.heights.join(',')}`);
  assertCopyRows(evidence.paper.measured.copy, 'paper');
  await page.locator('#scene-rich').screenshot({ path: path.join(shots, files.richPaper), animations: 'disabled' });

  const paperBackground = evidence.paper.backgrounds.find((color) => color.startsWith('rgb'));
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  const started = Date.now();
  let obsidianBackgrounds = await backgrounds(page);
  while (Date.now() - started < 4000) {
    obsidianBackgrounds = await backgrounds(page);
    if (paperBackground && obsidianBackgrounds.some((color) => color.startsWith('rgb') && color !== paperBackground)) break;
    await new Promise((resolve) => setTimeout(resolve, 120));
  }
  evidence.obsidian.backgrounds = obsidianBackgrounds;
  evidence.obsidian.measured = await page.evaluate(measure);
  if (!paperBackground || !obsidianBackgrounds.some((color) => color.startsWith('rgb') && color !== paperBackground)) {
    note(`theme sync paper=${paperBackground} obsidian=${obsidianBackgrounds.join(' | ')}`);
  }
  await page.locator('#scene-rich').screenshot({ path: path.join(shots, files.richObsidian), animations: 'disabled' });

  await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
  await page.waitForSelector('#scene-edges .peer-canvas-segment');
  await page.locator('#scene-edges .peer-canvas-segment', { hasText: '源码' }).click();
  await page.evaluate(() => { if (document.activeElement instanceof HTMLElement) document.activeElement.blur(); });
  evidence.edges = await page.evaluate(() => ({
    sourceVisible: Boolean(document.querySelector('#scene-edges .peer-canvas-source')),
    streamingIframes: document.querySelectorAll('#scene-edges [data-peer-fence="streaming"] iframe').length,
    oversizeIframes: document.querySelectorAll('#scene-edges [data-peer-fence="oversize"] iframe').length,
    streamingText: document.querySelector('#scene-edges [data-peer-fence="streaming"]')?.textContent ?? '',
    oversizeText: document.querySelector('#scene-edges [data-peer-fence="oversize"]')?.textContent ?? '',
    copy: copyRows(document.querySelector('#scene-edges')),
  }));
  if (!evidence.edges.sourceVisible) note('source toggle did not show source');
  if (evidence.edges.streamingIframes !== 0) note(`streaming iframes ${evidence.edges.streamingIframes}`);
  if (evidence.edges.oversizeIframes !== 0) note(`oversize iframes ${evidence.edges.oversizeIframes}`);
  if (!evidence.edges.streamingText.includes('正在生成中')) note('streaming status missing');
  if (!evidence.edges.oversizeText.includes('512 KB')) note('oversize notice missing');
  assertCopyRows(evidence.edges.copy, 'edges');
  await page.locator('#scene-edges').screenshot({ path: path.join(shots, files.edges), animations: 'disabled' });

  await page.waitForSelector('#scene-popout iframe');
  await page.locator('#scene-popout button', { hasText: '全宽' }).click();
  await page.waitForSelector('#scene-popout [data-peer-popout] iframe');
  evidence.popout.paper = await page.evaluate(() => {
    const popout = document.querySelector('#scene-popout [data-peer-popout]');
    const embed = popout?.querySelector('[data-peer-canvas-embed]');
    const embedStyle = embed ? getComputedStyle(embed) : null;
    const nested = popout?.querySelector('.peer-canvas-card');
    const nestedStyle = nested ? getComputedStyle(nested) : null;
    return {
      heading: popout?.querySelector('.peer-canvas-popout-title')?.textContent ?? '',
      note: popout?.querySelector('.peer-canvas-popout-note')?.textContent ?? '',
      iframes: document.querySelectorAll('#scene-popout iframe').length,
      sandbox: popout?.querySelector('iframe')?.getAttribute('sandbox') ?? '',
      nestedCards: popout?.querySelectorAll('.peer-canvas-card').length ?? -1,
      nestedBorder: nestedStyle?.borderTopWidth ?? '0px',
      embedBorder: embedStyle ? `${embedStyle.borderTopWidth}/${embedStyle.borderLeftWidth}` : 'missing',
      fullWidthButtons: [...(popout?.querySelectorAll('button') ?? [])].filter((button) => button.textContent?.includes('全宽')).length,
      copy: copyRows(popout),
      threadCopy: copyRows(document.querySelector('#scene-popout .adr-thread')),
    };
  });
  if (evidence.popout.paper.iframes < 2) note(`popout relay iframes ${evidence.popout.paper.iframes}`);
  if (evidence.popout.paper.sandbox !== 'allow-scripts') note(`popout sandbox ${evidence.popout.paper.sandbox}`);
  if (!evidence.popout.paper.note.includes('同一画布')) note('popout note missing');
  if (evidence.popout.paper.nestedCards !== 0) note(`popout nested cards ${evidence.popout.paper.nestedCards}`);
  if (evidence.popout.paper.nestedBorder !== '0px') note(`popout nested border ${evidence.popout.paper.nestedBorder}`);
  if (evidence.popout.paper.embedBorder !== '0px/0px') note(`popout embed border ${evidence.popout.paper.embedBorder}`);
  if (evidence.popout.paper.fullWidthButtons !== 0) note(`popout repeated full-width buttons ${evidence.popout.paper.fullWidthButtons}`);
  assertCopyRows(evidence.popout.paper.copy, 'popout');
  assertCopyRows(evidence.popout.paper.threadCopy, 'popout thread');
  await page.locator('#scene-popout').screenshot({ path: path.join(shots, files.popoutPaper), animations: 'disabled' });
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  await new Promise((resolve) => setTimeout(resolve, 250));
  await page.locator('#scene-popout').screenshot({ path: path.join(shots, files.popoutObsidian), animations: 'disabled' });
} finally {
  await app.close();
}

const pixelReport = JSON.parse(execFileSync('python3', ['-c', `
import json
from pathlib import Path
from PIL import Image
shots = Path(${JSON.stringify(shots)})
names = ${JSON.stringify(Object.values(files))}
def blue(p):
    r,g,b = p[:3]
    spread = max(r,g,b) - min(r,g,b)
    if spread <= 7 or max(r,g,b) != b: return False
    hue = 240 + (r-g) * 60 / spread
    return b >= 80 and b - max(r,g) >= 28 and hue >= 165 and hue <= 260
report = {}
for name in names:
    im = Image.open(shots / name).convert('RGB')
    px = im.load()
    count = 0
    for y in range(0, im.size[1], 2):
        for x in range(0, im.size[0], 2):
            if blue(px[x,y]): count += 1
    report[name] = {'width': im.size[0], 'height': im.size[1], 'sampledBlue': count}
print(json.dumps(report))
`], { encoding: 'utf8' }));

const hashes = {};
for (const name of Object.values(files)) {
  const bytes = await readFile(path.join(shots, name));
  hashes[name] = createHash('sha256').update(bytes).digest('hex');
  const pixels = pixelReport[name];
  if (!pixels || pixels.width < 100 || pixels.height < 100) note(`${name} is too small`);
  if (pixels && pixels.sampledBlue > 80) note(`${name} has ${pixels.sampledBlue} sampled blue pixels`);
}

const lines = [
  '# 会话区渲染截图证据',
  '',
  '窗口以隐藏、无焦点方式运行。下面的数值来自页面计算样式、沙箱属性和截图像素，不是口头判断。',
  '',
  `- 窗口可见: ${evidence.window?.visible}；焦点: ${evidence.window?.focused}；Dock: ${evidence.window?.dockVisible ?? 'n/a'}`,
  `- 分段激活项上边框: ${evidence.paper.measured?.segment?.borderTopWidth ?? 'missing'}`,
  `- iframe sandbox: ${evidence.paper.measured?.sandbox ?? 'missing'}；referrer: ${evidence.paper.measured?.referrer ?? 'missing'}`,
  `- 自动高度回调: ${(evidence.paper.measured?.heights ?? []).join(', ') || 'missing'}`,
  `- Paper 沙箱背景: ${(evidence.paper.backgrounds ?? []).join(' | ') || 'missing'}`,
  `- Obsidian 沙箱背景: ${(evidence.obsidian.backgrounds ?? []).join(' | ') || 'missing'}`,
  `- 流式围栏 iframe: ${evidence.edges?.streamingIframes ?? 'missing'}；超限围栏 iframe: ${evidence.edges?.oversizeIframes ?? 'missing'}`,
  `- 全宽接力 iframe 数: ${evidence.popout?.paper?.iframes ?? 'missing'}；沙箱: ${evidence.popout?.paper?.sandbox ?? 'missing'}`,
  `- 复制按钮单行: paper ${summarizeCopy(evidence.paper.measured?.copy)}；edges ${summarizeCopy(evidence.edges?.copy)}；popout ${summarizeCopy(evidence.popout?.paper?.copy)}`,
  `- 右侧全宽内重复全宽按钮: ${evidence.popout?.paper?.fullWidthButtons ?? 'missing'}；嵌套内卡: ${evidence.popout?.paper?.nestedCards ?? 'missing'}；嵌入边框: ${evidence.popout?.paper?.embedBorder ?? 'missing'}`,
  '',
  '## SHA-256',
  '',
  ...Object.entries(hashes).map(([name, hash]) => `- ${name}: ${hash}`),
  '',
  '## 抽样蓝色像素',
  '',
  ...Object.entries(pixelReport).map(([name, pixels]) => `- ${name}: ${pixels.sampledBlue}（${pixels.width}×${pixels.height}）`),
  '',
  evidence.problems.length ? `## 未通过\n\n${evidence.problems.map((problem) => `- ${problem}`).join('\n')}` : '## 结果\n\n断言全部通过。',
  '',
];
await writeFile(path.join(shots, 'evidence.md'), lines.join('\n'));
await rm(output, { recursive: true, force: true });
if (evidence.problems.length) {
  console.error(evidence.problems.join('\n'));
  process.exitCode = 1;
} else {
  console.log(`evidence ${path.join(shots, 'evidence.md')}`);
}
