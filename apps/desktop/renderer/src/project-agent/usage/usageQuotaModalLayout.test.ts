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

test('offline quota panel, offline rows, and empty channel ledger follow Frost v2 styling across modal and settings', () => {
  const cardCss = read('quota-channel-card.css');
  const baseCardCss = topLevelRules(cardCss);

  const offlinePanel = ruleText(baseCardCss, '.quota-offline-panel');
  assert.match(offlinePanel, /background:\s*var\(--usage-card,\s*var\(--paper-sunken\)\)/);
  assert.match(offlinePanel, /padding:\s*14px 16px/);
  assert.match(offlinePanel, /border:\s*0/);
  assert.match(offlinePanel, /border-radius:\s*var\(--ui-radius-inset\)/);

  const retryBtn = ruleText(baseCardCss, '.quota-offline-panel .quota-offline-retry');
  assert.match(retryBtn, /min-height:\s*30px/);
  assert.match(retryBtn, /padding:\s*0 12px/);
  assert.match(retryBtn, /border:\s*0/);
  assert.match(retryBtn, /font-size:\s*12px/);
  assert.match(retryBtn, /background:\s*var\(--paper-raised\)/);

  const retryFocus = ruleText(baseCardCss, '.quota-offline-panel button.quota-offline-retry:focus-visible');
  assert.match(retryFocus, /oklch\(from var\(--ui-focus-color\) l 0 h\)/);
  assert.match(retryFocus, /box-shadow:\s*none/);

  const offlineRow = ruleText(baseCardCss, '.quota-offline-list .quota-offline-row');
  assert.match(offlineRow, /min-height:\s*34px/);
  assert.match(offlineRow, /padding:\s*6px 10px/);
  assert.match(offlineRow, /font-size:\s*12\.5px/);
  assert.match(offlineRow, /border:\s*0/);

  const rowFocus = ruleText(baseCardCss, '.quota-offline-list button.quota-offline-row:focus-visible');
  assert.match(rowFocus, /oklch\(from var\(--ui-focus-color\) l 0 h\)/);
  assert.match(rowFocus, /box-shadow:\s*none/);

  const modalCss = topLevelRules(read('usage-quota-modal.css'));
  const ledgerEmpty = ruleText(modalCss, '.usage-quota-ledger-empty');
  assert.match(ledgerEmpty, /min-height:\s*128px/);
  assert.match(ledgerEmpty, /border:\s*0/);
  assert.match(ledgerEmpty, /border-radius:\s*var\(--ui-radius-inset\)/);
  assert.match(ledgerEmpty, /background:\s*var\(--usage-card\)/);

  const cardTsx = read('QuotaChannelCard.tsx');
  assert.match(cardTsx, /export function QuotaOfflinePanel/);
  assert.match(cardTsx, /projectAgent\.usageQuota\.offlineHint/);
  assert.match(cardTsx, /projectAgent\.usageQuota\.checkAgain/);
  assert.match(cardTsx, /projectAgent\.usageQuota\.checkingAgain/);
  assert.match(cardTsx, /<PeerIcon name="refresh"/);

  const modalTsx = read('UsageQuotaModal.tsx');
  assert.match(modalTsx, /<QuotaOfflinePanel/);
  assert.match(modalTsx, /className="usage-quota-ledger-empty"/);
  assert.match(modalTsx, /projectAgent\.usageQuota\.noChannelLedgerHint/);
  assert.match(modalTsx, /~\/\.gemini\/antigravity-cli\/brain/);
  assert.match(modalTsx, /antigravity:\s*'usageAntigravity'/);
  assert.doesNotMatch(modalTsx, /重新检测|Check again/);

  const antigravitySeries = ruleText(modalCss, '.usage-quota-modal [data-series="antigravity"]');
  assert.match(antigravitySeries, /--usage-series:\s*var\(--/);

  const settingsTsx = readFileSync(new URL('../../settings/UsageStatsPanel.tsx', usageDir), 'utf8');
  assert.match(settingsTsx, /<QuotaOfflinePanel/);
  assert.doesNotMatch(settingsTsx, /重新检测|Check again/);
});
