import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

function installFixtureApi() {
  window.__capFixture = {
    manageCalls: 0,
    refreshCalls: 0,
  };
}

const fixture = `
import React, { useMemo, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { I18nContext } from './renderer/src/app/I18nContext.ts';
import { BotCapabilitiesButton } from './renderer/src/project-agent/BotCapabilitiesPopover.tsx';
import { PeerIcon } from './renderer/src/ui/icons/index.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/bot-capabilities.css';

const params = new URLSearchParams(location.search);
const view = params.get('view') || 'populated';
const theme = params.get('theme') || 'light';
const lang = params.get('lang') || 'zh-CN';
const i18n = createI18n(lang);

document.documentElement.lang = i18n.locale;
document.documentElement.dataset.theme = theme;
document.documentElement.dataset.vibrancy = 'true';
// Explicitly exercise the 40px overflow:hidden header scenario alongside real bot-list.css rules.
document.documentElement.style.setProperty('--shell-card-header-height', '40px');

function makeCapabilities(kind) {
  const refresh = async () => {
    window.__capFixture.refreshCalls += 1;
  };
  const noop = async () => {};
  if (kind === 'empty') {
    return {
      loading: false,
      saving: false,
      error: '',
      skills: [],
      mcps: [],
      builtins: [],
      mountedSkillCount: 0,
      mountedMcpCount: 0,
      mountedMcpToolCount: 0,
      mountedTotalCount: 0,
      hasOverrides: false,
      refresh,
      toggleSkill: noop,
      toggleMcp: noop,
      resetOverrides: noop,
    };
  }
  return {
    loading: false,
    saving: false,
    error: '',
    skills: [
      { skillId: 'code-review', name: '代码审阅与架构检查', description: '', scope: 'global', defaultEnabled: true, effectiveEnabled: true, overridden: false },
      { skillId: 'paper-search', name: '文献检索与摘要整理', description: '', scope: 'global', defaultEnabled: true, effectiveEnabled: true, overridden: false },
      { skillId: 'release-check', name: '发布前检查清单与变更归档', description: '', scope: 'workspace', defaultEnabled: true, effectiveEnabled: true, overridden: true },
    ],
    mcps: [
      { id: 'github', name: 'GitHub', description: '', transport: 'stdio', toolsCount: 4, visibleToolsCount: 4, tools: [], healthStatus: 'ready', trusted: true, defaultEnabled: true, effectiveEnabled: true, overridden: false },
      { id: 'filesystem', name: '本地工作区文件', description: '', transport: 'stdio', toolsCount: 3, visibleToolsCount: 3, tools: [], healthStatus: 'ready', trusted: true, defaultEnabled: true, effectiveEnabled: true, overridden: false },
      { id: 'lab-bridge', name: '实验环境桥接', description: '', transport: 'streamable_http', toolsCount: 1, visibleToolsCount: 1, tools: [], healthStatus: 'failed', trusted: true, defaultEnabled: true, effectiveEnabled: true, overridden: false },
    ],
    builtins: [],
    mountedSkillCount: 3,
    mountedMcpCount: 2,
    mountedMcpToolCount: 7,
    mountedTotalCount: 5,
    hasOverrides: true,
    refresh,
    toggleSkill: noop,
    toggleMcp: noop,
    resetOverrides: noop,
  };
}

function Harness() {
  const isInherited = view === 'inherited';
  const capabilities = useMemo(() => makeCapabilities(view === 'empty' ? 'empty' : 'populated'), []);
  const [drawerOpened, setDrawerOpened] = useState(false);

  return (
    <div
      className="bot-shell"
      style={{
        height: '100vh',
        width: '100vw',
        padding: 12,
        boxSizing: 'border-box',
        background: 'var(--chrome-canvas)',
        display: 'flex',
        gap: 10,
      }}
    >
      <section
        className="bot-main"
        style={{
          flex: 1,
          minWidth: 0,
          display: 'flex',
          flexDirection: 'column',
          borderRadius: 'var(--ui-radius-panel)',
        }}
      >
        <header className={\`bot-main-head\${isInherited ? ' is-task' : ''}\`}>
          {isInherited ? (
            <nav className="bot-main-crumbs" aria-label="当前位置" style={{ display: 'flex', alignItems: 'center', gap: 6, flex: 1, minWidth: 0 }}>
              <span style={{ fontSize: 13, fontWeight: 600, color: 'var(--graphite-base)' }}>Peer</span>
              <PeerIcon name="chevronRight" size={14} />
              <span style={{ fontSize: 13, color: 'var(--graphite-soft)' }}>回归验证子任务</span>
            </nav>
          ) : (
            <div className="bot-main-identification">
              <div className="bot-main-identity" style={{ gap: 8 }}>
                <span style={{ width: 22, height: 22, borderRadius: 'var(--ui-radius-circle)', background: 'var(--control-fill)', display: 'inline-flex', alignItems: 'center', justifyContent: 'center' }}>
                  <PeerIcon name="agentFacet" size={13} />
                </span>
                <span className="bot-main-title" style={{ fontSize: 13.5, fontWeight: 600, color: 'var(--graphite-base)' }}>Peer</span>
              </div>
            </div>
          )}
          <BotCapabilitiesButton
            mode={isInherited ? 'inherited' : 'bot'}
            botName="Peer"
            capabilities={capabilities}
            i18n={i18n}
            onOpenDrawerCapabilities={() => {
              window.__capFixture.manageCalls += 1;
              setDrawerOpened(true);
            }}
            onAdjustOnBot={() => {
              window.__capFixture.manageCalls += 1;
              setDrawerOpened(true);
            }}
          />
          <button type="button" className="bot-profile is-icon" aria-label="工作区">
            <PeerIcon name="panelRight" size={16} />
          </button>
        </header>
        <div
          style={{
            flex: 1,
            padding: '28px 36px',
            display: 'flex',
            flexDirection: 'column',
            gap: 12,
            color: 'var(--graphite-soft)',
            fontSize: 13,
          }}
        >
          <p style={{ margin: 0, color: 'var(--graphite-base)', fontWeight: 550 }}>
            {view === 'empty'
              ? '空能力挂载场景 · 40px overflow:hidden 顶栏'
              : isInherited
                ? '任务子会话继承能力场景 · 40px overflow:hidden + container:task-header'
                : '主对话可用能力场景 · 40px overflow:hidden 顶栏'}
          </p>
          <p style={{ margin: 0 }}>
            点击顶栏立方体图标后，能力浮层通过 Overlay Portal 渲染至 document.body，应完整展示在 40px 顶栏下方且不被裁切。
          </p>
          {drawerOpened ? (
            <p data-testid="drawer-opened" style={{ margin: 0, color: 'var(--graphite-base)' }}>
              已跳转机器人设置：大脑与能力
            </p>
          ) : null}
        </div>
      </section>
    </div>
  );
}

createRoot(document.getElementById('root')).render(
  <I18nContext.Provider value={i18n}>
    <Harness />
  </I18nContext.Provider>,
);
`;

test(
  'BotCapabilitiesPopover escapes 40px overflow:hidden header via Overlay portal in Paper and Obsidian',
  { timeout: 120_000 },
  async (t) => {
    const shotDir = process.env.PEER_CAP_POPOVER_SHOT_DIR || '';
    const reportPath = process.env.PEER_CAP_POPOVER_REPORT || '';
    const { app, page, open } = await openCraftFixture(t, fixture, installFixtureApi, {
      width: 960,
      height: 560,
    });

    const pageErrors = [];
    const consoleErrors = [];
    page.on('pageerror', (err) => pageErrors.push(String(err)));
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text());
    });

    const windowState = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return {
        windowVisible: Boolean(win?.isVisible()),
        windowFocused: Boolean(win?.isFocused()),
      };
    });
    assert.equal(windowState.windowVisible, false, 'Electron window must stay hidden');
    assert.equal(windowState.windowFocused, false, 'Electron window must stay unfocused');

    async function measureScenario(themeKey, themeAttr, viewName, screenshotName) {
      await open(viewName, themeAttr, 'zh-CN');
      await page.evaluate(() => document.fonts.ready);

      const trigger = page.locator('.bot-cap-trigger');
      await trigger.waitFor({ state: 'visible' });
      await trigger.click();

      const popover = page.locator('.bot-cap-popover');
      await popover.waitFor({ state: 'visible' });

      const metrics = await page.evaluate(() => {
        const header = document.querySelector('.bot-main-head');
        const main = document.querySelector('.bot-main');
        const triggerEl = document.querySelector('.bot-cap-trigger');
        const popoverEl = document.querySelector('.bot-cap-popover');
        const headerRect = header.getBoundingClientRect();
        const triggerRect = triggerEl.getBoundingClientRect();
        const popoverRect = popoverEl.getBoundingClientRect();
        const headerStyle = getComputedStyle(header);
        const mainStyle = getComputedStyle(main);
        const popoverStyle = getComputedStyle(popoverEl);
        return {
          viewport: { width: window.innerWidth, height: window.innerHeight },
          headerRect: {
            top: Math.round(headerRect.top),
            bottom: Math.round(headerRect.bottom),
            height: Math.round(headerRect.height),
          },
          headerOverflow: headerStyle.overflow,
          mainOverflow: mainStyle.overflow,
          triggerRect: {
            left: Math.round(triggerRect.left),
            right: Math.round(triggerRect.right),
            top: Math.round(triggerRect.top),
            bottom: Math.round(triggerRect.bottom),
          },
          popoverRect: {
            left: Math.round(popoverRect.left),
            right: Math.round(popoverRect.right),
            top: Math.round(popoverRect.top),
            bottom: Math.round(popoverRect.bottom),
            width: Math.round(popoverRect.width),
            height: Math.round(popoverRect.height),
          },
          headerContainsPopover: header.contains(popoverEl),
          bodyContainsPopover: document.body.contains(popoverEl),
          popoverPosition: popoverStyle.position,
          popoverBackground: popoverStyle.backgroundColor,
          popoverText: popoverEl.textContent?.trim() ?? '',
          triggerExpanded: triggerEl.getAttribute('aria-expanded'),
          refreshCalls: window.__capFixture.refreshCalls,
        };
      });

      assert.equal(metrics.headerRect.height, 40, `${themeKey}/${viewName}: header height must be 40px`);
      assert.equal(metrics.headerOverflow, 'hidden', `${themeKey}/${viewName}: header overflow must be hidden`);
      assert.equal(metrics.mainOverflow, 'hidden', `${themeKey}/${viewName}: .bot-main overflow must be hidden`);
      assert.equal(metrics.headerContainsPopover, false, `${themeKey}/${viewName}: popover must portal outside header`);
      assert.equal(metrics.bodyContainsPopover, true, `${themeKey}/${viewName}: popover must mount under document.body`);
      assert.equal(metrics.triggerExpanded, 'true');
      assert.ok(metrics.popoverRect.width >= 260, `${themeKey}/${viewName}: width ${metrics.popoverRect.width} < 260`);
      assert.ok(metrics.popoverRect.height >= 120, `${themeKey}/${viewName}: height ${metrics.popoverRect.height} < 120`);
      assert.ok(
        metrics.popoverRect.top >= metrics.headerRect.bottom,
        `${themeKey}/${viewName}: popover top ${metrics.popoverRect.top} < header bottom ${metrics.headerRect.bottom}`,
      );
      assert.ok(
        metrics.popoverRect.bottom > metrics.headerRect.bottom + 100,
        `${themeKey}/${viewName}: popover bottom ${metrics.popoverRect.bottom} <= header bottom + 100`,
      );
      assert.ok(
        metrics.popoverRect.right <= metrics.viewport.width && metrics.popoverRect.left >= 0,
        `${themeKey}/${viewName}: popover horizontally out of viewport`,
      );

      let screenshotFile = null;
      if (shotDir && screenshotName) {
        await mkdir(shotDir, { recursive: true });
        screenshotFile = path.join(shotDir, screenshotName);
        await page.screenshot({ path: screenshotFile, animations: 'disabled' });
      }

      // Toggle closed via second click on trigger button.
      await trigger.click();
      await popover.waitFor({ state: 'detached' });
      const expandedAfterToggle = await trigger.getAttribute('aria-expanded');
      assert.equal(expandedAfterToggle, 'false', `${themeKey}/${viewName}: second click must close popover cleanly`);

      // Verify Escape restores focus to trigger button.
      await trigger.click();
      await popover.waitFor({ state: 'visible' });
      await page.keyboard.press('Escape');
      await popover.waitFor({ state: 'detached' });
      const focusedAfterEscape = await page.evaluate(() =>
        document.activeElement?.classList.contains('bot-cap-trigger') ?? false,
      );
      assert.equal(focusedAfterEscape, true, `${themeKey}/${viewName}: Escape must restore focus to trigger`);

      // Verify manage footer action closes popover and fires callback.
      await trigger.click();
      await popover.waitFor({ state: 'visible' });
      await page.locator('.bot-cap-foot-btn').click();
      await popover.waitFor({ state: 'detached' });
      const manageCalls = await page.evaluate(() => window.__capFixture.manageCalls);
      assert.equal(manageCalls, 1, `${themeKey}/${viewName}: footer button must fire manage callback`);

      return {
        theme: themeKey,
        view: viewName,
        screenshotFile,
        ...metrics,
        closedOnSecondClick: expandedAfterToggle === 'false',
        focusRestoredOnEscape: focusedAfterEscape,
        manageCallbackCount: manageCalls,
      };
    }

    const scenarios = [];
    scenarios.push(await measureScenario('obsidian', 'dark', 'populated', 'item-340-cap-popover-obsidian.png'));
    scenarios.push(await measureScenario('obsidian', 'dark', 'empty', null));
    scenarios.push(await measureScenario('obsidian', 'dark', 'inherited', null));
    scenarios.push(await measureScenario('paper', 'light', 'populated', 'item-340-cap-popover-paper.png'));
    scenarios.push(await measureScenario('paper', 'light', 'empty', null));
    scenarios.push(await measureScenario('paper', 'light', 'inherited', null));

    const finalWindowState = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return {
        windowVisible: Boolean(win?.isVisible()),
        windowFocused: Boolean(win?.isFocused()),
      };
    });
    assert.equal(finalWindowState.windowVisible, false, 'Electron window must stay hidden through entire run');
    assert.equal(finalWindowState.windowFocused, false, 'Electron window must stay unfocused through entire run');
    assert.deepEqual(pageErrors, [], `unexpected pageErrors: ${pageErrors.join('; ')}`);
    assert.deepEqual(consoleErrors, [], `unexpected consoleErrors: ${consoleErrors.join('; ')}`);

    if (reportPath) {
      await mkdir(path.dirname(reportPath), { recursive: true });
      await writeFile(reportPath, JSON.stringify({
        item: 340,
        verifiedAt: new Date().toISOString(),
        windowVisible: finalWindowState.windowVisible,
        windowFocused: finalWindowState.windowFocused,
        pageErrors,
        consoleErrors,
        scenarios,
      }, null, 2));
    }
  },
);
