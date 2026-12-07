import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const stylesDir = dirname(fileURLToPath(import.meta.url));
const workbenchCss = readFileSync(join(stylesDir, 'workbench.css'), 'utf8');
const botCss = readFileSync(join(stylesDir, '../project-agent/styles/bot-list.css'), 'utf8');
const resourceCss = readFileSync(join(stylesDir, '../workbench/resource-workspace.css'), 'utf8');
const tokensCss = readFileSync(join(stylesDir, 'tokens.css'), 'utf8');

// 只认「独立成条」的规则（选择器整体出现在行首或逗号后），避免匹配到
// `:root[data-workbench-resizing='true'] .workbench-panel` 这类带前缀的规则体。
function ruleBody(css: string, selector: string) {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const pattern = new RegExp('(?:^|[\\n,])\\s*' + escaped + '\\s*\\{([^}]*)\\}');
  const match = css.match(pattern);
  assert.ok(match, 'Expected CSS rule for ' + selector);
  return match[1];
}

test('the conversation card uses raised paper and the resource Workbench stays on sheet paper', () => {
  assert.match(ruleBody(botCss, '.bot-main'), /background:\s*var\(--paper-raised\);/);
  assert.match(ruleBody(resourceCss, '.resource-workspace'), /background:\s*var\(--paper-sheet\);/);
  const standalone = ruleBody(workbenchCss, '.workbench-panel');
  assert.match(standalone, /background:\s*var\(--chrome-canvas\);/);
  assert.doesNotMatch(standalone, /background:\s*transparent;/);
});

test('the resource maximization seam preserves the separate conversation paper', () => {
  const main = ruleBody(botCss, '.bot-main');
  assert.match(main, /border-radius:\s*var\(--ui-radius-panel\);/);
  const layout = ".bot-resource-layout[data-resource-maximized='true']:not([data-resource-compact='true']) > .bot-resource-primary";
  assert.match(ruleBody(resourceCss, layout), /visibility:\s*hidden;/);
  assert.match(ruleBody(resourceCss, ".bot-resource-layout[data-resource-maximized='true'] > .bot-resource-pane"), /width:\s*100%;/);
});

test('every palette defines the shared canvas token so both columns stay matched', () => {
  // 浅色 / 深色 / catppuccin 浅色深色各一处；历史自定义主题由设置读取器归一化。
  const definitions = tokensCss.match(/--chrome-canvas:\s*[^;]+;/g) ?? [];
  assert.ok(definitions.length >= 4, 'expected >=4 --chrome-canvas definitions, got ' + definitions.length);
  assert.doesNotMatch(tokensCss, /\[data-palette="custom"\]/);
  for (const palette of [':root', '[data-theme="dark"]', '[data-palette="catppuccin"][data-theme="light"]', '[data-palette="catppuccin"][data-theme="dark"]']) {
    assert.match(ruleBody(tokensCss, palette), /--chrome-canvas:/);
  }
});
