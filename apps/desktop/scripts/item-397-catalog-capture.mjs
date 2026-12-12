import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
const out = process.env.PEER_CAPTURE_OUT;
const manifests = ['peer', 'codex', 'claude_code', 'opencode'].map(id => JSON.parse(
  readFileSync(new URL('../../../packages/runtime-manifest/manifests/' + id + '.json', import.meta.url))));
const fixture = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { RuntimeModelPicker } from './renderer/src/project-agent/RuntimeModelPicker.tsx';
import { RuntimeEngines } from './renderer/src/settings/RuntimeEngines.tsx';
import { ModelCatalogDialog } from './renderer/src/app/components/ModelCatalogDialog.tsx';
import './renderer/src/styles.css';
import './renderer/src/styles/llm-settings.css';

const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') || 'light';
document.documentElement.lang = 'zh-CN';
const i18n = createI18n('zh-CN');
const manifests = ${JSON.stringify(manifests)};
const instances = manifests.slice(0,2).map(m => ({manifestId:m.id,displayName:m.displayName,enabled:true,
  instanceId:m.id==='peer'?'peer-builtin':'codex-default',authMode:m.authModes[0].id}));
const ids = ['gpt-6.3-astra','gpt-6.2-sol','gpt-6.2-astra','gpt-6.1-terra','gpt-6.1-sol',
  'gpt-6-astra','gpt-6-sol','gpt-6-luna','gpt-5.6-luna'];
const levels = ['low','medium','high','xhigh','max','ultra','persistent'];
const models = ids.map((id,i) => ({id,label:id.toUpperCase().replace('-ASTRA',' Astra').replace('-SOL',' Sol'),
  supportsVision:true,supportsReasoning:true,reasoningEffortValues:levels.slice(0,i===0?7:i>=7?5:6)}));
let checks = 0;
Object.assign(window.peerAgent,{
  runtimeInstancesList:async()=>({instances,discoveredInstances:[],revision:1,defaultInstanceId:'peer-builtin'}),
  runtimePoolStatus:async()=>({slots:[]}),
  runtimeManifestsList:async()=>({manifests}),
  runtimeInstancesProbe:async()=>({revision:1,probes:[{
    kind:'codex',manifestId:'codex',instanceId:'codex-default',transport:'codex_app_server',version:'0.177.1',
    protocol:'codex_app_server',installationPath:'/opt/peer-fixture/bin/codex',admitted:true,admissionBlockers:[],
    capabilities:{models:++checks===1?[...ids.slice(1),'gpt-5.5','gpt-5.6-sol','gpt-5.6-terra']:ids,
    efforts:levels.slice(0,checks===1?4:5),quotaSource:'log'},
  }]})
});
const noop = () => {};
createRoot(document.getElementById('root')).render(
  <main style={{background:'var(--paper-base)',minHeight:'100vh',padding:'40px 64px',boxSizing:'border-box'}}>
    {params.get('view')==='drawer'
      ? <RuntimeModelPicker binding={{kind:'codex',model:ids[0],effort:'persistent'}} name="Codex CLI" zh
          capabilities={{models:ids,efforts:levels.slice(0,5)}} routingModels={models.map(m=>({id:m.id,reasoningEffortLevels:m.reasoningEffortValues}))} onChange={noop}/>
      : <RuntimeEngines i18n={i18n} modelCount={3} onOpenProviders={noop}/>}
    {params.get('view')==='oauth' && <ModelCatalogDialog i18n={i18n} providerName="ChatGPT" channelId="openai"
      models={models} configuredModels={[{model:ids[2],id:'existing'}]} source="remote" fetchedAt={Date.now()}
      allowManualModel loading={false} onRefresh={noop} onImport={async()=>{}} onClose={noop}/>}
  </main>);
`;

function metrics(oauth) {
  const rgb = s => s.match(/[\d.]+/g)?.map(Number) || [];
  const lum = values => values.slice(0,3).reduce((sum, v, i) => {
    const c = v / 255;
    return sum + [0.2126, 0.7152, 0.0722][i] * (c <= .04045 ? c/12.92 : ((c+.055)/1.055)**2.4);
  },0);
  const selectors = oauth ? ['.llm-catalog-item-main code','.llm-catalog-item-main small','.llm-catalog-manual strong','.llm-catalog-manual small','.llm-catalog-dialog header p']
    : ['.runtime-model-chip','.runtime-detail-block dt','.runtime-detail-block dd','.runtime-center-header h1'];
  const contrasts = {};
  for (const selector of selectors) {
    const el = document.querySelector(selector);
    if (!el) throw Error(selector);
    let bg = el;
    while (bg && getComputedStyle(bg).backgroundColor==='rgba(0, 0, 0, 0)') bg = bg.parentElement;
    const a = lum(rgb(getComputedStyle(el).color)), b = lum(rgb(getComputedStyle(bg).backgroundColor));
    contrasts[selector] = +((Math.max(a,b)+.05)/(Math.min(a,b)+.05)).toFixed(2);
  }
  const surface = document.querySelector(oauth ? '.llm-catalog-dialog' : '.runtime-grid');
  const focus = getComputedStyle(document.activeElement);
  const focusColors = [focus.borderColor,...(focus.boxShadow.match(/rgba?\([^)]+\)/g)||[])];
  const rect = document.querySelector(oauth?'.llm-catalog-item-main code':'.runtime-model-chip').getBoundingClientRect();
  return { contrasts, minContrast:Math.min(...Object.values(contrasts)),focusColors,
    neutralFocus:focusColors.every(s=>{const [r,g,b]=rgb(s);return Math.max(r,g,b)-Math.min(r,g,b)<=12}),
    overflow:Math.max(document.documentElement.scrollWidth-innerWidth,surface.scrollWidth-surface.clientWidth),
    width:innerWidth,height:innerHeight,astraVisible:rect.width>0&&rect.top>=0&&rect.bottom<=innerHeight &&
      surface.innerText.includes('gpt-6.3-astra')&&!surface.innerText.includes('gpt-5.5') };
}

test('hidden desktop account catalogs',async t=>{
  assert.ok(out);
  await mkdir(out,{recursive:true});
  const result = { pageErrors:[], consoleErrors:[], captures:[] };
  const {app,page,open} = await openCraftFixture(t,fixture,()=>{window.peerAgent=new Proxy({}, { get: (t,k) => t[k] ?? (String(k).startsWith('on') ? () => () => {} : async () => ({})) });},
    {width:1280,height:800,focusable:false,useContentSize:true});
  page.on('pageerror',e=>{console.error(e); result.pageErrors.push(e.message)});
  page.on('console',m=>{if(m.type()==='error') result.consoleErrors.push(m.text())});
  for(const [theme,name] of [['light','paper'],['dark','obsidian']]){
    await open('drawer',theme);
    await page.locator('.model-selection-trigger').click();
    const slider = page.locator('.reasoning-effort-slider');
    await slider.waitFor();
    assert.equal(await slider.getAttribute('aria-valuetext'), '持续');
    // Seven account levels plus the explicit engine-default option.
    assert.equal(await page.locator('.reasoning-effort-slider-tick').count(),8);
    result.drawer = { levels:7, selected:'persistent', defaultOption:true };
    for(const oauth of [false,true]){
      await open(oauth?'oauth':'runtime',theme);
      if(oauth){
        await page.locator('.llm-catalog-item').first().click();
        const levels='low · medium · high · xhigh · max · ultra · persistent';
        await page.getByText(levels,{exact:true}).waitFor();
        await page.locator('.llm-catalog-manual input').focus();
        result.efforts=levels.split(' · ');
      }else{
        await page.locator('[data-runtime-instance="codex-default"]').click();
        await page.getByText('gpt-5.5',{exact:true}).waitFor();
        await page.locator('.runtime-detail-probe').first().click();
        await page.getByText('gpt-6.3-astra',{exact:true}).waitFor();
        await page.getByText('共同推理强度',{exact:true}).waitFor();
        assert.equal(await page.locator('.runtime-model-chip').count(),9);
        await page.locator('.runtime-detail-probe').first().focus();
      }
      await page.waitForTimeout(450);
      const state=await app.evaluate(({BrowserWindow})=>{
        const w=BrowserWindow.getAllWindows()[0];
        return {windowVisible:w.isVisible(),windowFocused:w.isFocused(),focusable:w.isFocusable()};
      });
      const file='item-397-'+(oauth?'oauth-catalog-dialog':'runtime-codex-models')+'-'+name+'.png';
      await page.screenshot({path:path.join(out,file),animations:'disabled',scale:'css'});
      result.captures.push({file,...state,...await page.evaluate(metrics,oauth)});
    }
  }
  result.windowVisible = result.captures.some(c=>c.windowVisible);
  result.windowFocused = result.captures.some(c=>c.windowFocused);
  result.minContrast = Math.min(...result.captures.map(c=>c.minContrast));
  await writeFile(path.join(out,'item-397-visual-report.json'),JSON.stringify(result,null,2)+'\n');
  assert.deepEqual(result.pageErrors,[]);
  assert.deepEqual(result.consoleErrors,[]);
  for(const c of result.captures) {
    assert.ok(!c.windowVisible&&!c.windowFocused&&!c.focusable&&c.width===1280&&c.height===800);
    assert.ok(c.neutralFocus&&c.astraVisible&&c.minContrast>=4.5&&c.overflow===0,JSON.stringify(c));
  }
});
