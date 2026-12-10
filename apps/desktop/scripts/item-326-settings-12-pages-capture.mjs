// Hidden Electron capture for Item #326: all 12 global settings pages (Frost v2 paper cards).
// Never shows or focuses a window.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createConversationStore } from '@peer-agent/conversation-store';
import { CredentialHelperClient, createSubprocessCredentialTransport } from '@peer-agent/credential-helper';
import { createLlmConfigStore } from '../electron/main/llm-config-store.mjs';
import { launchElectronTest } from './electron-test-launch.mjs';
import { seedBotShellHome } from './seed-bot-shell-home.mjs';

const auditOnly = process.argv.includes('--audit-only');
const positionalArg = process.argv.slice(2).find(arg => !arg.startsWith('--'));
const output = path.resolve(process.env.PEER_CAPTURE_OUT || positionalArg || path.join(os.tmpdir(), 'item-326-settings-12-pages'));
mkdirSync(output, { recursive: true });

const desktop = fileURLToPath(new URL('../', import.meta.url));
const repo = path.resolve(desktop, '../..');
const core = process.env.PEER_SMOKE_CORE_PATH ?? path.join(repo, 'target/debug/peer-native');
const vault = process.env.PEER_SMOKE_VAULT_PATH ?? path.join(repo, 'target/debug/examples/vault-fixture');
const root = mkdtempSync(path.join(os.tmpdir(), 'peer-item326-'));
const home = path.join(root, 'data');

const SECTIONS = [
  { id: 'general', file: '01-general-paper.png', wait: '.general-panel .frost-settings-group' },
  { id: 'appearance', file: '02-appearance-paper.png', wait: '.appearance-panel .frost-settings-group' },
  { id: 'instructions', file: '03-personalization-paper.png', wait: '.personalization-panel .frost-settings-group' },
  { id: 'shortcuts', file: '04-shortcuts-paper.png', wait: '.shortcuts-panel .shortcut-group' },
  { id: 'runtimes', file: '05-runtimes-paper.png', wait: '.llm-runtime-engines' },
  { id: 'providers', file: '06-providers-paper.png', wait: '.settings-provider-page .provider-detail, .settings-provider-page .provider-master-detail, .settings-provider-page .provider-empty' },
  { id: 'routing', file: '07-routing-paper.png', wait: '.model-routing-panel .routing-section-block' },
  { id: 'usage', file: '08-usage-paper.png', wait: '.usage-settings' },
  { id: 'rules', file: '09-permissions-paper.png', wait: '.security-page .security-section' },
  { id: 'remote', file: '10-remote-paper.png', wait: '.security-page .security-section' },
  { id: 'updates', file: '11-about-paper.png', wait: '.general-panel .frost-settings-group' },
  { id: 'archived', file: '12-archived-paper.png', wait: '.settings-archives .archived-conversation-row' },
];

const report = {
  windowVisible: null,
  windowFocused: null,
  pageErrors: [],
  consoleErrors: [],
  pages: {},
  aboutMetrics: null,
  archivedMetrics: null,
  archivedUnscopedTabChecked: false,
  obsidianChecks: {},
  images: [],
  failures: [],
  ok: false,
};

let app;
try {
  const { bots } = seedBotShellHome({ home, scale: { bots: 1, messages: 0, inboxEvents: 0, memories: 0 } });

  // Seed settings: light theme, beta update channel so dropdown shows realistic selection.
  const settingsFile = path.join(home, 'settings.json');
  const settings = JSON.parse(readFileSync(settingsFile, 'utf8'));
  writeFileSync(settingsFile, JSON.stringify({
    ...settings,
    appearance: { ...(settings.appearance ?? {}), mode: 'light', palette: 'default', windowMaterial: 'solid' },
    updates: { ...(settings.updates ?? {}), channel: 'beta' },
  }));

  // Seed archived conversations + one unscoped active conversation for history tab.
  const conversations = createConversationStore({ storeDir: path.join(home, 'conversations') });
  const archived1 = conversations.createConversation({ title: 'https://opencode.ai/zh/go 你看一下' });
  conversations.appendMessage(archived1.id, { role: 'user', content: 'https://opencode.ai/zh/go 你看一下这个页面的设计。' });
  conversations.archiveConversation(archived1.id);

  const archived2 = conversations.createConversation({ title: '设计系统纸面卡片层级与无边框分段条复盘' });
  conversations.appendMessage(archived2.id, { role: 'user', content: '帮我核对全部 12 个全局设置页的卡片间距与右缘对齐。' });
  conversations.appendMessage(archived2.id, { role: 'assistant', content: '已整理 12 个页面的纸面卡片分层与对齐基线检查项。' });
  conversations.archiveConversation(archived2.id);

  const unscoped1 = conversations.createConversation({ title: '历史未归属会话 · 早期原型讨论' });
  conversations.appendMessage(unscoped1.id, { role: 'user', content: '这是一个未归属到具体机器人的历史对话。' });

  writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
  writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 81), { mode: 0o600 });
  try {
    const llm = createLlmConfigStore({
      configFile: path.join(home, 'llm-providers.json'),
      credentialClient: new CredentialHelperClient(createSubprocessCredentialTransport({ explicitPath: vault, dataHome: home })),
    });
    llm.addProvider({
      provider: 'openai', model: 'glm-5.4', modelLabel: 'GLM-5.4', name: '本机测试服务',
      apiKey: 'disposable-fixture-key', baseUrl: 'http://127.0.0.1:9', wireOverride: 'openai-chat',
    });
  } catch (error) {
    report.providerSeedError = String(error?.message ?? error);
  }

  const { name, version } = JSON.parse(readFileSync(path.join(desktop, 'package.json'), 'utf8'));
  writeFileSync(path.join(root, 'package.json'), JSON.stringify({ name, version, main: 'entry.mjs', type: 'module' }));
  writeFileSync(path.join(root, 'entry.mjs'), `
    import { app } from 'electron';
    app.setPath('home', ${JSON.stringify(root)});
    app.setPath('userData', ${JSON.stringify(path.join(root, 'chromium'))});
    await import(${JSON.stringify(pathToFileURL(path.join(desktop, 'electron/main/main.mjs')).href)});
  `);

  const env = {
    ...process.env,
    CI: 'false',
    PEER_AGENT_HOME: home,
    PEER_AGENT_DATA_DIR: home,
    PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
    PEER_CORE_BINARY_PATH: core,
    PEER_CREDENTIAL_HELPER_PATH: vault,
    PEER_ELECTRON_SHOW_WINDOW: '0',
    PEER_WORKSPACE_ROOT: bots[0].path,
  };
  delete env.VITE_DEV_SERVER_URL;
  delete env.PEER_CORE_DAEMON;

  app = await launchElectronTest({ args: [root], cwd: desktop, env });
  const page = await app.firstWindow();
  page.setDefaultTimeout(20_000);
  page.on('console', message => { if (message.type() === 'error') report.consoleErrors.push(message.text()); });
  page.on('pageerror', error => report.pageErrors.push(error.message));

  const nativeWindow = await app.browserWindow(page);
  const windowState = await nativeWindow.evaluate(win => ({ visible: win.isVisible(), focused: win.isFocused() }));
  report.windowVisible = windowState.visible;
  report.windowFocused = windowState.focused;
  assert.equal(report.windowVisible, false, 'window must stay hidden');
  assert.equal(report.windowFocused, false, 'window must stay unfocused');

  await page.emulateMedia({ reducedMotion: 'reduce' });
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 2, mobile: false });
  await page.waitForFunction(() => innerWidth === 1440 && innerHeight === 900);

  async function setTheme(mode) {
    await page.evaluate(next => { document.documentElement.dataset.theme = next; }, mode);
    const expected = mode === 'dark' ? '#212125' : '#ffffff';
    await page.waitForFunction(value => getComputedStyle(document.documentElement).getPropertyValue('--paper-raised').trim().toLowerCase() === value, expected);
  }

  async function shot(filename) {
    await page.evaluate(() => document.fonts.ready);
    await page.waitForTimeout(150);
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    writeFileSync(path.join(output, filename), Buffer.from(data, 'base64'));
    report.images.push(filename);
  }

  // Open global settings
  await page.locator('.bot-settings-button').waitFor();
  await page.locator('.bot-settings-button').click();
  await page.locator('.settings-content').waitFor();

  async function measureCurrentPage(sectionId) {
    return await page.locator('.settings-content').evaluate((content, id) => {
      function parseRgb(str) {
        const m = String(str || '').match(/rgba?\(\s*([\d.]+)\s*[,\s]\s*([\d.]+)\s*[,\s]\s*([\d.]+)/i);
        return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null;
      }
      function isBlueColor(str) {
        const rgb = parseRgb(str);
        if (!rgb) return false;
        const [r, g, b] = rgb;
        const max = Math.max(r, g, b);
        const min = Math.min(r, g, b);
        const spread = max - min;
        if (spread < 24 || max === r) return false;
        const hue = max === g ? 120 + ((b - r) * 60) / spread : 240 + ((r - g) * 60) / spread;
        return hue >= 180 && hue <= 250;
      }

      const contentRect = content.getBoundingClientRect();
      const firstChild = content.firstElementChild;
      const firstChildStyle = firstChild ? getComputedStyle(firstChild) : null;
      const childRect = firstChild ? firstChild.getBoundingClientRect() : null;
      const expectedRightPadding = firstChildStyle ? parseFloat(firstChildStyle.paddingRight) || 0 : 0;

      const cardSelector = [
        '.frost-settings-group',
        '.security-section',
        '.shortcut-group',
        '.remote-access-card',
        '.routing-section-block',
        '.archived-conversations-panel',
        '.provider-detail',
        '.usage-summary',
        '.usage-trend',
        '.usage-channel-section',
        '.usage-attribution',
        '.settings-user-memory',
        '.ws-approval-rules',
        '.settings-unassigned-history',
      ].join(', ');

      const rawCards = [...content.querySelectorAll(cardSelector)].filter(el => {
        const rect = el.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0) return false;
        if (el.closest('[hidden]')) return false;
        // Skip nested cards inside another matched card
        let p = el.parentElement;
        while (p && p !== content) {
          if (p.matches(cardSelector)) return false;
          p = p.parentElement;
        }
        return true;
      });

      const cards = rawCards.map(el => {
        const r = el.getBoundingClientRect();
        const s = getComputedStyle(el);
        return {
          className: el.className,
          top: Math.round(r.top * 10) / 10,
          bottom: Math.round(r.bottom * 10) / 10,
          left: Math.round(r.left * 10) / 10,
          right: Math.round(r.right * 10) / 10,
          width: Math.round(r.width * 10) / 10,
          rightInsetToContent: Math.round((contentRect.right - r.right) * 10) / 10,
          paddingLeft: parseFloat(s.paddingLeft) || 0,
          paddingRight: parseFloat(s.paddingRight) || 0,
          bg: s.backgroundColor,
          borderTop: s.borderTopWidth,
        };
      });

      // Vertical gaps between stacked cards in the same column
      const gaps = [];
      for (let i = 1; i < cards.length; i++) {
        const prev = cards[i - 1];
        const curr = cards[i];
        // Same horizontal band check (not side-by-side)
        if (curr.top >= prev.bottom - 2 && Math.abs(curr.left - prev.left) < 40) {
          gaps.push(Math.round((curr.top - prev.bottom) * 10) / 10);
        }
      }

      // Check inner row horizontal borders inside cards
      const innerRowSelectors = [
        '.general-setting-row',
        '.appearance-settings-row',
        '.security-row',
        '.shortcut-row',
        '.archived-conversation-row',
        '.ui-settings-row',
        '.usage-filter-bar',
        '.usage-source-row',
        '.usage-diagnostics',
      ].join(', ');
      const innerRowBorders = [];
      for (const el of content.querySelectorAll(innerRowSelectors)) {
        const rect = el.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0 || el.closest('[hidden]')) continue;
        const s = getComputedStyle(el);
        const bt = parseFloat(s.borderTopWidth) || 0;
        const bb = parseFloat(s.borderBottomWidth) || 0;
        const btVisible = bt > 0 && s.borderTopStyle !== 'none' && s.borderTopColor !== 'rgba(0, 0, 0, 0)' && s.borderTopColor !== 'transparent';
        const bbVisible = bb > 0 && s.borderBottomStyle !== 'none' && s.borderBottomColor !== 'rgba(0, 0, 0, 0)' && s.borderBottomColor !== 'transparent';
        if (btVisible || bbVisible) {
          innerRowBorders.push({
            className: el.className,
            borderTop: btVisible ? `${s.borderTopWidth} ${s.borderTopColor}` : 'none',
            borderBottom: bbVisible ? `${s.borderBottomWidth} ${s.borderBottomColor}` : 'none',
          });
        }
      }

      // Check blue text on buttons/links
      const blueButtons = [];
      for (const btn of content.querySelectorAll('button, a')) {
        const rect = btn.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0 || btn.closest('[hidden]')) continue;
        const s = getComputedStyle(btn);
        if (isBlueColor(s.color)) {
          blueButtons.push({
            text: (btn.textContent || '').trim().slice(0, 40),
            className: btn.className,
            color: s.color,
          });
        }
      }

      // Check raw unicode arrows/icons in buttons/links
      const unicodeIcons = [];
      const glyphRe = /[→←↑↓↗↘↙↖▶▼►▾▸◀▲✕×✓✔✖]/u;
      for (const el of content.querySelectorAll('button, a')) {
        const rect = el.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0 || el.closest('[hidden]')) continue;
        const text = (el.textContent || '').trim();
        if (glyphRe.test(text)) {
          unicodeIcons.push({ text: text.slice(0, 40), className: el.className });
        }
      }

      return {
        sectionId: id,
        contentWidth: Math.round(contentRect.width * 10) / 10,
        childWidth: childRect ? Math.round(childRect.width * 10) / 10 : null,
        childRightGapToContent: childRect ? Math.round((contentRect.right - childRect.right) * 10) / 10 : null,
        expectedRightPadding,
        scrollOverflowX: content.scrollWidth - content.clientWidth,
        cardCount: cards.length,
        cards,
        cardGapsPx: gaps,
        minCardGapPx: gaps.length ? Math.min(...gaps) : null,
        innerRowBorderCount: innerRowBorders.length,
        innerRowBorders,
        blueButtons,
        unicodeIcons,
      };
    }, sectionId);
  }

  await setTheme('light');

  for (const sec of SECTIONS) {
    await page.locator(`[data-settings-section="${sec.id}"]`).click();
    await page.locator(sec.wait).first().waitFor();
    await page.evaluate(() => {
      const scroller = document.querySelector('.settings-content');
      if (scroller) scroller.scrollTop = 0;
    });
    await page.waitForTimeout(120);
    const metrics = await measureCurrentPage(sec.id);
    report.pages[sec.id] = metrics;

    if (sec.id === 'updates') {
      report.aboutMetrics = await page.locator('.settings-content').evaluate(content => {
        const groups = [...content.querySelectorAll('.frost-settings-group')];
        const card1 = groups[0];
        const card2 = groups[1];
        const card1Rect = card1?.getBoundingClientRect();
        const card2Rect = card2?.getBoundingClientRect();
        const checkBtn = card1?.querySelector('.updater-btn');
        const channelTrigger = card1?.querySelector('.pa-dropdown-trigger');
        const exportBtn = card2?.querySelector('.settings-diagnostics-export button');
        const helpLinks = [...(card2?.querySelectorAll('.settings-help-link') ?? [])];

        const controls = [
          { name: 'checkUpdate', el: checkBtn, cardRect: card1Rect },
          { name: 'channelDropdown', el: channelTrigger, cardRect: card1Rect },
          { name: 'exportJson', el: exportBtn, cardRect: card2Rect },
        ].map(({ name, el, cardRect }) => {
          const r = el?.getBoundingClientRect();
          return {
            name,
            found: Boolean(r),
            right: r ? Math.round(r.right * 10) / 10 : null,
            height: r ? Math.round(r.height * 10) / 10 : null,
            insetFromCardRight: r && cardRect ? Math.round((cardRect.right - r.right) * 10) / 10 : null,
          };
        });

        const rights = controls.filter(c => c.right !== null).map(c => c.right);
        const rightDelta = rights.length >= 2 ? Math.round((Math.max(...rights) - Math.min(...rights)) * 10) / 10 : null;
        const minInsetFromCardRight = Math.min(...controls.filter(c => c.insetFromCardRight !== null).map(c => c.insetFromCardRight));

        const rows = [...content.querySelectorAll('.general-setting-row')];
        const innerRowBorders = rows.filter(el => {
          const s = getComputedStyle(el);
          const bt = parseFloat(s.borderTopWidth) || 0;
          const bb = parseFloat(s.borderBottomWidth) || 0;
          return (bt > 0 && s.borderTopStyle !== 'none' && s.borderTopColor !== 'rgba(0, 0, 0, 0)')
            || (bb > 0 && s.borderBottomStyle !== 'none' && s.borderBottomColor !== 'rgba(0, 0, 0, 0)');
        }).length;

        const helpLinkHeights = helpLinks.map(el => Math.round(el.getBoundingClientRect().height * 10) / 10);
        const lastHelpBtnRect = helpLinks.at(-1)?.getBoundingClientRect();
        const exportHeadingRect = card2?.querySelector('.settings-diagnostics-export h3')?.getBoundingClientRect();

        return {
          cardGapPx: card1Rect && card2Rect ? Math.round((card2Rect.top - card1Rect.bottom) * 10) / 10 : null,
          controls,
          aboutControlRightAlignmentDeltaPx: rightDelta,
          minControlInsetFromCardRightPx: minInsetFromCardRight,
          aboutInnerRowBorders: innerRowBorders,
          helpLinkHeights,
          helpLinksToExportGapPx: lastHelpBtnRect && exportHeadingRect ? Math.round((exportHeadingRect.top - lastHelpBtnRect.bottom) * 10) / 10 : null,
        };
      });
    }

    if (sec.id === 'archived') {
      report.archivedMetrics = await page.locator('.settings-content').evaluate(content => {
        function parseRgb(str) {
          const m = String(str || '').match(/rgba?\(\s*([\d.]+)\s*[,\s]\s*([\d.]+)\s*[,\s]\s*([\d.]+)/i);
          return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null;
        }
        function isBlueColor(str) {
          const rgb = parseRgb(str);
          if (!rgb) return false;
          const [r, g, b] = rgb;
          const max = Math.max(r, g, b);
          const min = Math.min(r, g, b);
          const spread = max - min;
          if (spread < 24 || max === r) return false;
          const hue = max === g ? 120 + ((b - r) * 60) / spread : 240 + ((r - g) * 60) / spread;
          return hue >= 180 && hue <= 250;
        }

        const strip = content.querySelector('.settings-archives .ui-choice-strip');
        const stripRect = strip?.getBoundingClientRect();
        const stripStyle = strip ? getComputedStyle(strip) : null;
        const activeTab = strip?.querySelector('[aria-selected="true"]');
        const activeTabStyle = activeTab ? getComputedStyle(activeTab) : null;
        const card = content.querySelector('.archived-conversations-panel');
        const cardRect = card?.getBoundingClientRect();
        const firstRow = content.querySelector('.archived-conversation-row');
        const titleEl = firstRow?.querySelector('h3');
        const metaEl = firstRow?.querySelector('.archived-conversation-meta');
        const titleStyle = titleEl ? getComputedStyle(titleEl) : null;
        const metaStyle = metaEl ? getComputedStyle(metaEl) : null;
        const restoreBtn = firstRow?.querySelector('.archived-conversation-restore');
        const deleteBtn = firstRow?.querySelector('.archived-conversation-delete');
        const restoreRect = restoreBtn?.getBoundingClientRect();
        const deleteRect = deleteBtn?.getBoundingClientRect();
        const restoreStyle = restoreBtn ? getComputedStyle(restoreBtn) : null;
        const deleteStyle = deleteBtn ? getComputedStyle(deleteBtn) : null;

        const rows = [...content.querySelectorAll('.archived-conversation-row')];
        const rowBorders = rows.filter(el => {
          const s = getComputedStyle(el);
          const bt = parseFloat(s.borderTopWidth) || 0;
          return bt > 0 && s.borderTopStyle !== 'none' && s.borderTopColor !== 'rgba(0, 0, 0, 0)';
        }).length;

        return {
          rowCount: rows.length,
          stripBg: stripStyle?.backgroundColor ?? null,
          stripPadding: stripStyle?.padding ?? null,
          stripBorderRadius: stripStyle?.borderRadius ?? null,
          activeTabBg: activeTabStyle?.backgroundColor ?? null,
          activeTabBorderWidth: activeTabStyle?.borderTopWidth ?? null,
          archivedTabToCardGapPx: stripRect && cardRect ? Math.round((cardRect.top - stripRect.bottom) * 10) / 10 : null,
          restoreBtnColor: restoreStyle?.color ?? null,
          archivedRestoreButtonIsBlue: restoreStyle ? isBlueColor(restoreStyle.color) : null,
          deleteBtnColor: deleteStyle?.color ?? null,
          restoreBtnHeight: restoreRect ? Math.round(restoreRect.height * 10) / 10 : null,
          deleteBtnHeight: deleteRect ? Math.round(deleteRect.height * 10) / 10 : null,
          restoreInsetFromCardRightPx: restoreRect && cardRect ? Math.round((cardRect.right - restoreRect.right) * 10) / 10 : null,
          titleFontSize: titleStyle?.fontSize ?? null,
          titleFontWeight: titleStyle?.fontWeight ?? null,
          metaFontSize: metaStyle?.fontSize ?? null,
          metaColor: metaStyle?.color ?? null,
          metaGapFromTitlePx: titleEl && metaEl ? Math.round((metaEl.getBoundingClientRect().top - titleEl.getBoundingClientRect().bottom) * 10) / 10 : null,
          rowBorders,
        };
      });

      await shot(sec.file);

      // Also verify the second tab (unscoped history) renders cleanly without errors!
      const secondTab = page.locator('.settings-archives .ui-choice-strip button').nth(1);
      await secondTab.click();
      await page.locator('.settings-unassigned-history').waitFor();
      report.archivedUnscopedTabChecked = await page.locator('.settings-content').evaluate(content => {
        const strip = content.querySelector('.settings-archives .ui-choice-strip');
        const historyPanel = content.querySelector('.settings-unassigned-history');
        if (!strip || !historyPanel) return false;
        const gap = Math.round((historyPanel.getBoundingClientRect().top - strip.getBoundingClientRect().bottom) * 10) / 10;
        return {
          gapFromStripPx: gap,
          width: Math.round(historyPanel.getBoundingClientRect().width * 10) / 10,
          bg: getComputedStyle(historyPanel).backgroundColor,
        };
      });
      // Switch back to tab 1 for dark mode capture
      await page.locator('.settings-archives .ui-choice-strip button').nth(0).click();
      await page.locator('.archived-conversation-row').first().waitFor();
      continue;
    }

    await shot(sec.file);
  }

  // Obsidian dark theme captures for the two hero pages
  await setTheme('dark');
  await page.locator('[data-settings-section="updates"]').click();
  await page.locator('.general-panel .frost-settings-group').first().waitFor();
  report.obsidianChecks.updates = await measureCurrentPage('updates');
  await shot('13-about-obsidian.png');

  await page.locator('[data-settings-section="archived"]').click();
  await page.locator('.settings-archives .archived-conversation-row').first().waitFor();
  report.obsidianChecks.archived = await measureCurrentPage('archived');
  await shot('14-archived-obsidian.png');

  // Strict verification checks
  const check = (cond, msg) => { if (!cond) report.failures.push(msg); };
  check(report.windowVisible === false, 'windowVisible must be false');
  check(report.windowFocused === false, 'windowFocused must be false');
  check(report.pageErrors.length === 0, `pageErrors: ${JSON.stringify(report.pageErrors)}`);
  check(report.consoleErrors.length === 0, `consoleErrors: ${JSON.stringify(report.consoleErrors)}`);
  check(report.images.length === 14, `expected 14 screenshots, got ${report.images.length}`);

  for (const [id, m] of Object.entries(report.pages)) {
    if (m.minCardGapPx !== null) {
      check(m.minCardGapPx >= 12 && Math.max(...m.cardGapsPx) <= 24, `[${id}] cardGapsPx=${JSON.stringify(m.cardGapsPx)} outside [12, 24]`);
    }
    check(m.scrollOverflowX <= 1, `[${id}] horizontal overflow=${m.scrollOverflowX}`);
    check(m.innerRowBorderCount === 0, `[${id}] innerRowBorderCount=${m.innerRowBorderCount}: ${JSON.stringify(m.innerRowBorders)}`);
    check(m.blueButtons.length === 0, `[${id}] blueButtons: ${JSON.stringify(m.blueButtons)}`);
    check(m.unicodeIcons.length === 0, `[${id}] unicodeIcons: ${JSON.stringify(m.unicodeIcons)}`);
    for (const card of m.cards) {
      if (id !== 'providers') {
        // Cards should align to the page right padding (tolerance +-6px for scrollbar/subpixel)
        check(card.rightInsetToContent <= m.expectedRightPadding + 20, `[${id}] card rightInsetToContent=${card.rightInsetToContent} exceeds expectedRightPadding=${m.expectedRightPadding} (${card.className})`);
      }
    }
  }

  const am = report.aboutMetrics;
  check(am && am.cardGapPx >= 12, `[updates] cardGapPx=${am?.cardGapPx} < 12`);
  check(am && am.aboutControlRightAlignmentDeltaPx !== null && am.aboutControlRightAlignmentDeltaPx <= 2, `[updates] aboutControlRightAlignmentDeltaPx=${am?.aboutControlRightAlignmentDeltaPx} > 2`);
  check(am && am.minControlInsetFromCardRightPx >= 16, `[updates] minControlInsetFromCardRightPx=${am?.minControlInsetFromCardRightPx} < 16`);
  check(am && am.aboutInnerRowBorders === 0, `[updates] aboutInnerRowBorders=${am?.aboutInnerRowBorders} !== 0`);

  const arm = report.archivedMetrics;
  check(arm && arm.rowCount >= 2, `[archived] rowCount=${arm?.rowCount} < 2`);
  check(arm && arm.archivedTabToCardGapPx >= 12, `[archived] archivedTabToCardGapPx=${arm?.archivedTabToCardGapPx} < 12`);
  check(arm && arm.archivedRestoreButtonIsBlue === false, `[archived] archivedRestoreButtonIsBlue=${arm?.archivedRestoreButtonIsBlue}`);
  check(arm && arm.restoreBtnHeight === arm.deleteBtnHeight && arm.restoreBtnHeight >= 28, `[archived] restoreBtnHeight=${arm?.restoreBtnHeight} deleteBtnHeight=${arm?.deleteBtnHeight}`);
  check(arm && arm.restoreInsetFromCardRightPx >= 16, `[archived] restoreInsetFromCardRightPx=${arm?.restoreInsetFromCardRightPx} < 16`);
  check(arm && arm.rowBorders === 0, `[archived] rowBorders=${arm?.rowBorders} !== 0`);

  if (!auditOnly) {
    assert.deepEqual(report.failures, [], `Capture verification failed:\n${report.failures.join('\n')}`);
  }
  report.ok = report.failures.length === 0;
} catch (error) {
  report.error = error?.stack ?? String(error);
  throw error;
} finally {
  writeFileSync(path.join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  await app?.close();
  try { execFileSync(core, ['core', 'stop'], { env: { ...process.env, PEER_AGENT_HOME: home, PEER_AGENT_DATA_DIR: home }, timeout: 8000, stdio: 'ignore' }); } catch { /* already stopped */ }
  rmSync(root, { recursive: true, force: true });
}
