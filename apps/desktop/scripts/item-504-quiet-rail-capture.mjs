import test from 'node:test';
import assert from 'node:assert/strict';
import { openCraftFixture } from './craft-electron-fixture.mjs';
process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
const fixture = `
import {clientApi} from './renderer/src/clientApi.ts'
import {createRoot} from 'react-dom/client'
import {createI18n} from '@peer-agent/i18n'
import {generateAvatar} from '@peer-agent/protocol'
import {BotMessageList} from './renderer/src/project-agent/conversation/BotMessageList.tsx'
import {BotWorkPanel} from './renderer/src/project-agent/conversation/BotWorkPanel.tsx'
import {normalizeBotMessage} from './renderer/src/project-agent/state/botConversationState.ts'
import {MarkdownMessage} from './renderer/src/chat/components/markdown/MarkdownMessage.tsx'
import './renderer/src/styles.css'
import './renderer/src/project-agent/styles/bot-list.css'
import './renderer/src/project-agent/styles/bot-conversation.css'
const params=new URLSearchParams(location.search)
document.documentElement.dataset.theme=params.get('theme')||'light'
const settled=params.get('view')==='c'
const i18n=createI18n('zh-CN'), noop=()=>{}, workIndex={byId:new Map(),byAnchor:new Map(),available:true}
const at=n=>new Date(Date.parse('2026-12-15T11:00:00')+n*60000).toISOString()
const actor=(id,displayName)=>({id,displayName,kind:'bot'})
const peerBot=actor('tide','落潮'), codex=actor('codex','Codex'), peer=actor('peer','Peer Core')
const wait={waitId:'w',provider:actor('github','GitHub'),waitKind:'workflow_run',title:'GitHub Actions · Run 49441374869',createdAt:at(14),deadlineAt:at(60),status:settled?'fired':'armed',externalUrl:'https://github.com/ly-ccx/Peer-Agent/actions/runs/49441374869',summary:settled?'全部检查通过':'等待四项检查完成'}
const mail={kind:'cross_bot_mail',direction:'inbound',peerBot,sender:peerBot,messageId:'m',subject:'【本机静载窗口协调】',preview:'请为签名打包预留本机静载窗口。',body:'[x](matter:504) <b>计划在 12:00 前进行签名包复验。请确认本机静载窗口。',correlationId:'rc55-042',deliveryState:'delivered'}
const turn={kind:'silent_turn',turnId:'t',summary:{triggerKind:'bot_bus_mail',durationMs:25000,commandCount:2,toolCount:3,stepsPreview:[{label:'git status --short',status:'ok'},{label:'pnpm ui:check',status:'completed'}]},traceRef:'turn/t'}
const matter={kind:'matter',matterId:'504',title:'#504 · 静默编排时间轨',status:'delivered',summary:'主会话时间轨和正文实体链接已接入。四项检查全部通过，等待终审。'}
const hand=(targetTitle,instructionPreview)=>({kind:'worker_handoff',targetTitle,instructionPreview,executor:codex})
const status=(executor,statusText)=>({kind:'worker_status',executor,statusText})
const delivery=(executor,summary)=>({kind:'worker_delivery',executor,summary})
const payloads=[mail,turn,hand('派发前端实现','接入主会话静默时间轨和正文深链'),status(codex,'已建立独立工作树，正在核对基线'),status(peer,'已核对跨端协议与排序规则'),delivery(codex,'完成静默轮分组与跨页去重'),hand('派发交互复核','核对亮暗主题与焦点归还'),status(peer,'审阅时间轨的键盘导航'),delivery(peer,'双主题对比度检查通过'),hand('派发回归测试','验证历史窗口与连续回复'),status(codex,'桌面端类型检查通过'),delivery(peer,'已提交合并请求，等待 GitHub Actions')]
if(settled)payloads.push({...wait,kind:'event_wait_settled',finalStatus:'fired',outcomeSummary:'全部检查通过'})
const items=payloads.map((payload,n)=>({id:'i'+n,payload,sortKey:{occurredAtMs:Date.parse(at(n+1)),sourceRank:20,sourceSeq:n,stableId:'i'+n},inspectTarget:n<2?payload:n===12?{kind:'event_wait',waitId:'w'}:{kind:'matter',matterId:'504'}}))
const details={silent_turn:turn,cross_bot_mail:mail,matter,event_wait:{...wait,kind:'event_wait'},work_session:{kind:'work_session',title:'交互复核',status:'completed',sessionId:'s',summary:'已完成'}}
Object.assign(clientApi,{onProjectAgentChanged:()=>noop,onProjectAgentActivity:()=>noop,projectBotReadQuietItemDetail:async({target})=>{
 if(window.failNext){const code=window.failNext;window.failNext=null;return {ok:false,code}}
 return {ok:true,detail:details[target.kind]}
},projectMatter:async()=>({ok:true,active:[],delivered:[],cancelled:[],needsYou:[]})})
const messages=[normalizeBotMessage({id:'u',kind:'user_input',role:'user',createdAt:at(0),content:'继续推进 #504，等 CI 结束再告诉我结果。'})]
if(settled)messages.push(normalizeBotMessage({id:'r',kind:'agent_reply',role:'assistant',createdAt:at(20),content:'[**事项 #504**](matter:504) 已完成，四项检查全部通过。可以查看[复核会话](session:s)、[落潮的来信](mail:m)和[守望记录](wait:w)。'}))
const rows=messages.map(message=>({type:'message',message}))
const common={workspaceId:'fixture',workIndex,i18n}
createRoot(document.getElementById('root')).render(<main style={{display:'flex',height:'100vh',color:'var(--graphite-base)'}}>
<BotWorkPanel {...common} messages={messages} obligationGrants={[]} onOpenMatter={noop} onOpenTask={noop} onRefreshWork={noop}>
<div className="bot-convo"><BotMessageList {...common} receiptScope={{}} rows={rows} ready avatar={generateAvatar('fixture')} label="peer-dev" avatarMood="idle" quietFeed={{items,activeWaits:settled?[]:[wait]}} locateMessage={async()=>false} onJump={noop} onRetry={noop} onLocateSession={noop}/></div></BotWorkPanel>
<div hidden id="fallback"><MarkdownMessage content="[test](mail:m) [bad](javascript:alert) [bad](sidecar://x) [bad](data:x) [bad](matter:../x) "/></div></main>)
`;
test('ADR 162 · real conversation rail and inspector', async (t) => {
  const { page, open, capture, app } = await openCraftFixture(t, fixture, () => {}, {
    width: 1300,
    height: 820,
    focusable: false,
    useContentSize: true,
  });
  assert.equal(
    await app.evaluate(({ BrowserWindow }) =>
      BrowserWindow.getAllWindows().some((w) => w.isVisible() || w.isFocused()),
    ),
    false,
  );
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const l = (s) => page.locator(s).first();
  async function inspect(selector, kind) {
    const row = l(selector);
    await row.click();
    await l('.quiet-detail[data-target="' + kind + '"] h3').waitFor();
    const detail = await l('.quiet-detail').innerText();
    assert.doesNotMatch(detail, /bot_bus_mail|workflow_run|\b(ok|completed|delivered)\b/);
    const expected = {
      silent_turn: '跨 Bot 协同来信',
      event_wait: 'GitHub Actions 工作流',
      cross_bot_mail: '已送达',
      matter: '已交付',
      work_session: '已完成',
    };
    assert.ok(detail.includes(expected[kind]), detail);
    assert.deepEqual(
      await l('.quiet-detail h3').evaluate((el) => {
        const style = getComputedStyle(el);
        return [style.fontSize, style.fontWeight];
      }),
      ['14px', '600'],
    );
    if (kind === 'silent_turn') {
      assert.equal(await page.locator('.quiet-step-list li svg').count(), 4);
      assert.equal(await page.locator('.quiet-step-list li').getByText('已完成').count(), 2);
      assert.ok(
        await l('.quiet-step-list code').evaluate((el) => {
          const style = getComputedStyle(el);
          return style.fontSize === '12px' && style.fontFamily.includes('Mono') && style.whiteSpace === 'nowrap';
        }),
      );
    }
    if (['event_wait', 'matter', 'work_session'].includes(kind)) {
      assert.ok(
        await l('.quiet-detail > button').evaluate((el) => {
          const style = getComputedStyle(el);
          return (
            style.padding === '6px 12px' &&
            style.backgroundColor !== 'rgba(0, 0, 0, 0)' &&
            style.borderTopWidth === '0px'
          );
        }),
      );
    }
    if (kind === 'cross_bot_mail') {
      assert.equal(await page.locator('.quiet-body *').count(), 0);
      assert.match(await l('.quiet-body').textContent(), /matter:504/);
    }
    await page.keyboard.press('Escape');
    await page.waitForFunction((s) => document.activeElement === document.querySelector(s), selector);
  }
  for (const theme of ['light', 'dark']) {
    for (const scene of ['a', 'b', 'c']) {
      await open(scene, theme);
      await l('.quiet-header').waitFor();
      assert.equal(await page.locator('#fallback button,#fallback a,#fallback [role=link]').count(), 0);
      assert.equal(await page.locator('#fallback .markdown-entity-text').count(), 5);
      await inspect('[data-quiet=cross_bot_mail]', 'cross_bot_mail');
      if (scene === 'a') {
        await page.evaluate(() => (window.failNext = 'NOT_FOUND'));
        await l('[data-quiet=cross_bot_mail]').click();
        await page.getByText('该记录不存在或已归档').waitFor();
        await page.keyboard.press('Escape');
        await page.evaluate(() => (window.failNext = 'IPC_ERROR'));
        await l('[data-quiet=cross_bot_mail]').click();
        await l('.quiet-detail p button').click();
        await l('.quiet-body').waitFor();
        await page.keyboard.press('Escape');
        await l('.quiet-turn').click();
        await l('.quiet-header').click();
        await l('.quiet-header').focus();
        await page.keyboard.press('ArrowDown');
        assert.ok(await l('.quiet-track button').evaluate((el) => document.activeElement === el));
        await page.keyboard.press('ArrowUp');
        assert.ok(await l('.quiet-header').evaluate((el) => document.activeElement === el));
        await inspect('.quiet-steps', 'silent_turn');
        await inspect('.quiet-live', 'event_wait');
        await l('.quiet-steps').click();
        await l('.quiet-detail ol').waitFor();
      } else if (scene === 'c') {
        const bold = l('[data-entity-kind=matter] strong');
        assert.equal(await bold.innerText(), '事项 #504');
        assert.equal(
          await bold.evaluate((el) => getComputedStyle(el).color),
          theme === 'light' ? 'rgb(29, 78, 216)' : 'rgb(122, 179, 255)',
        );
        for (const [entity, kind] of Object.entries({
          mail: 'cross_bot_mail',
          session: 'work_session',
          wait: 'event_wait',
          matter: 'matter',
        }))
          await inspect('[data-entity-kind=' + entity + ']', kind);
        await l('[data-entity-kind=matter]').click();
        await l('.quiet-detail h3').waitFor();
      }
      await page.mouse.click(4, 4);
      await page.mouse.move(1, 1);
      await page.waitForTimeout(400);
      const name =
        'wave2-' +
        { a: 'a-expanded', b: 'b-collapsed', c: 'c-settled-links' }[scene] +
        '-' +
        (theme === 'light' ? 'paper' : 'obsidian');
      assert.deepEqual(errors, []);
      const plane = 'svg[width="14"] path[d="M14.2 1.8 6.8 9.2"]';
      if (scene !== 'c') {
        assert.equal(await l('.quiet-time').innerText(), '截至 12:00');
        assert.equal(await page.locator('.quiet-icons ' + plane).count(), 1);
      }
      if (scene === 'a') assert.equal(await page.locator('[data-quiet=worker_handoff] ' + plane).count(), 3);
      await capture(name + '.png');
      const checks = await page.evaluate(() => {
        const all = (s) => Array.from(document.querySelectorAll(s));
        const rows = all('.quiet-row');
        const ctx = document.createElement('canvas').getContext('2d');
        const rgb = (s) => {
          ctx.fillStyle = s;
          ctx.fillRect(0, 0, 1, 1);
          return [...ctx.getImageData(0, 0, 1, 1).data].slice(0, 3);
        };
        const lum = (arr) =>
          arr.reduce(
            (a, n, i) =>
              a + [0.2126, 0.7152, 0.0722][i] * (n <= 10 ? n / 3294.6 : ((n / 255 + 0.055) / 1.055) ** 2.4),
            0,
          );
        const contrast = (el) => {
          let p = el;
          while (p && getComputedStyle(p).backgroundColor === 'rgba(0, 0, 0, 0)') p = p.parentElement;
          const a = lum(rgb(getComputedStyle(el).color)),
            b = lum(rgb(getComputedStyle(p).backgroundColor));
          return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
        };
        return {
          link: all('.markdown-entity-link').map((el) => [getComputedStyle(el).color, contrast(el)]),
          contrast: Math.min(
            ...all('.quiet-row,.quiet-note,.quiet-time,.markdown-entity-link,.quiet-title').map(contrast),
          ),
          borderless: rows.every(
            (r) => getComputedStyle(r).borderTopWidth === '0px' && getComputedStyle(r).borderLeftWidth === '0px',
          ),
          overflow: Math.max(...rows.map((r) => r.scrollWidth - r.clientWidth)),
          chevrons: rows.every(
            (r) => r.lastElementChild.getBoundingClientRect().right <= r.getBoundingClientRect().right + 1,
          ),
          static: all('.quiet-dot,.quiet-stack *').every((r) => getComputedStyle(r).animationName === 'none'),
          honest:
            !document.body.innerText.includes('0ms') && !document.querySelector('.quiet-stack [class*=cursor]'),
          wait: all('.quiet-live').length,
          pinned: all('.quiet-live').every(
            (r) => !r.closest('.quiet-track') && r.parentElement.previousElementSibling.matches('.quiet-header'),
          ),
          dot: all('.quiet-live .quiet-dot').map((r) => getComputedStyle(r).width),
          trackEvents: all('.quiet-track [data-quiet]').length,
          rail: all('.quiet-track').map((r) => getComputedStyle(r).borderLeftWidth),
          icons: document.querySelector('.quiet-icons').childElementCount,
          count: document.querySelector('.quiet-header').innerText,
        };
      });
      console.log(name, checks);
      assert.ok(
        checks.contrast >= 4.5 &&
          checks.borderless &&
          checks.overflow <= 1 &&
          checks.chevrons &&
          checks.static &&
          checks.honest,
      );
      assert.equal(checks.wait, scene === 'c' ? 0 : 1);
      assert.deepEqual(checks.rail, scene === 'a' ? ['1px'] : []);
      assert.deepEqual(checks.dot, scene === 'c' ? [] : ['6px']);
      assert.equal(checks.trackEvents, scene === 'a' ? 10 : 0);
      if (scene === 'b') assert.equal(checks.pinned, true);
      assert.equal(checks.icons, 3);
      assert.ok(checks.count.includes(scene === 'c' ? '11 条更新' : '10 条更新'));
      for (const selector of scene === 'c' ? ['.quiet-row', '.markdown-entity-link'] : ['.quiet-row']) {
        await l(selector).focus();
        await page.keyboard.press('Tab');
        await page.keyboard.press('Shift+Tab');
        const color = await l(selector).evaluate((el) =>
          el === document.activeElement &&
          el.matches(':focus-visible') &&
          getComputedStyle(el).outlineStyle !== 'none'
            ? getComputedStyle(el).outlineColor
            : null,
        );
        console.log(selector, color);
        assert.ok(color);
        const channels = color.match(/\d+/g).slice(0, 3).map(Number);
        assert.ok(Math.max(...channels) - Math.min(...channels) <= 5);
      }
    }
  }
});
