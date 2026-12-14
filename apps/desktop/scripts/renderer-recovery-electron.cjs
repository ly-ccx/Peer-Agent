// Launch with an isolated --user-data-dir and PEER_ELECTRON_TEST_WINDOW=hidden.
const { app, BrowserWindow, WebContentsView, nativeTheme, session } = require('electron');
const { setupElectronFixtureWindows, silentElectronTest } = require('../electron/main/electron-test-window.cjs');
const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs');
const { setTimeout: delay } = require('node:timers/promises');
const ts = require('typescript');
assert.ok(silentElectronTest && process.env.PEER_DATA_HOME && process.env.SHOTS && app.commandLine.hasSwitch('user-data-dir'));
app.dock?.hide();
const out = process.env.SHOTS;
fs.mkdirSync(out, { recursive: true });
async function until(test) {
  const start = Date.now();
  while (!test()) {
    if (Date.now() - start > 10000) throw Error(String(test));
    await delay(20);
  }
}

async function singleClick(wc, x, y) {
  for (const type of ['mousePressed', 'mouseReleased']) {
    await wc.debugger.sendCommand('Input.dispatchMouseEvent', { x, y, button: 'left', clickCount: 1, type });
  }
}

async function stressDetails(wc) {
  await wc.debugger.sendCommand('Emulation.setEmulatedMedia', {
    features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }],
  });
  const results = {};
  for (const name of ['motion-details', 'bot-trace-step', 'bot-task-information']) {
    await wc.executeJavaScript(`{
      document.body.style.padding = '0';
      document.body.innerHTML = '<details class="${name}"><summary>Select this text</summary><div style="height:120px">Content</div></details>';
      const details = document.querySelector('details');
      const summary = details.querySelector('summary');
      window.selectedHits = { clicks: 0, opening: 0, closing: 0 };
      summary.onmousedown = event => {
        if (!event.isTrusted || event.detail !== 1 || getSelection().toString() !== summary.textContent) return;
        selectedHits.clicks++;
        const style = getComputedStyle(details, '::details-content');
        const height = parseFloat(style.height);
        if (style.contentVisibility === 'visible' && height > 0 && height < 120) {
          selectedHits[details.open ? 'opening' : 'closing']++;
        }
      };
      window.selectSummary = () => {
        getSelection().selectAllChildren(summary);
        const rect = summary.getBoundingClientRect();
        return [details.open, Math.round(rect.left + 32), Math.round(rect.top + rect.height / 2)];
      };
      void 0;
    }`);
    for (let i = 0; i < 40; i++) {
      const [open, x, y] = await wc.executeJavaScript('selectSummary()');
      assert.equal(open, i % 2 === 1, name);
      await singleClick(wc, x, y);
      // Alternate short and long holds so reversal shortening cannot favor one direction.
      await delay([40, 120, 120, 40][i % 4]);
    }
    const hits = await wc.executeJavaScript('selectedHits');
    assert.equal(hits.clicks, 40, name);
    assert.ok(hits.opening && hits.closing, name + ' must reverse in both directions');
    results[name] = hits;
  }
  return results;
}

async function stress(wc) {
  const read = file => fs.readFileSync(path.join(__dirname, '../renderer/src', file), 'utf8');
  const geometry = read('project-agent/state/conversationWindow.ts');
  const js = ts.transpile(geometry.slice(geometry.indexOf('export function conversationRowAt'), geometry.indexOf('export function restoreConversationOffset')), {
    module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022,
  });
  const styles = ['styles/tokens.css','project-agent/styles/bot-conversation.css','project-agent/styles/bot-task-detail.css',
    'project-agent/styles/bot-reply-trace.css','styles/motion.css','styles/workbench.css','chat/styles/chat-surface.css']
    .map(read).join('\n').replace(/@import[^;]+;/g, '');
  assert.doesNotMatch(styles, /content-visibility\s*:/i);
  await wc.executeJavaScript(`{
    const exports={};
    ${js}
    document.head.appendChild(document.createElement('style')).textContent=${JSON.stringify(styles)}+
      'body{margin:0}.bot-thread-row{height:60px!important;box-sizing:border-box;margin:0!important;padding:0!important}';
    const offsets=Array.from({length:10001},(_,i)=>i*60);
    window.hits=0;
    addEventListener('mousedown',e=>{if(e.isTrusted && e.target.closest('[data-message-id]')) hits++});
    window.moveToRow=i=>{
      const v=exports.conversationViewport(offsets,60*i,innerHeight);
      document.body.style.padding=v.before+'px 0 '+v.after+'px';
      document.body.innerHTML=offsets.slice(v.start,v.end).map((_,j)=>
        '<div class="bot-thread-row" data-settled="true" data-message-id="'+(v.start+j)+'"><details class="motion-details"><summary>Test row</summary><button class="attachment-strip">Attached</button></details></div>').join('');
      scrollTo(0,i*60);
      const row=document.querySelector('[data-message-id="'+i+'"]');
      row.firstChild.open=i%2===0;
      row.querySelector('summary').focus({preventScroll:true});
      getSelection().selectAllChildren(row.querySelector('summary'));
      return [row.getBoundingClientRect().top,getSelection().toString(),document.body.childElementCount];
    };
    void 0;
  }`);
  wc.debugger.attach();
  for (let batch = 0; batch < 100; batch++) {
    const [top, text, count] = await wc.executeJavaScript('moveToRow(' + batch*97 + ')');
    assert.equal(top, 0);
    assert.equal(text, 'Test row');
    assert.ok(count <= 28);
    for (let i = 0; i < 20; i++) {
      await singleClick(wc, 45, 60*(1+i%10)+(i%2 ? -1 : 1));
    }
  }
  const details = await stressDetails(wc);
  wc.debugger.detach();
  const clicks = await wc.executeJavaScript('hits');
  assert.equal(clicks, 2000);
  return { clicks, details };
}

async function capture(page, theme, focused) {
  await delay(150);
  const { data } = await page.debugger.sendCommand('Page.captureScreenshot', { format: 'png', fromSurface: true });
  const img = require('electron').nativeImage.createFromBuffer(Buffer.from(data, 'base64'));
  assert.ok(!img.isEmpty());
  fs.writeFileSync(path.join(out, 'recovery-' + theme + (focused ? '-focus' : '') + '.png'), img.toPNG());
  let blue = 0;
  const pixels = img.toBitmap();
  for (let i=0; i<pixels.length; i+=4) if (pixels[i] > pixels[i+2]+35 && pixels[i] > pixels[i+1]+20) blue++;
  assert.equal(blue, 0);
  return blue;
}

function measure() {
  const rgb = value => value.match(/[\d.]+/g).map(Number);
  const style = sel => getComputedStyle(document.querySelector(sel));
  const paper = rgb(style('main').backgroundColor);
  function lum(channels) {
    return channels.slice(0,3).reduce((s,c,i) => {
      const v = c/255;
      return s + [.2126,.7152,.0722][i]*(v <= .04045 ? v/12.92 : ((v+.055)/1.055)**2.4);
    },0);
  }
  return Object.fromEntries(['h1','p','aside','#retry','#close'].map(sel => {
    const css = style(sel);
    const bg = rgb(css.backgroundColor);
    const alpha = bg[3] ?? 1;
    const a = lum(rgb(css.color)), b = lum(paper.map((v,i)=>v*(1-alpha)+bg[i]*alpha));
    return [sel, +((Math.max(a,b)+.05)/(Math.min(a,b)+.05)).toFixed(3)];
  }));
}

async function run() {
  const { createMainWindowRecovery, isWindowReadyForUi } = await import('../electron/main/main-window-recovery.mjs');
  const create = setupElectronFixtureWindows(app, BrowserWindow);
  const win = create({ width: 1100, height: 760, titleBarStyle: 'hiddenInset', webPreferences: { sandbox: true } });
  let remote = 0, gone = 0, dialogs = 0, sends = 0;
  const metrics = {};
  const wc = win.webContents;
  wc.on('render-process-gone', () => gone++);
  session.defaultSession.webRequest.onBeforeRequest({ urls: ['http://*/*','https://*/*'] }, (_d, cb) => { remote++; cb({cancel:true}); });
  const records = [];
  let rejectReload = false;
  const recovery = createMainWindowRecovery({
    app, win, WebContentsView, log: row => records.push(row),
    loadRendererWindow: () => rejectReload ? Promise.reject(new Error("private")) : wc.loadURL('data:text/html,<body>ready</body>'),
    nativeFallback: () => dialogs++,
  });
  const ready = () => isWindowReadyForUi(win);
  recovery.load();
  await until(ready);
  Object.assign(metrics, await stress(wc));
  assert.ok(!win.isVisible() && !win.isFocused());
  metrics.clickCrashes = gone;
  assert.equal(gone, 0);
  let background = 0;
  const ticker = setInterval(() => { background++; if (ready()) sends++; }, 20);
  for (let attempt=1; attempt<=3; attempt++) {
    wc.forcefullyCrashRenderer();
    await until(() => gone === attempt);
    assert.ok(!ready());
    const before = sends, jobs = background;
    await delay(100);
    assert.equal(sends,before);
    assert.ok(background > jobs);
    if (attempt<3) {
      await until(ready);
      assert.equal(recovery.state.generation,attempt+1);
      assert.equal(await wc.executeJavaScript('document.body.innerText'),'ready');
    }
  }
  clearInterval(ticker);
  await until(() => recovery.page && !recovery.page.isLoading());
  const page = recovery.page;
  page.debugger.attach();
  await page.debugger.sendCommand('Emulation.setFocusEmulationEnabled', {enabled:true});
  await page.debugger.sendCommand('Emulation.setDeviceMetricsOverride', {width:1100,height:760,deviceScaleFactor:1,mobile:false});
  assert.equal(recovery.state.phase,'fallback');
  const key = async (keyCode) => {
    page.sendInputEvent({type:'keyDown', keyCode});
    if (keyCode === 'Enter') page.sendInputEvent({type:'char', keyCode:'\r'});
    if (!page.isDestroyed()) page.sendInputEvent({type:'keyUp', keyCode});
    await delay(80);
  };
  for (const [theme, source] of [['paper','light'],['obsidian','dark']]) {
    nativeTheme.themeSource = source;
    await page.executeJavaScript('document.activeElement.blur()');
    await capture(page, theme, false);
    const contrast = await page.executeJavaScript('('+measure.toString()+')()');
    assert.ok(Math.min(...Object.values(contrast))>=4.5);
    for (let i=0; i<4 && await page.executeJavaScript('document.activeElement.id') !== 'retry'; i++) await key('Tab');
    assert.equal(await page.executeJavaScript("document.querySelector(':focus-visible')?.id"),'retry');
    metrics[theme] = {contrast, bluePixels: await capture(page, theme, true)};
    assert.ok(!win.isVisible() && !win.isFocused());
  }
  metrics.unicodeIcons = await page.executeJavaScript('document.querySelector("header").textContent.trim().length');
  assert.equal(metrics.unicodeIcons,0);
  await page.executeJavaScript("location.href='https://blocked.invalid/'");
  await delay(100);
  assert.ok(page.getURL().startsWith('data:'));
  await key('Enter');
  await until(ready);
  assert.equal(recovery.state.generation,4);
  rejectReload = true;
  wc.emit('did-fail-load',{},-2,'private','private',true);
  await until(()=>recovery.page && !recovery.page.isLoading());
  recovery.page.forcefullyCrashRenderer();
  await until(()=>dialogs===1);
  assert.equal(remote,0);
  assert.ok(!JSON.stringify(records).includes('private'));
  Object.assign(metrics,{remote,dialogs,windowVisible:win.isVisible(),windowFocused:win.isFocused()});
  fs.writeFileSync(path.join(out,'metrics.json'),JSON.stringify(metrics,null,2));
  console.log(metrics);
  win.destroy();
}
app.whenReady().then(run).then(()=>app.exit(0),error=>{console.error(error);app.exit(1);});
