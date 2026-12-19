import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import { describe, it } from 'node:test';
import ts from 'typescript';

const headerSource = readFileSync(new URL('./ResourceWorkspaceHeader.tsx', import.meta.url), 'utf8');
const launcherSource = readFileSync(new URL('./ResourceLauncher.tsx', import.meta.url), 'utf8');
const searchSource = readFileSync(new URL('./ResourceSearchResults.tsx', import.meta.url), 'utf8');
const historySource = readFileSync(new URL('./ResourceWindowHistory.tsx', import.meta.url), 'utf8');
const draftSource = readFileSync(new URL('./editing/ResourceDraftLibrary.tsx', import.meta.url), 'utf8');
const resourceCss = readFileSync(new URL('./resource-workspace.css', import.meta.url), 'utf8');
const workbenchCss = readFileSync(new URL('../styles/workbench.css', import.meta.url), 'utf8');

function ruleBody(css: string, selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const match = css.match(new RegExp(`(?:^|[\\n,])\\s*${escaped}\\s*\\{([^}]*)\\}`));
  assert.ok(match, `expected CSS rule for ${selector}`);
  return match[1];
}

function loadFormatRecentDirectoryLabel(): (rawPath: string, isZh: boolean) => string {
  const match = launcherSource.match(/export function formatRecentDirectoryLabel[\s\S]*?\n\}/);
  assert.ok(match, 'formatRecentDirectoryLabel must be exported from ResourceLauncher.tsx');
  const transpiled = ts.transpileModule(match[0], {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText;
  const exports: Record<string, unknown> = {};
  runInNewContext(transpiled, { exports });
  return exports.formatRecentDirectoryLabel as (rawPath: string, isZh: boolean) => string;
}

describe('Item #339 resource launcher Frost v2 cards and header Plan A', () => {
  it('renders a clean title in single-launcher state without tab-strip box or divider', () => {
    assert.match(headerSource, /const isSingleLauncher = !workspace\?\.detailActive && items\.length === 0;/);
    assert.match(headerSource, /<div className="resource-header-title"/);
    assert.match(headerSource, /<PeerIcon name="blocks" size=\{14\} \/>/);
    assert.match(headerSource, /isZh \? '资源工作台' : 'Resources'/);
    assert.doesNotMatch(headerSource, /resource-workspace-divider/);
    assert.match(headerSource, /id: LAUNCHER_TAB[\s\S]*?icon: <PeerIcon name="search" size=\{13\} \/>/);
  });

  it('keeps resource tabs borderless in both workbench.css and resource-workspace.css', () => {
    const wbTab = ruleBody(workbenchCss, '.resource-tab');
    const wbActive = ruleBody(workbenchCss, '.resource-tab--active');
    assert.match(wbTab, /border:\s*0;/);
    assert.doesNotMatch(wbTab, /border:\s*1px/);
    assert.match(wbActive, /border:\s*0;/);
    assert.doesNotMatch(wbActive, /border-color:/);

    const rwHeader = ruleBody(resourceCss, '.resource-workspace-header');
    assert.match(rwHeader, /background:\s*var\(--paper-sheet\);/);
    const rwTab = ruleBody(resourceCss, '.resource-workspace-header .resource-tab');
    const rwActive = ruleBody(resourceCss, '.resource-workspace-header .resource-tab--active');
    assert.match(rwTab, /border:\s*0;/);
    assert.match(rwActive, /border:\s*0;/);
    assert.match(rwActive, /background:\s*var\(--segment-active-bg,\s*var\(--paper-raised\)\);/);
    assert.match(resourceCss, /\[data-theme='dark'\] \.resource-workspace-header \.resource-tab--active\s*\{[^}]*background:\s*var\(--control-fill\);[^}]*box-shadow:\s*none;/);
    assert.doesNotMatch(resourceCss, /\.resource-workspace-divider\b/);
  });

  it('styles the search address as a borderless soft slot and cards as Frost v2 raised paper', () => {
    const address = ruleBody(resourceCss, '.resource-address');
    assert.match(address, /border:\s*0;/);
    assert.match(address, /background:\s*var\(--control-fill\);/);
    assert.match(resourceCss, /\.resource-address:focus-within\s*\{[^}]*var\(--ui-focus-color\)/);

    const card = ruleBody(resourceCss, '.resource-launcher-card');
    assert.match(card, /border:\s*1px solid var\(--chrome-hairline\);/);
    assert.match(card, /border-radius:\s*var\(--ui-radius-sheet\);/);
    assert.match(card, /background:\s*var\(--paper-raised\);/);
    assert.match(card, /box-shadow:\s*var\(--shadow-row\);/);

    assert.match(resourceCss, /\.resource-launcher-tools > \.resource-tool \+ \.resource-tool[\s\S]*?border-top:\s*1px solid color-mix\(in srgb, var\(--chrome-hairline\) 75%, transparent\);[\s\S]*?border-radius:\s*0;/);
  });

  it('hosts all five launcher sections inside .resource-launcher-card', () => {
    assert.match(launcherSource, /<section className="resource-launcher-card" aria-label=\{isZh \? '工具' : 'Tools'\}>/);
    assert.match(launcherSource, /<section className="resource-launcher-card" aria-label=\{isZh \? '最近' : 'Recent'\}>/);
    assert.match(searchSource, /className="resource-launcher-card resource-search-results"/);
    assert.match(historySource, /className="resource-launcher-card resource-window-history"/);
    assert.match(draftSource, /className="resource-launcher-card resource-edit-library"/);
  });

  it('formats bare dot directory paths as 当前项目 / Project instead of rendering a literal dot', () => {
    const formatRecentDirectoryLabel = loadFormatRecentDirectoryLabel();
    assert.equal(formatRecentDirectoryLabel('.', true), '当前项目');
    assert.equal(formatRecentDirectoryLabel('./', true), '当前项目');
    assert.equal(formatRecentDirectoryLabel('.\\', true), '当前项目');
    assert.equal(formatRecentDirectoryLabel('', true), '当前项目');
    assert.equal(formatRecentDirectoryLabel('.', false), 'Project');
    assert.equal(formatRecentDirectoryLabel('./', false), 'Project');
    assert.equal(formatRecentDirectoryLabel('./src', true), 'src');
    assert.equal(formatRecentDirectoryLabel('/repo/apps/desktop/', false), 'desktop');
  });
});
