import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

/**
 * 窗口 chrome 预留的平台 × 全屏契约。
 *
 * 矩阵（macOS 交通灯预留）：
 *                        darwin常态   darwin全屏   非darwin常态   非darwin全屏
 *  折叠 .chat-header 左缘 78px         78px          无             无
 *  Bot 工具条（距窗口左缘）84px         10px          12px           12px
 *  全屏资源顶栏（距窗口左缘）84px       10px/8px      8px            8px
 *
 * 依据：main 以 titleBarStyle 'hiddenInset' 建窗且未设 titleBarOverlay，
 * 非 darwin 平台窗口没有任何系统窗口控件，交通灯预留只产生死空白。
 * 设置导航和折叠会话页头在 darwin 全屏仍留白：原生全屏只是把交通灯「默认隐藏」，
 * 指针移到左上角会连同菜单栏一起重新浮现，而 main 只广播全屏状态、拿不到
 * 交通灯可见性。Bot 侧栏工具条是例外：全屏时左内边距收回 0，避免 74px 空洞；
 * 上下仍用 8px，让 28px 按钮中心落在 y = 22，与 trafficLightPosition y = 14 的灯心对齐。
 * main.tsx 挂 :root[data-os]；本测试钉住相关 CSS 的平台门控。
 */

// Settings reserves 42px for native controls on macOS and a token spacer on other platforms.
const stylesDir = dirname(fileURLToPath(import.meta.url));
const settingsCss = readFileSync(join(stylesDir, './settings-page.css'), 'utf8');
const settingsPage = readFileSync(join(stylesDir, '../app/components/SettingsPage.tsx'), 'utf8');

for (const os of ['darwin', 'win32']) {
  for (const fullscreen of [false, true]) {
    test(`settings navigation reservation: ${os} × ${fullscreen ? 'fullscreen' : 'windowed'}`, () => {
      const base = ruleBody(settingsCss, '.settings-nav');
      assert.match(base, /flex-direction:\s*column/);
      assert.doesNotMatch(base, /padding-top:/, 'only the dedicated spacer reserves native chrome');
      const safeArea = ruleBody(settingsCss, '.settings-nav-safe-area');
      assert.match(safeArea, /flex:\s*0 0 var\(--space-3\)/);
      assert.match(safeArea, /-webkit-app-region:\s*drag/);
      assert.match(settingsPage, /className="settings-nav-safe-area" aria-hidden="true"\s*\/>\s*<div className="settings-nav-fixed"/);

      const overrides = [...settingsCss.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
        .filter(([, selector, body]) => /\.settings-nav-safe-area\s*$/.test(selector) && /flex-basis:/.test(body));
      assert.equal(overrides.length, 1);
      const selector = overrides[0][1].replace(/\/\*[\s\S]*?\*\//g, '').trim();
      assert.equal(selector, ":root[data-os='darwin'] .settings-nav-safe-area");
      assert.match(overrides[0][2], /flex-basis:\s*42px/);
      const reservedOs = selector.match(/data-os='([^']+)'/)?.[1];
      // 全屏不再参与门控：darwin 全屏同样要给交通灯留白。
      assert.doesNotMatch(selector, /is-fullscreen/);
      const applies = os === reservedOs;
      assert.equal(applies, os === 'darwin');
      assert.match(ruleBody(settingsCss, '.settings-nav-fixed'), /-webkit-app-region:\s*no-drag/);
      assert.match(ruleBody(settingsCss, '.settings-nav-header button'), /-webkit-app-region:\s*no-drag/);
    });
  }
}
const chatSurfaceCss = readFileSync(join(stylesDir, '../chat/styles/chat-surface.css'), 'utf8');
const resourceCss = readFileSync(join(stylesDir, '../workbench/resource-workspace.css'), 'utf8');

function ruleBody(css: string, selector: string) {
  // 归一化空白：选择器在源文件里可能跨行书写。
  const normalizedCss = css.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\s+/g, ' ');
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, (character) => '\\' + character);
  const match = normalizedCss.match(new RegExp(`(?:^|[{}])\\s*${escaped} \\{([^}]*)\\}`));
  assert.ok(match, `Expected CSS rule for ${selector}`);
  return match[1];
}

test('the expanded Bot first row clears traffic lights horizontally only on darwin', () => {
  const botCss = readFileSync(join(stylesDir, '../project-agent/styles/bot-list.css'), 'utf8');
  const botShell = readFileSync(join(stylesDir, '../project-agent/BotListShell.tsx'), 'utf8');
  assert.match(ruleBody(botCss, '.bot-column'), /padding:\s*12px var\(--bot-column-gutter\);/);
  assert.match(ruleBody(botCss, '.bot-column'), /--bot-column-gutter:\s*10px;/);
  assert.match(ruleBody(botCss, '.bot-sidebar-utilbar'), /padding:\s*0 2px 6px;/);
  assert.match(ruleBody(botCss, '.bot-util-btn'), /width:\s*28px;/);
  assert.match(ruleBody(botCss, '.bot-util-btn'), /height:\s*28px;/);
  assert.match(ruleBody(botCss, ":root[data-os='darwin'] .bot-column"), /padding-top:\s*8px;/);
  assert.match(ruleBody(botCss, ":root[data-os='darwin'] .bot-sidebar-utilbar"), /padding-left:\s*74px;/);
  assert.match(
    ruleBody(botCss, ":root[data-os='darwin'] .app-shell.is-fullscreen .bot-sidebar-utilbar"),
    /padding-left:\s*0;/,
  );

  const leftOverrides = [...botCss.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .filter(([, selector, body]) => /\.bot-sidebar-utilbar\s*$/.test(selector) && /padding-left:/.test(body));
  assert.deepEqual(leftOverrides.map(([, selector]) => selector.replace(/\/\*[\s\S]*?\*\//g, '').trim()), [
    ":root[data-os='darwin'] .bot-sidebar-utilbar",
    ":root[data-os='darwin'] .app-shell.is-fullscreen .bot-sidebar-utilbar",
  ]);
  assert.match(botShell, /inert=\{sidebarHidden \|\| undefined\}\s*>\s*<div className="bot-sidebar-utilbar">\{!sidebarHidden \? sidebarTools : null\}/);
});

test('collapsed Bot navigation uses an outer rail and a complete paper inset', () => {
  const layout = '.bot-resource-layout';
  const collapsed = `${layout}[data-resource-navigation-collapsed='true']`;
  assert.match(ruleBody(resourceCss, `${collapsed} .bot-column`), /display:\s*none;/);
  assert.match(ruleBody(resourceCss, `:root:not([data-vibrancy='true']) ${layout}`), /--resource-collapsed-inline-gap:\s*var\(--space-2, 8px\);/);
  assert.match(ruleBody(resourceCss, `html[data-vibrancy='true'] ${layout}`), /--resource-collapsed-inline-gap:\s*0px;/);
  const botCss = readFileSync(join(stylesDir, '../project-agent/styles/bot-list.css'), 'utf8');
  assert.match(ruleBody(botCss, "html[data-vibrancy='true'] .bot-shell"), /padding:\s*var\(--bot-float-gap\);/);
  assert.match(ruleBody(botCss, "html[data-vibrancy='true'] .bot-column:not(.is-collapsed)"), /margin:\s*calc\(-1 \* var\(--bot-float-gap\)\)/);
  assert.match(ruleBody(botCss, '.bot-shell.is-sidebar-collapsed .bot-main'), /margin:\s*38px 8px 8px 8px;/);
  const rail = ruleBody(botCss, '.bot-collapsed-chrome-bar');
  assert.match(rail, /position:\s*absolute;/);
  assert.match(rail, /height:\s*38px;/);
  assert.match(rail, /-webkit-app-region:\s*drag;/);
  assert.match(rail, /padding:\s*0 14px;/);
  assert.match(ruleBody(botCss, ".bot-collapsed-chrome-bar .bot-util-btn"), /width:\s*28px;/);
  assert.match(ruleBody(botCss, ".bot-collapsed-chrome-bar .bot-util-btn"), /height:\s*28px;/);
  assert.doesNotMatch(ruleBody(botCss, ".bot-collapsed-chrome-bar .bot-util-btn"), /width:\s*26px|margin-block-start:\s*2px/);
  assert.match(ruleBody(botCss, ".bot-collapsed-chrome-bar .bot-util-btn"), /-webkit-app-region:\s*no-drag;/);
  assert.match(ruleBody(botCss, ":root[data-os='darwin'] .bot-collapsed-chrome-bar"), /padding-top:\s*8px;/);
  assert.match(ruleBody(botCss, ":root[data-os='darwin'] .bot-collapsed-chrome-bar"), /align-items:\s*flex-start;/);
  assert.match(ruleBody(botCss, ":root[data-os='darwin'] .app-shell:not(.is-fullscreen) .bot-collapsed-chrome-bar"), /padding-left:\s*84px;/);
  assert.doesNotMatch(botCss + resourceCss, /(?:is-sidebar-collapsed|resource-navigation-collapsed)[^{]*\.bot-main-head/);
});

test('one shared Bot toolbar follows manual and resource-driven collapse', () => {
  const botShell = readFileSync(join(stylesDir, '../project-agent/BotListShell.tsx'), 'utf8');
  const layout = readFileSync(join(stylesDir, '../workbench/ResourceWorkspaceContext.tsx'), 'utf8');
  assert.match(botShell, /const sidebarHidden = nav\.sidebarCollapsed \|\| navigationCollapsed/);
  assert.match(botShell, /if \(navigationCollapsed\) actions\?\.close\(\);\s*setNav\(current => toggleSidebarCollapsed\(current, !sidebarHidden\)\);/);
  assert.match(botShell, /bot-collapsed-chrome-bar motion-enter-rise">\{sidebarTools\}/);
  assert.doesNotMatch(botShell, /sidebarExpandButton/);
  assert.match(layout, /getPropertyValue\('--peer-bot-list-width'\)/, 'measurement uses the preferred width even during manual collapse');
});

test('collapsed chat-header left reservation is darwin-only, windowed and fullscreen', () => {
  // 78px 左预留必须门控 [data-os='darwin'] 与折叠态；全屏同样保留（交通灯会重现）。
  const collapsedHeader = ruleBody(
    chatSurfaceCss,
    ":root[data-os='darwin'][data-sidebar-collapsed='true'] .chat-header",
  );
  assert.match(collapsedHeader, /padding-left:\s*78px/);

  // 不允许残留「排除全屏」的变体，否则 darwin 全屏页头控件会被交通灯压住。
  const excludesFullscreen = chatSurfaceCss.match(
    /:root\[data-os='darwin'\]\[data-sidebar-collapsed='true'\][^{]*:not\(\.is-fullscreen\)[^{]*\.chat-header/,
  );
  assert.equal(excludesFullscreen, null, 'collapsed header reservation must not exclude fullscreen');

  // 不允许存在未门控平台的 78px 规则（防止回退成非 darwin 也生效）。
  const ungated = chatSurfaceCss.match(
    /:root\[data-sidebar-collapsed='true'\][^{]*\{[^}]*padding-left:\s*78px/,
  );
  assert.equal(ungated, null, '78px left reservation must be gated by data-os=darwin');
});

test('full-screen resource navigation bar matches 38px collapsed chrome rail and ghost back button', () => {
  const bar = ruleBody(resourceCss, '.resource-navigation-bar');
  assert.match(bar, /display:\s*flex;/);
  assert.match(bar, /flex:\s*0 0 auto;/);
  assert.match(bar, /height:\s*38px;/);
  assert.match(bar, /min-height:\s*38px;/);
  assert.match(bar, /box-sizing:\s*border-box;/);
  assert.match(bar, /align-items:\s*center;/);
  assert.match(bar, /padding:\s*0 var\(--bot-float-gap, var\(--space-2, 8px\)\);/);
  assert.match(bar, /-webkit-app-region:\s*drag;/);
  assert.doesNotMatch(bar, /min-height:\s*44px;/);

  const darwinBar = ruleBody(resourceCss, ":root[data-os='darwin'] .resource-navigation-bar");
  assert.match(darwinBar, /padding-block-start:\s*8px;/);
  assert.match(darwinBar, /align-items:\s*flex-start;/);
  assert.doesNotMatch(darwinBar, /padding-inline-start:|padding-left:/);

  const darwinWindowedBar = ruleBody(
    resourceCss,
    ":root[data-os='darwin'] .app-shell:not(.is-fullscreen) .resource-navigation-bar",
  );
  assert.match(darwinWindowedBar, /padding-inline-start:\s*84px;/);

  const leftOverrides = [...resourceCss.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .filter(([, selector, body]) => /\.resource-navigation-bar\s*$/.test(selector)
      && /(?:padding-inline-start|padding-left):/.test(body));
  assert.deepEqual(
    leftOverrides.map(([, selector]) => selector.replace(/\/\*[\s\S]*?\*\//g, '').trim()),
    [":root[data-os='darwin'] .app-shell:not(.is-fullscreen) .resource-navigation-bar"],
  );

  const fullPane = ruleBody(
    resourceCss,
    "html[data-vibrancy='true'] .bot-resource-layout[data-resource-full='true'] > .bot-resource-pane",
  );
  assert.match(fullPane, /padding-block-start:\s*0;/);
  assert.match(fullPane, /padding-inline-start:\s*var\(--bot-float-gap\);/);

  const exitFullPane = ruleBody(
    resourceCss,
    "html[data-vibrancy='true'] .bot-resource-layout > .bot-resource-pane[data-resource-exit-full='true']",
  );
  assert.match(exitFullPane, /padding-block-start:\s*0;/);
  assert.match(exitFullPane, /padding-inline:\s*var\(--bot-float-gap\);/);

  const switcher = ruleBody(resourceCss, '.resource-navigation-bar .resource-switcher');
  assert.match(switcher, /display:\s*inline-flex;/);
  assert.match(switcher, /align-items:\s*center;/);
  assert.match(switcher, /gap:\s*4px;/);
  assert.match(switcher, /height:\s*28px;/);
  assert.match(switcher, /min-height:\s*28px;/);
  assert.match(switcher, /min-inline-size:\s*0;/);
  assert.match(switcher, /padding:\s*0 10px 0 6px;/);
  assert.match(switcher, /border:\s*0;/);
  assert.match(switcher, /border-radius:\s*var\(--ui-radius-control-compact\);/);
  assert.match(switcher, /background:\s*transparent;/);
  assert.match(switcher, /box-shadow:\s*none;/);
  assert.match(switcher, /color:\s*var\(--graphite-soft\);/);
  assert.match(switcher, /font-size:\s*var\(--ui-font-control\);/);
  assert.match(switcher, /font-weight:\s*500;/);
  assert.match(switcher, /line-height:\s*1;/);
  assert.match(switcher, /-webkit-app-region:\s*no-drag;/);

  const switcherHover = ruleBody(resourceCss, '.resource-navigation-bar .resource-switcher:hover:not(:disabled)');
  assert.match(switcherHover, /background:\s*var\(--chrome-glass-hover\);/);
  assert.match(switcherHover, /color:\s*var\(--graphite-base\);/);

  const switcherActive = ruleBody(resourceCss, '.resource-navigation-bar .resource-switcher:active:not(:disabled)');
  assert.match(switcherActive, /background:\s*var\(--chrome-active\);/);
  assert.match(switcherActive, /color:\s*var\(--graphite-base\);/);

  const switcherFocus = ruleBody(resourceCss, '.resource-navigation-bar .resource-switcher:focus-visible');
  assert.match(switcherFocus, /outline:\s*var\(--ui-focus-width\) solid var\(--ui-focus-color\);/);
  assert.match(switcherFocus, /outline-offset:\s*calc\(-1 \* var\(--ui-focus-width\)\);/);

  const layout = readFileSync(join(stylesDir, '../workbench/ResourceWorkspaceContext.tsx'), 'utf8');
  assert.match(
    layout,
    /className="resource-switcher ui-button"[\s\S]*?<PeerIcon name="chevronLeft" size=\{14\} \/>\s*<span>\{compact && focusArea === 'primary' \? \(isZh \? '返回资源' : 'Return to resource'\) : \(isZh \? '返回对话' : 'Return to conversation'\)\}<\/span>/,
  );
});
