import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';
import { installMotionCapture } from './motion-capture.mjs';

// Virtual browser time makes missing input/frames and the CI late-click trace
// deterministic. Real components, native events and CSS have separate Electron coverage.
function browser(kind,expectedClicks,transitionEndsAt=0) {
  let now=0,next=0,frames=true;const tasks=new Map();
  const schedule=(callback,ms)=>{const id=++next;tasks.set(id,{at:now+ms,callback});return id};
  const control = () => {
    const listeners = new Set();
    return { listeners, addEventListener: (_, listener) => listeners.add(listener),
      removeEventListener: (_, listener) => listeners.delete(listener), querySelector: () => ({}) };
  };
  const trigger = control(), close = control();
  const panel={dataset:{motionOpen:'true'},inert:false,hidden:false,querySelector:()=>close,
    getAnimations:()=>now < transitionEndsAt ? [{transitionProperty:'transform',playState:'running'}] : [],
    parentElement:{querySelector:()=>null,getBoundingClientRect:()=>({right:800})},
    getBoundingClientRect:()=>({right:800,width:352})};
  const node={...trigger,open:true,querySelector:()=>trigger,getBoundingClientRect:()=>({height:100})};
  const context=vm.createContext({performance:{now:()=>now},setTimeout:schedule,clearTimeout:id=>tasks.delete(id),
    requestAnimationFrame:f=>frames?schedule(()=>f(now),16):0,cancelAnimationFrame:id=>tasks.delete(id),
    getComputedStyle:()=>({opacity:'1',contentVisibility:'visible',transform:'none'}),
    DOMMatrixReadOnly:class { a=1;m41=0; },document:{querySelector:()=>panel},node,options:{kind,expectedClicks}});
  vm.runInContext(`(${installMotionCapture})(node,options)`,context);
  let result;node.__rcMotionCapture.then(v=>{result=JSON.parse(JSON.stringify(v))});
  return {panel,get result(){return result},get listeners(){return trigger.listeners.size + close.listeners.size},get pending(){return tasks.size},
    click(action = 'open'){for(const f of (action === 'close' ? close : trigger).listeners)f()},stopFrames(){frames=false},
    async advance(ms){const end=now+ms;while(true){const entry=[...tasks].filter(([,t])=>t.at<=end).sort((a,b)=>a[1].at-b[1].at||a[0]-b[0])[0];if(!entry)break;tasks.delete(entry[0]);now=entry[1].at;entry[1].callback();}now=end;await Promise.resolve();}
  };
}
test('panel: an active CSS transition extends sampling beyond the minimum observation', async () => {
  const b = browser('panel', 1, 760);
  b.click();
  await b.advance(700);
  assert.equal(b.result, undefined);
  await b.advance(68);
  assert.equal(b.result, undefined, 'one idle frame does not establish stability');
  await b.advance(16);
  assert.equal(b.result.timedOut, false);
  assert.ok(b.result.observationMs >= 760);
  assert.equal(b.pending, 0);
});
test('a paused transition left after reversal cannot count as an idle frame', async () => {
  const b = browser('panel', 2);
  b.click();
  b.panel.getAnimations = () => [{ transitionProperty: 'opacity', playState: 'paused' }];
  b.click('close');
  b.panel.dataset.motionOpen = 'false';
  b.panel.inert = b.panel.hidden = true;
  await b.advance(600);
  assert.equal(b.result, undefined);
  b.panel.getAnimations = () => [];
  await b.advance(32);
  assert.equal(b.result.timedOut, false);
  assert.equal(b.pending, 0);
});
test('panel reversal samples the committed exit after CSS and the preserved final frame', async () => {
  const b = browser('panel', 2, 768);
  b.click();
  await b.advance(64);
  b.click('close');
  b.panel.dataset.motionOpen = 'false';
  b.panel.inert = true;
  await b.advance(704);
  assert.equal(b.result, undefined, 'first idle frame still paints the panel');
  await b.advance(16);
  assert.equal(b.result, undefined, 'the final-frame callback can precede React commit');
  b.panel.hidden = true;
  await b.advance(16);
  assert.equal(b.result, undefined, 'confirm the committed state on the next frame');
  await b.advance(16);
  assert.equal(b.result.timedOut, false);
  assert.deepEqual(b.result.samples.slice(-3).map(row => row.hidden), [false, true, true]);
  assert.equal(b.pending, 0);
  assert.equal(b.listeners, 0);
});
test('a closed panel that never commits hidden fails at the observation deadline', async () => {
  const b = browser('panel', 1);
  b.click('close');
  b.panel.dataset.motionOpen = 'false';
  b.panel.inert = true;
  await b.advance(6000);
  assert.equal(b.result.timeoutPhase, 'observation');
  assert.equal(b.result.samples.at(-1).hidden, false);
  assert.equal(b.pending, 0);
  assert.equal(b.listeners, 0);
});
for(const kind of ['disclosure','panel']) {
  test(`${kind}: a5900ms real input gets at least480ms of observation`,async()=>{
    const b=browser(kind,1);await b.advance(5900);b.click();await b.advance(100);
    assert.equal(b.result,undefined,'input deadline cannot end the later observation');
    await b.advance(379);assert.equal(b.result,undefined);await b.advance(33);
    assert.equal(b.result.timedOut,false);assert.equal(b.result.clicks,1);assert.ok(b.result.observationMs>=480);
    assert.equal(b.listeners,0);assert.equal(b.pending,0);
  });
  test(`${kind}: all reversal clicks still share the original input bound`,async()=>{
    const b=browser(kind,2);await b.advance(5900);b.click();await b.advance(85);b.click(kind === 'panel' ? 'close' : 'open');await b.advance(480+32);
    assert.equal(b.result.timedOut,false);assert.equal(b.result.clicks,2);assert.ok(b.result.observationMs>=480);
    assert.equal(b.pending,0);
    const missing=browser(kind,2);await missing.advance(5900);missing.click();await missing.advance(100);
    assert.equal(missing.result.timeoutPhase,'input');assert.equal(missing.result.clicks,1);assert.equal(missing.listeners,0);assert.equal(missing.pending,0);
  });
  test(`${kind}: no input and stalled observation remain bounded and release their callbacks`,async()=>{
    const missing=browser(kind,1);await missing.advance(6000);
    assert.equal(missing.result.timeoutPhase,'input');assert.equal(missing.result.clicks,0);assert.equal(missing.pending,0);assert.equal(missing.listeners,0);
    const stalled=browser(kind,1);stalled.stopFrames();await stalled.advance(16);stalled.click();await stalled.advance(5999);
    assert.equal(stalled.result,undefined);await stalled.advance(1);
    assert.equal(stalled.result.timeoutPhase,'observation');assert.equal(stalled.result.clicks,1);assert.equal(stalled.pending,0);assert.equal(stalled.listeners,0);
  });
}
