import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const usageDir = new URL('./', import.meta.url);
const read = (file: string) => readFileSync(new URL(file, usageDir), 'utf8');

function topLevelRules(css: string) {
  return css.replace(/@media[^{]*\{[\s\S]*?\n\}/g, '');
}

function ruleText(css: string, selector: string) {
  const blocks: string[] = [];
  for (const match of css.matchAll(/([^{}]+)\{([^}]*)\}/g)) {
    const selectors = match[1].split(',').map(item => item.trim().replace(/\s+/g, ' '));
    if (selectors.includes(selector)) blocks.push(match[2]);
  }
  assert.ok(blocks.length > 0, `missing rule for ${selector}`);
  return blocks.join('\n');
}

test('usage quota modal sidebar isolates channel scroll and pins multi-line totals footer without clipping', () => {
  const css = read('usage-quota-modal.css');
  const baseCss = topLevelRules(css);

  const modal = ruleText(baseCss, '.usage-quota-modal');
  assert.match(modal, /display:\s*grid/);
  assert.match(modal, /grid-template-rows:\s*minmax\(0,\s*1fr\)/);

  const nav = ruleText(baseCss, '.usage-quota-nav');
  assert.match(nav, /display:\s*flex/);
  assert.match(nav, /flex-direction:\s*column/);
  assert.match(nav, /min-height:\s*0/);
  assert.match(nav, /overflow:\s*hidden/);
  assert.doesNotMatch(nav, /overflow:\s*auto/);

  const navHead = ruleText(baseCss, '.usage-quota-nav-head');
  assert.match(navHead, /flex:\s*none/);

  const navList = ruleText(baseCss, '.usage-quota-nav-list');
  assert.match(navList, /flex:\s*1 1 0/);
  assert.match(navList, /min-height:\s*0/);
  assert.match(navList, /overflow-y:\s*auto/);
  assert.match(navList, /overscroll-behavior:\s*contain/);

  const navRow = ruleText(baseCss, '.usage-quota-modal .usage-quota-nav-row');
  assert.match(navRow, /flex:\s*none/);

  const total = ruleText(baseCss, '.usage-quota-total');
  assert.match(total, /flex:\s*none/);
  assert.match(total, /height:\s*auto/);
  assert.match(total, /border-top:\s*1px solid var\(--chrome-hairline\)/);
  assert.doesNotMatch(total, /overflow:\s*hidden/);
  assert.doesNotMatch(total, /max-height\s*:/);
  assert.doesNotMatch(total, /(?:^|[;\s])height:\s*\d/);

  const totalSub = ruleText(baseCss, '.usage-quota-total-sub');
  assert.match(totalSub, /white-space:\s*normal/);
  assert.match(totalSub, /overflow-wrap:\s*anywhere/);
  assert.match(totalSub, /color:\s*var\(--graphite-soft\)/);
  assert.doesNotMatch(totalSub, /white-space:\s*nowrap/);

  const content = ruleText(baseCss, '.usage-quota-content');
  assert.match(content, /padding:\s*14px 22px var\(--space-5\)/);
  assert.match(content, /overscroll-behavior:\s*contain/);

  const narrowMedia = css.match(/@media\s*\(max-width:\s*600px\)\s*\{([\s\S]*?)\n\}/)?.[1];
  assert.ok(narrowMedia, 'missing @media (max-width: 600px) block');
  assert.match(narrowMedia, /grid-template-rows:\s*auto/);
  assert.match(narrowMedia, /\.usage-quota-nav-list\s*\{[^}]*flex:\s*none[^}]*overflow-y:\s*visible/);

  const tsx = read('UsageQuotaModal.tsx');
  assert.match(tsx, /<div className="usage-quota-nav-head">[\s\S]*?<h2[\s\S]*?className="usage-quota-period"[\s\S]*?selection === 'overview'[\s\S]*?<\/div>\s*<nav className="usage-quota-nav-list"/);
  assert.match(tsx, /<div className="usage-quota-total">[\s\S]*?className="usage-quota-total-sub"/);
});
