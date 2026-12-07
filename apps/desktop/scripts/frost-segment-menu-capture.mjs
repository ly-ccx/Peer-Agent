// Hidden, unfocused Electron capture for segmented controls, range sliders,
// and the provider overflow menu. Not part of the default test suite.
import { createRequire } from 'node:module';
import { execFileSync } from 'node:child_process';
import { mkdir, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { build } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const shots = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/screenshots-item232';
const entryId = '\0frost-segment-menu-fixture';
const fixtureSource = `
import './renderer/src/styles.css';
import './renderer/src/app/components/overflow-menu.css';
import './renderer/src/styles/settings-page.css';
import './renderer/src/styles/llm-settings.css';
import './renderer/src/app/components/provider-settings.css';
`;

const markup = `<!doctype html><html data-theme="light"><meta charset="utf-8">
<style>body{min-width:0;margin:0;background:var(--paper-base)} #appearance-shot,#provider-shot{width:680px;margin:28px} #provider-shot{padding-bottom:148px} *,*::before,*::after{transition:none !important;animation:none !important}</style>
<body>
<div id="appearance-shot" class="settings-content">
  <header class="frost-page-heading"><h1>外观</h1><p>界面与代码</p></header>
  <div class="appearance-panel">
    <div class="appearance-settings-list appearance-settings-card">
      <div class="appearance-settings-row">
        <div class="appearance-settings-row-meta"><span class="appearance-settings-row-title">窗口材质</span></div>
        <div class="ui-choice-strip appearance-segmented appearance-segmented--inline" role="radiogroup" aria-label="窗口材质">
          <button type="button" role="radio" aria-checked="true" class="active is-active">毛玻璃</button>
          <button type="button" role="radio" aria-checked="false">实色</button>
        </div>
      </div>
      <div class="appearance-settings-row">
        <div class="appearance-settings-row-meta"><span class="appearance-settings-row-title">界面字体大小</span></div>
        <div class="ui-choice-strip appearance-segmented appearance-segmented--inline" role="radiogroup" aria-label="界面字体大小">
          <button type="button" role="radio" aria-checked="true" class="active is-active">小</button>
          <button type="button" role="radio" aria-checked="false">中</button>
          <button type="button" role="radio" aria-checked="false">大</button>
        </div>
      </div>
      <div class="appearance-settings-row">
        <div class="appearance-settings-row-meta"><span class="appearance-settings-row-title">代码字体</span><span class="appearance-settings-row-value">15px</span></div>
        <span class="appearance-slider" style="--slider-pct: 42%">
          <input class="appearance-slider-input" type="range" min="10" max="22" value="15" aria-label="代码字体">
        </span>
      </div>
      <div class="appearance-settings-row">
        <div class="appearance-settings-row-meta"><span class="appearance-settings-row-title">差异标记</span></div>
        <div class="ui-choice-strip appearance-segmented appearance-segmented--inline" role="radiogroup" aria-label="差异标记">
          <button type="button" role="radio" aria-checked="true" class="active is-active">颜色</button>
          <button type="button" role="radio" aria-checked="false">+/- 符号</button>
        </div>
      </div>
    </div>
  </div>
</div>
<div id="provider-shot" class="settings-content">
  <div class="settings-provider-page">
    <div class="llm-connected-group">
      <header class="llm-connected-band"><h2>已连接服务</h2><span class="llm-connected-meta">1 个服务</span></header>
      <div class="llm-provider-list">
        <div class="llm-provider-group">
          <div class="llm-group-header">
            <button type="button" class="llm-group-toggle" aria-expanded="false">
              <span class="llm-service-copy"><strong>OpenAI</strong><span class="llm-group-count">API Key · 2 个模型</span></span>
            </button>
            <span class="llm-connection-status tone-ok">已连接</span>
            <div class="llm-group-actions">
              <div class="pa-overflow">
                <button type="button" class="pa-overflow-trigger" aria-haspopup="menu" aria-expanded="true" aria-label="管理 OpenAI">···</button>
                <div class="pa-overflow-menu" role="menu">
                  <button type="button" role="menuitem">编辑连接</button>
                  <button type="button" role="menuitem" class="danger">删除服务</button>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  </div>
</div>
</body></html>`;

function saturatedBlue(color) {
  const hits = [];
  for (const match of String(color).matchAll(/rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)/g)) {
    const r = Number(match[1]);
    const g = Number(match[2]);
    const b = Number(match[3]);
    const max = Math.max(r, g, b);
    const min = Math.min(r, g, b);
    const saturation = max === 0 ? 0 : (max - min) / max;
    if (b === max && b >= 80 && b - Math.max(r, g) >= 28 && saturation >= 0.28) hits.push(match[0]);
  }
  return hits;
}

function problemsFor(theme, measured, hover) {
  const problems = [];
  const expectedFill = theme === 'light' ? 'rgb(255, 255, 255)' : 'rgb(49, 49, 55)';
  if (measured.selected.length !== 3) problems.push(`expected 3 selected segments, got ${measured.selected.length}`);
  for (const item of measured.selected) {
    if (item.borderTopWidth !== '0px' || item.borderLeftWidth !== '0px') problems.push(`${item.label} border ${item.borderTopWidth}/${item.borderLeftWidth}`);
    if (item.outlineStyle !== 'none') problems.push(`${item.label} outline ${item.outlineStyle}`);
    if (item.backgroundColor !== expectedFill) problems.push(`${item.label} fill ${item.backgroundColor}, expected ${expectedFill}`);
  }
  if (measured.items.length !== 2) problems.push(`expected 2 menu items, got ${measured.items.length}`);
  for (const item of measured.items) {
    if (item.borderTopWidth !== '0px' || item.borderLeftWidth !== '0px') problems.push(`${item.label} menu border ${item.borderTopWidth}/${item.borderLeftWidth}`);
    if (item.backgroundColor !== 'rgba(0, 0, 0, 0)') problems.push(`${item.label} default fill ${item.backgroundColor}`);
    if (item.boxShadow !== 'none') problems.push(`${item.label} shadow ${item.boxShadow}`);
  }
  const sliderColors = [
    measured.slider.accentColor,
    measured.slider.thumb.backgroundColor,
    measured.slider.thumb.borderTopColor,
    measured.slider.track.backgroundColor,
    measured.slider.track.backgroundImage,
  ];
  for (const color of sliderColors) {
    const hits = saturatedBlue(color);
    if (hits.length) problems.push(`saturated blue in slider ${hits.join(', ')} from ${color}`);
  }
  if (hover.borderTopWidth !== '0px' || hover.borderLeftWidth !== '0px') problems.push(`hover border ${hover.borderTopWidth}`);
  if (hover.backgroundColor === 'rgba(0, 0, 0, 0)') problems.push('hover fill stayed transparent');
  const hoverBlue = saturatedBlue(hover.backgroundColor);
  if (hoverBlue.length) problems.push(`hover fill is blue ${hover.backgroundColor}`);
  return problems;
}

const output = path.join(tmpdir(), `peer-frost-segment-${process.pid}`);
await rm(output, { recursive: true, force: true });
await build({
  root: desktop,
  configFile: path.join(desktop, 'vite.config.ts'),
  logLevel: 'error',
  plugins: [{
    name: 'frost-segment-menu-fixture',
    enforce: 'pre',
    resolveId(specifier, importer) {
      if (specifier === entryId) return entryId;
      if (importer === entryId && specifier.startsWith('./')) return path.resolve(desktop, specifier);
    },
    load(specifier) {
      if (specifier === entryId) return fixtureSource;
    },
  }],
  build: {
    outDir: output,
    emptyOutDir: true,
    cssCodeSplit: false,
    rollupOptions: { input: entryId, output: { entryFileNames: 'fixture.js' } },
  },
});

const css = (await readdir(path.join(output, 'assets'))).filter(name => name.endsWith('.css'))
  .map(name => `<link rel="stylesheet" href="./assets/${name}">`).join('');
const html = markup.replace('<meta charset="utf-8">', `<meta charset="utf-8">${css}`);
await writeFile(path.join(output, 'index.html'), html);
const launcher = path.join(output, 'main.cjs');
await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
  const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
  app.setPath('userData',${JSON.stringify(path.join(output, 'profile'))});
  app.whenReady().then(() => createWindow({ width: 960, height: 820, webPreferences: { sandbox: true, contextIsolation: true } })
    .loadFile(${JSON.stringify(path.join(output, 'index.html'))}));`);

await mkdir(shots, { recursive: true });
const app = await launchElectronTest({
  args: ['--force-device-scale-factor=2', launcher],
  executablePath: require('electron'),
  timeout: 30000,
});

const evidence = { window: null, themes: {}, problems: [] };
try {
  const page = await app.firstWindow();
  page.setDefaultTimeout(8000);
  await page.waitForSelector('#appearance-shot .appearance-segmented');
  const nativeWindow = await app.browserWindow(page);
  evidence.window = await nativeWindow.evaluate(window => ({ visible: window.isVisible(), focused: window.isFocused() }));
  if (evidence.window.visible || evidence.window.focused) {
    evidence.problems.push(`window visible=${evidence.window.visible} focused=${evidence.window.focused}`);
  }
  if (process.platform === 'darwin') {
    const dockVisible = await app.evaluate(({ app: electronApp }) => electronApp.dock.isVisible());
    evidence.window.dockVisible = dockVisible;
    if (dockVisible) evidence.problems.push('dock icon visible');
  }

  const files = {
    light: {
      appearance: '01-settings-segmented-slider-paper.png',
      menu: '03-provider-menu-borderless-paper.png',
    },
    dark: {
      appearance: '02-settings-segmented-slider-obsidian.png',
      menu: '04-provider-menu-borderless-obsidian.png',
    },
  };

  for (const theme of ['light', 'dark']) {
    await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
    await page.evaluate(() => {
      if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
      return new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
    const measured = await page.evaluate(() => {
      const paint = node => {
        const style = getComputedStyle(node);
        return {
          label: node.textContent.trim(),
          borderTopWidth: style.borderTopWidth,
          borderLeftWidth: style.borderLeftWidth,
          outlineStyle: style.outlineStyle,
          backgroundColor: style.backgroundColor,
          color: style.color,
          boxShadow: style.boxShadow,
          borderRadius: style.borderRadius,
        };
      };
      const input = document.querySelector('#appearance-shot input[type="range"]');
      const thumb = getComputedStyle(input, '::-webkit-slider-thumb');
      const track = getComputedStyle(input, '::-webkit-slider-runnable-track');
      const root = getComputedStyle(document.documentElement);
      const active = document.querySelector('#appearance-shot .appearance-segmented > button[aria-checked="true"]');
      const activeStyle = getComputedStyle(active);
      return {
        tokens: {
          theme: document.documentElement.dataset.theme,
          segmentActive: root.getPropertyValue('--segment-active-bg').trim(),
          controlHover: root.getPropertyValue('--control-fill-hover').trim(),
          paperRaised: root.getPropertyValue('--paper-raised').trim(),
          graphite: root.getPropertyValue('--graphite-base').trim(),
          segmentTrack: root.getPropertyValue('--segment-track').trim(),
          segmentFg: root.getPropertyValue('--segment-active-fg').trim(),
          buttonSegment: activeStyle.getPropertyValue('--segment-active-bg').trim(),
          buttonHover: activeStyle.getPropertyValue('--control-fill-hover').trim(),
          buttonPaper: activeStyle.getPropertyValue('--paper-raised').trim(),
          buttonGraphite: activeStyle.getPropertyValue('--graphite-base').trim(),
        },
        selected: [...document.querySelectorAll('#appearance-shot .appearance-segmented > button[aria-checked="true"]')].map(paint),
        tracks: [...document.querySelectorAll('#appearance-shot .appearance-segmented')].map(node => {
          const style = getComputedStyle(node);
          return { borderTopWidth: style.borderTopWidth, backgroundColor: style.backgroundColor, borderRadius: style.borderRadius, padding: style.padding, gap: style.columnGap };
        }),
        slider: {
          accentColor: getComputedStyle(input).accentColor,
          thumb: { backgroundColor: thumb.backgroundColor, borderTopColor: thumb.borderTopColor, width: thumb.width, height: thumb.height },
          track: { backgroundColor: track.backgroundColor, backgroundImage: track.backgroundImage, height: track.height },
        },
        items: [...document.querySelectorAll('#provider-shot [role="menuitem"]')].map(paint),
      };
    });
    await page.locator('#appearance-shot').screenshot({
      path: path.join(shots, files[theme].appearance),
      animations: 'disabled',
      scale: 'device',
    });
    const edit = page.locator('#provider-shot [role="menuitem"]').first();
    await edit.hover();
    const hover = await edit.evaluate(node => {
      const style = getComputedStyle(node);
      return {
        borderTopWidth: style.borderTopWidth,
        borderLeftWidth: style.borderLeftWidth,
        backgroundColor: style.backgroundColor,
        boxShadow: style.boxShadow,
      };
    });
    await page.locator('#provider-shot').screenshot({
      path: path.join(shots, files[theme].menu),
      animations: 'disabled',
      scale: 'device',
    });
    await page.mouse.move(0, 0);
    const themeProblems = problemsFor(theme, measured, hover);
    evidence.themes[theme] = { measured, hover, problems: themeProblems };
    evidence.problems.push(...themeProblems.map(problem => `${theme}: ${problem}`));
  }
} finally {
  await app.close();
  await rm(output, { recursive: true, force: true });
}

const pixelReport = JSON.parse(execFileSync('python3', ['-c', `
import json
from pathlib import Path
from PIL import Image
shots = Path(${JSON.stringify(shots)})
def dist(a,b):
    return sum(abs(x-y) for x,y in zip(a,b))
def components(im, pred):
    px = im.load(); w,h = im.size
    seen=set(); found=[]
    for y in range(h):
        for x in range(w):
            if (x,y) in seen or not pred(px[x,y]): continue
            stack=[(x,y)]; seen.add((x,y)); n=0
            minx=maxx=x; miny=maxy=y
            while stack:
                cx,cy=stack.pop(); n+=1
                for nx,ny in ((cx+1,cy),(cx-1,cy),(cx,cy+1),(cx,cy-1)):
                    if 0<=nx<w and 0<=ny<h and (nx,ny) not in seen and pred(px[nx,ny]):
                        seen.add((nx,ny)); stack.append((nx,ny))
                        minx=min(minx,nx); maxx=max(maxx,nx); miny=min(miny,ny); maxy=max(maxy,ny)
            found.append({'n':n,'x':minx,'y':miny,'w':maxx-minx+1,'h':maxy-miny+1})
    return found
def thumb(im, pred):
    boxes=[b for b in components(im, pred) if 18<=b['w']<=40 and 18<=b['h']<=40 and b['n']>80]
    boxes.sort(key=lambda b: -b['n'])
    return boxes[0] if boxes else None
def sample(im, box, dx):
    px=im.load()
    x=min(max(box['x']+dx,0), im.size[0]-1)
    y=box['y']+box['h']//2
    return list(px[x,y])
out={}
paper=Image.open(shots/'01-settings-segmented-slider-paper.png').convert('RGB')
dark=Image.open(shots/'02-settings-segmented-slider-obsidian.png').convert('RGB')
paper_thumb=thumb(paper, lambda c: c[0]>248 and c[1]>248 and c[2]>248)
dark_thumb=thumb(dark, lambda c: dist(c,(231,232,236))<=18)
out['paperThumb']=paper_thumb
out['darkThumb']=dark_thumb
if paper_thumb:
    out['paperLeft']=sample(paper, paper_thumb, -12)
    out['paperRight']=sample(paper, paper_thumb, paper_thumb['w']+12)
if dark_thumb:
    out['darkLeft']=sample(dark, dark_thumb, -12)
    out['darkRight']=sample(dark, dark_thumb, dark_thumb['w']+12)
blue=[]
for name in ['01-settings-segmented-slider-paper.png','02-settings-segmented-slider-obsidian.png','03-provider-menu-borderless-paper.png','04-provider-menu-borderless-obsidian.png']:
    im=Image.open(shots/name).convert('RGB'); px=im.load(); w,h=im.size; hits=0
    for y in range(0,h,2):
        for x in range(0,w,2):
            r,g,b=px[x,y]
            if b>=90 and b>r+40 and b>g+30: hits+=1
    blue.append({'file':name,'hits':hits})
out['blue']=blue
print(json.dumps(out))
`], { encoding: 'utf8' }));
evidence.pixels = pixelReport;
if (!pixelReport.paperThumb) evidence.problems.push('paper slider thumb circle was not painted');
if (!pixelReport.darkThumb) evidence.problems.push('obsidian slider thumb circle was not painted');
for (const side of ['paper', 'dark']) {
  const left = pixelReport[`${side}Left`];
  const right = pixelReport[`${side}Right`];
  if (left && right) {
    const gap = Math.abs(left[0] - right[0]) + Math.abs(left[1] - right[1]) + Math.abs(left[2] - right[2]);
    if (gap < 40) evidence.problems.push(`${side} slider fill is not distinct from the track (${left.join(',')} vs ${right.join(',')})`);
  }
}
for (const item of pixelReport.blue) {
  if (item.hits) evidence.problems.push(`${item.file} has ${item.hits} saturated blue samples`);
}

const lines = [
  '# Item 235 Frost 分段、菜单与滑块实测',
  '',
  '窗口为隐藏且无焦点的 Electron 测试窗。样式来自设置页真实 CSS（`styles.css`、`appearance.css`、`overflow-menu.css`、`llm-settings.css`、`provider-settings.css`），菜单嵌在 `.llm-group-actions` 内。',
  '',
  `- 窗口：visible=${evidence.window?.visible} focused=${evidence.window?.focused} dockVisible=${evidence.window?.dockVisible ?? 'n/a'}`,
  `- 截图目录：\`${shots}\``,
  '',
];
for (const [theme, report] of Object.entries(evidence.themes)) {
  lines.push(`## ${theme === 'light' ? 'Paper' : 'Obsidian'}`, '');
  lines.push('解析到的 token：', '');
  for (const [key, value] of Object.entries(report.measured.tokens)) lines.push(`- ${key}: \`${value}\``);
  lines.push('', '选中分段：', '');
  for (const item of report.measured.selected) {
    lines.push(`- ${item.label}: borderTop=${item.borderTopWidth} borderLeft=${item.borderLeftWidth} outline=${item.outlineStyle} background=${item.backgroundColor} color=${item.color} radius=${item.borderRadius}`);
  }
  lines.push('', '外槽：', '');
  for (const track of report.measured.tracks) {
    lines.push(`- borderTop=${track.borderTopWidth} background=${track.backgroundColor} radius=${track.borderRadius} padding=${track.padding} gap=${track.gap}`);
  }
  lines.push('', '滑块：', '');
  lines.push(`- accent=${report.measured.slider.accentColor}`);
  lines.push(`- thumb ${report.measured.slider.thumb.width}×${report.measured.slider.thumb.height} fill=${report.measured.slider.thumb.backgroundColor} border=${report.measured.slider.thumb.borderTopColor}`);
  lines.push(`- track height=${report.measured.slider.track.height} fill=${report.measured.slider.track.backgroundColor}`);
  lines.push(`- track image=${report.measured.slider.track.backgroundImage}`);
  lines.push('', '菜单默认态：', '');
  for (const item of report.measured.items) {
    lines.push(`- ${item.label}: borderTop=${item.borderTopWidth} borderLeft=${item.borderLeftWidth} background=${item.backgroundColor} shadow=${item.boxShadow} color=${item.color}`);
  }
  lines.push('', `编辑连接 hover：borderTop=${report.hover.borderTopWidth} borderLeft=${report.hover.borderLeftWidth} background=${report.hover.backgroundColor} shadow=${report.hover.boxShadow}`, '');
}
lines.push('## 滑块绘制', '');
lines.push('Chromium 对 range 伪元素的 getComputedStyle 返回的是 input 盒，不是圆柄。下面用截图像素核对圆柄和已填轨道。', '');
lines.push(`- Paper thumb: \`${JSON.stringify(pixelReport.paperThumb)}\` left=${pixelReport.paperLeft?.join(',')} right=${pixelReport.paperRight?.join(',')}`);
lines.push(`- Obsidian thumb: \`${JSON.stringify(pixelReport.darkThumb)}\` left=${pixelReport.darkLeft?.join(',')} right=${pixelReport.darkRight?.join(',')}`);
lines.push(`- 蓝色抽样: ${pixelReport.blue.map(item => `${item.file}=${item.hits}`).join(', ')}`, '');
lines.push('## 断言', '');
if (evidence.problems.length === 0) lines.push('全部通过。');
else for (const problem of evidence.problems) lines.push(`- ${problem}`);
lines.push('');
await writeFile(path.join(shots, 'evidence.md'), `${lines.join('\n')}\n`);

if (evidence.problems.length) {
  console.error(evidence.problems.join('\n'));
  process.exit(1);
}
console.log(`evidence ${path.join(shots, 'evidence.md')}`);
