// Hidden, unfocused Electron capture of the real worktree/baseline popover.
// Session rows are fixture-shaped so both themes can be framed without a live model dispatch.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdirSync, writeFileSync } from 'node:fs';
import { openCraftFixture } from './craft-electron-fixture.mjs';

process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
process.env.PEER_ELECTRON_TEST_WINDOW = 'hidden';

const output = '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/screenshots-item229';
mkdirSync(output, { recursive: true });

const fixture = `
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BotBranchPill } from './renderer/src/project-agent/conversation/BotBranchPill.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-conversation.css';

const theme = new URLSearchParams(location.search).get('theme');
if (theme && theme !== 'light') document.documentElement.dataset.theme = theme;
document.documentElement.lang = 'zh-CN';
document.body.style.margin = '0';
document.body.style.background = 'var(--chrome-canvas)';
const i18n = createI18n('zh-CN');
function Fixture() {
  return <div style={{ position: 'fixed', left: 36, right: 36, bottom: 24 }}>
    <div className="bot-composer-bar" style={{ display: 'flex', alignItems: 'center', minHeight: 36 }}>
      <BotBranchPill workspaceId="bot" i18n={i18n} onOpenTask={id => { window.craftOpened = id; }} />
    </div>
  </div>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

function installFixtureApi() {
  const active = new URLSearchParams(location.search).get('view') === 'active';
  const repo = (repoKey, name, defaultRef) => ({
    repoKey, name, branch: 'main', detached: false, unborn: false, headShort: 'abc12345',
    upstream: defaultRef, defaultRef, compareRef: defaultRef, ahead: 0, behind: 0,
    changedCount: 0, stagedCount: 0, unstagedCount: 0, untrackedCount: 0, clean: true,
  });
  window.craftCalls = [];
  window.peerAgent = {
    onProjectAgentChanged: () => () => {},
    projectAgentGitOverview: async () => ({
      ok: true, mode: 'multi',
      repos: [
        repo('Peer-Agent', 'Peer-Agent', 'origin/PeerAgent/dev/0.1.0'),
        repo('Peer-Knowledge', 'Peer-Knowledge', 'origin/main'),
      ],
      defaultBases: { 'Peer-Agent': 'origin/PeerAgent/dev/0.1.0', 'Peer-Knowledge': 'origin/main' },
    }),
    projectAgentListSessions: async () => ({
      ok: true,
      sessions: active ? [{
        sessionId: 'task-1', status: 'running',
        report: { changedFiles: ['a', 'b', 'c', 'd', 'e', 'f'].map(path => ({ path })) },
        deliveryBinding: {
          effectiveIsolation: 'worktree', worktreePath: '/managed/task-1', repoRoot: '/repo/Peer-Agent',
          repoKey: 'Peer-Agent', taskBranch: 'feat/plan-b', baseRef: 'origin/PeerAgent/dev/0.1.0',
        },
      }] : [],
    }),
    projectAgentGitBranches: async payload => ({
      ok: true, current: 'main',
      defaultRef: payload.repoKey === 'Peer-Knowledge' ? 'origin/main' : 'origin/PeerAgent/dev/0.1.0',
      localBranches: ['0.0.15', 'PeerAgent/adr145-old'],
      remoteBranches: ['origin/main', 'origin/PeerAgent/dev/0.1.0', 'origin/PeerAgent/rc-1-train'],
      candidates: [
        { name: 'origin/PeerAgent/dev/0.1.0', kind: 'remote', committerDate: 30 },
        { name: 'origin/main', kind: 'remote', committerDate: 10 },
        { name: 'origin/PeerAgent/rc-1-train', kind: 'remote', committerDate: 20 },
        { name: '0.0.15', kind: 'local', committerDate: 40 },
        { name: 'PeerAgent/adr145-old', kind: 'local', committerDate: 5 },
      ],
    }),
    projectAgentGitSwitchBranch: async input => { window.craftCalls.push(['switch', input]); return { ok: false, code: 'git_unavailable' }; },
    projectAgentGitCreateBranch: async input => { window.craftCalls.push(['create', input]); return { ok: false, code: 'git_unavailable' }; },
    projectAgentGitSetDefaultBase: async input => { window.craftCalls.push(['base', input]); return { ok: true, baseRef: input.baseRef }; },
  };
}

function pad(rect, margin, bounds) {
  const x = Math.max(0, Math.floor(rect.x - margin));
  const y = Math.max(0, Math.floor(rect.y - margin));
  const right = Math.min(bounds.width, Math.ceil(rect.x + rect.width + margin));
  const bottom = Math.min(bounds.height, Math.ceil(rect.y + rect.height + margin));
  return { x, y, width: right - x, height: bottom - y };
}

const cleanup = [];
const evidence = [];
const harness = { after(action) { cleanup.push(action); } };
try {
  const { app, page, open } = await openCraftFixture(harness, fixture, installFixtureApi, { width: 780, height: 760 });
  page.on('pageerror', error => { throw error; });
  const shots = [
    ['01-worktree-popover-active-paper.png', 'active', 'light'],
    ['02-worktree-popover-active-obsidian.png', 'active', 'dark'],
    ['03-worktree-popover-idle-picker-paper.png', 'idle', 'light'],
    ['04-worktree-popover-idle-picker-obsidian.png', 'idle', 'dark'],
  ];
  for (const [name, view, theme] of shots) {
    await open(view, theme, 'zh-CN');
    const trigger = page.locator('button.bot-branch-trigger');
    await trigger.waitFor();
    await page.getByText(view === 'active' ? '1 个工作树' : '2 个仓库', { exact: true }).waitFor();
    const triggerDefault = await trigger.evaluate(button => {
      const style = getComputedStyle(button);
      return {
        height: style.height, borderRadius: style.borderRadius, borderTopWidth: style.borderTopWidth,
        backgroundColor: style.backgroundColor, fontSize: style.fontSize, fontWeight: style.fontWeight,
        text: button.innerText, liveDot: Boolean(button.querySelector('.bot-branch-dot.is-live')),
        anyDot: Boolean(button.querySelector('.bot-branch-dot')),
      };
    });
    await trigger.click();
    await page.getByRole('dialog', { name: '工作树与基线' }).waitFor();
    await page.locator('.bot-baseline-row').first().click();
    const search = page.locator('.bot-baseline-search');
    await search.waitFor();
    await search.focus();
    await page.mouse.move(8, 8);
    await page.evaluate(async () => {
      await document.fonts.ready;
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
    const measured = await page.evaluate(mode => {
      const popover = document.querySelector('.bot-branch-popover');
      const button = document.querySelector('button.bot-branch-trigger');
      const field = document.querySelector('.bot-baseline-search');
      const buttonStyle = getComputedStyle(button);
      const fieldStyle = getComputedStyle(field);
      const popoverStyle = getComputedStyle(popover);
      const text = popover.innerText;
      const shadowLayers = fieldStyle.boxShadow === 'none' ? [] : fieldStyle.boxShadow.split(/,(?![^(]*\))/);
      return {
        text,
        calls: window.craftCalls,
        theme: document.documentElement.dataset.theme ?? 'light',
        trigger: {
          height: buttonStyle.height,
          borderRadius: buttonStyle.borderRadius,
          borderTopWidth: buttonStyle.borderTopWidth,
          backgroundColor: buttonStyle.backgroundColor,
          fontSize: buttonStyle.fontSize,
          fontWeight: buttonStyle.fontWeight,
        },
        search: {
          outlineStyle: fieldStyle.outlineStyle,
          outlineWidth: fieldStyle.outlineWidth,
          outlineColor: fieldStyle.outlineColor,
          borderTopWidth: fieldStyle.borderTopWidth,
          boxShadow: fieldStyle.boxShadow,
          shadowLayers: shadowLayers.length,
        },
        popover: {
          borderRadius: popoverStyle.borderRadius,
          backgroundColor: popoverStyle.backgroundColor,
          boxShadow: popoverStyle.boxShadow,
        },
        focusColor: getComputedStyle(document.documentElement).getPropertyValue('--ui-focus-color').trim(),
        changeLine: (() => {
          const side = document.querySelector('.bot-worktree-side');
          const label = side?.querySelector('span');
          const icon = side?.querySelector('svg');
          if (!side || !label || !icon) return null;
          const labelBox = label.getBoundingClientRect();
          const iconBox = icon.getBoundingClientRect();
          const sideStyle = getComputedStyle(side);
          const centerDelta = Math.abs((labelBox.top + labelBox.height / 2) - (iconBox.top + iconBox.height / 2));
          const textLines = label.getClientRects().length;
          return {
            text: label.textContent,
            textLines,
            whiteSpace: sideStyle.whiteSpace,
            display: sideStyle.display,
            flexShrink: sideStyle.flexShrink,
            labelHeight: labelBox.height,
            iconHeight: iconBox.height,
            centerDelta,
            singleLineSameHeight: textLines === 1 && centerDelta <= 1 && iconBox.left >= labelBox.right - 1 && iconBox.top < labelBox.bottom,
          };
        })(),
        rects: {
          popover: popover.getBoundingClientRect().toJSON(),
          trigger: button.getBoundingClientRect().toJSON(),
        },
        viewport: { width: innerWidth, height: innerHeight, dpr: devicePixelRatio },
        mode,
      };
    }, view);
    assert.equal(measured.theme, theme === 'dark' ? 'dark' : 'light');
    assert.doesNotMatch(measured.text, /新分支名|新建并切换|本地分支/);
    assert.match(measured.text, /正在运行的工作树/);
    assert.match(measured.text, /默认起点基线/);
    assert.match(measured.text, /不改动主工作区当前分支/);
    assert.match(measured.text, /平台托管隔离/);
    assert.doesNotMatch(measured.text, /ADR 144/);
    assert.equal(measured.calls.length, 0);
    assert.equal(triggerDefault.height, '28px');
    assert.equal(triggerDefault.borderRadius, '8px');
    assert.equal(triggerDefault.borderTopWidth, '0px');
    assert.equal(triggerDefault.backgroundColor, 'rgba(0, 0, 0, 0)');
    assert.equal(triggerDefault.fontSize, '12px');
    assert.equal(triggerDefault.fontWeight, '500');
    assert.equal(measured.trigger.height, '28px');
    assert.equal(measured.trigger.borderTopWidth, '0px');
    assert.equal(measured.search.outlineStyle, 'none');
    assert.equal(measured.search.borderTopWidth, '0px');
    assert.equal(measured.search.shadowLayers, 1);
    assert.doesNotMatch(measured.search.boxShadow, /0,\s*120,\s*212|0,\s*122,\s*255|#0078d4|Highlight/i);
    assert.equal(measured.popover.borderRadius, '16px');
    if (view === 'active') {
      assert.match(triggerDefault.text, /1 个工作树/);
      assert.equal(triggerDefault.liveDot, true);
      assert.match(measured.text, /6 处改动/);
      assert.equal(measured.changeLine?.text, '6 处改动');
      assert.equal(measured.changeLine?.singleLineSameHeight, true);
      assert.equal(measured.changeLine?.textLines, 1);
      assert.ok(measured.changeLine.centerDelta <= 1);
      assert.match(measured.text, /1 个托管隔离/);
    } else {
      assert.match(triggerDefault.text, /2 个仓库/);
      assert.equal(triggerDefault.anyDot, false);
      assert.match(measured.text, /当前无活跃/);
      assert.match(measured.text, /当前无代码改动任务/);
    }
    assert.doesNotMatch(measured.text, /0\.0\.15|adr145/);
    const win = await app.browserWindow(page);
    const visibility = await win.evaluate(window => ({ visible: window.isVisible(), focused: window.isFocused() }));
    assert.equal(visibility.visible, false);
    assert.equal(visibility.focused, false);
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Emulation.setDeviceMetricsOverride', { width: 780, height: 760, deviceScaleFactor: 2, mobile: false });
    const clip = pad({
      x: Math.min(measured.rects.popover.x, measured.rects.trigger.x),
      y: Math.min(measured.rects.popover.y, measured.rects.trigger.y),
      width: Math.max(measured.rects.popover.x + measured.rects.popover.width, measured.rects.trigger.x + measured.rects.trigger.width)
        - Math.min(measured.rects.popover.x, measured.rects.trigger.x),
      height: Math.max(measured.rects.popover.y + measured.rects.popover.height, measured.rects.trigger.y + measured.rects.trigger.height)
        - Math.min(measured.rects.popover.y, measured.rects.trigger.y),
    }, 18, { width: 780, height: 760 });
    const { data } = await cdp.send('Page.captureScreenshot', {
      format: 'png', fromSurface: true, captureBeyondViewport: true, clip: { ...clip, scale: 1 },
    });
    const png = Buffer.from(data, 'base64');
    assert.equal(png.readUInt32BE(16), clip.width * 2);
    assert.equal(png.readUInt32BE(20), clip.height * 2);
    const file = `${output}/${name}`;
    writeFileSync(file, png);
    evidence.push({ name, file, sha256: createHash('sha256').update(png).digest('hex'), clip, triggerDefault, ...measured, visibility });
    await cdp.detach();
  }
  const lines = [
    '# Item #229 工作树与基线弹窗视觉证据',
    '',
    '采集方式：隔离 userData 的真实 Electron 窗口，`show: false` 且未聚焦。渲染的是产品组件 `BotBranchPill` 与生产样式（`styles.css`、`bot-conversation.css`、`bot-branch-pill.css`）。工作树与仓库数据由夹具注入，用来框定有活跃工作树和空闲两种状态；产品代码本身不写死这些行。刷新按钮只重读本地投影，不执行 `git fetch` 或 `git checkout`。',
    '',
    '## 门禁断言',
    '',
  ];
  for (const row of evidence) {
    const changeLine = row.changeLine
      ? `6 处改动与箭头单行同高: \`${row.changeLine.singleLineSameHeight}\`（textLines \`${row.changeLine.textLines}\`，centerDelta \`${row.changeLine.centerDelta}\`，label \`${row.changeLine.labelHeight}px\`，icon \`${row.changeLine.iconHeight}px\`，white-space \`${row.changeLine.whiteSpace}\`）`
      : '6 处改动与箭头单行同高: 本帧无活跃工作树行';
    lines.push(`### ${row.name}`, '', `- SHA-256: \`${row.sha256}\``, `- 主题: \`${row.theme}\`，窗口可见: \`${row.visibility.visible}\`，窗口聚焦: \`${row.visibility.focused}\``, `- 触发器默认文案: \`${row.triggerDefault.text.replaceAll('\n', ' ')}\``, `- 触发器默认计算样式: height \`${row.triggerDefault.height}\`，radius \`${row.triggerDefault.borderRadius}\`，border \`${row.triggerDefault.borderTopWidth}\`，background \`${row.triggerDefault.backgroundColor}\`，font \`${row.triggerDefault.fontSize}\` / \`${row.triggerDefault.fontWeight}\``, `- 展开后触发器: height \`${row.trigger.height}\`，border \`${row.trigger.borderTopWidth}\`，background \`${row.trigger.backgroundColor}\``, `- 搜索框计算样式: outline \`${row.search.outlineStyle}\` \`${row.search.outlineWidth}\`，border \`${row.search.borderTopWidth}\`，shadow layers \`${row.search.shadowLayers}\`，box-shadow \`${row.search.boxShadow}\``, `- 焦点色 token: \`${row.focusColor}\``, `- 弹窗 radius \`${row.popover.borderRadius}\`，background \`${row.popover.backgroundColor}\`，shadow \`${row.popover.boxShadow}\``, `- ${changeLine}`, `- 弹窗全文不含 ADR 144: \`${!row.text.includes('ADR 144')}\``, `- 截图像素: ${row.clip.width * 2}×${row.clip.height * 2}`, `- checkout/create 调用: ${row.calls.length}`, '');
  }
  writeFileSync(`${output}/evidence.md`, `${lines.join('\n')}\n`);
  console.log(evidence.map(row => `${row.name} ${row.sha256}`).join('\n'));
} finally {
  for (const action of cleanup.reverse()) await action();
}
