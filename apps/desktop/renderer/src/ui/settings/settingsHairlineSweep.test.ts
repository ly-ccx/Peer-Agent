import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const read = (url: string) => readFileSync(new URL(url, import.meta.url), 'utf8');
const frost = read('./frost-settings.css');
const page = read('../../styles/settings-page.css');

function rule(css: string, selector: string) {
  const start = css.indexOf(selector);
  assert.notEqual(start, -1, selector);
  const open = css.indexOf('{', start);
  const close = css.indexOf('}', open);
  return css.slice(open + 1, close);
}

function refusesRowStroke(css: string, selector: string) {
  const body = rule(css, selector);
  assert.doesNotMatch(body, /border-top:\s*(?!0\b)[^;]*solid/);
  assert.doesNotMatch(body, /border-bottom:\s*(?!0\b)[^;]*solid/);
  assert.doesNotMatch(body, /border:\s*1px\s+solid/);
}

test('settings groups are paper cards with unified padding and zero inner row hairlines', () => {
  const group = rule(frost, '.frost-settings-group {');
  assert.match(group, /background:\s*var\(--paper-raised\)/);
  assert.match(group, /border:\s*1px solid var\(--chrome-hairline\)/);
  assert.match(group, /border-radius:\s*var\(--ui-radius-panel\)/);
  assert.match(group, /box-shadow:\s*var\(--shadow-row\)/);
  assert.match(group, /margin:\s*0 0 18px/);
  assert.match(group, /padding:\s*4px 20px 14px/);
  refusesRowStroke(frost, '.settings-content .general-setting-row {');
  refusesRowStroke(frost, '.frost-settings-group > .frost-group-heading {');
  refusesRowStroke(frost, '.settings-content .general-setting-row + .general-setting-row {');
  refusesRowStroke(frost, '.settings-content .appearance-settings-row + .appearance-settings-row {');
  refusesRowStroke(frost, '.settings-content :is(.security-row, .shortcut-row, .archived-conversation-row) + :is(.security-row, .shortcut-row, .archived-conversation-row) {');
  assert.doesNotMatch(page, /\.general-quiet-setting[^{]*\{[^}]*border-top:\s*1px/);
  assert.doesNotMatch(page, /\.shortcut-row[^{]*\{[^}]*border-top:\s*1px/);
  assert.doesNotMatch(page, /\.archived-conversations-list \{[^}]*border-top:\s*1px/);
  assert.match(rule(frost, '.settings-content .general-setting-row:hover {'), /background:\s*transparent/);
  assert.match(rule(page, '.shortcut-row:hover,'), /background:\s*transparent/);
  assert.match(rule(page, '.archived-conversation-row:hover {'), /background:\s*transparent/);
});

test('settings search, time fields and dropdowns use a borderless well', () => {
  const search = rule(page, '.settings-nav-search {');
  assert.match(search, /border:\s*0px\s+solid\s+transparent/);
  assert.match(search, /background:\s*var\(--control-fill\)/);
  assert.doesNotMatch(search, /border:\s*1px\s+solid/);
  assert.match(rule(page, '.settings-nav-search:focus-within {'), /box-shadow:\s*inset 0 0 0 1\.5px var\(--ui-focus-color\)/);

  const time = rule(page, '.general-panel :is(.general-bot-time, .general-time-picker) {');
  assert.match(time, /border:\s*0px\s+solid\s+transparent/);
  assert.match(time, /background:\s*var\(--control-fill\)/);
  assert.match(rule(page, '.general-panel :is(.general-bot-time, .general-time-picker):focus-within {'), /box-shadow:\s*inset 0 0 0 1\.5px var\(--ui-focus-color\)/);

  const trigger = rule(frost, ':is(.settings-content, .bot-drawer-body) .pa-dropdown-trigger,');
  assert.match(trigger, /border:\s*0;/);
  assert.match(trigger, /background:\s*var\(--control-fill\)/);

  const filter = rule(page, '.shortcut-header-actions input {');
  assert.match(filter, /border:\s*0px\s+solid\s+transparent/);
  assert.match(filter, /background:\s*var\(--control-fill\)/);
  const reset = rule(page, '.settings-btn {');
  assert.match(reset, /border:\s*0;/);
  assert.match(reset, /background:\s*var\(--control-fill\)/);
  assert.match(reset, /height:\s*30px/);
  assert.match(rule(page, '.shortcuts-panel kbd {'), /border:\s*0;/);
});

test('section titles use the paper ink and flat pages no longer gap over card margins', () => {
  const heading = rule(frost, '.frost-settings-group > .frost-group-heading h2 {');
  assert.match(heading, /font-size:\s*13px/);
  assert.match(heading, /font-weight:\s*620/);
  assert.match(heading, /color:\s*var\(--graphite-base\)/);
  assert.match(rule(frost, '.settings-content > .settings-flat-page {'), /gap:\s*0/);
  assert.match(rule(frost, '.settings-content > .llm-runtime-engines.settings-flat-page {'), /gap:\s*24px/);
});

test('updates and archived pages preserve paper card gaps, right alignment, segmented track, and neutral actions', () => {
  const updates = read('../../app/components/UpdatesPanel.tsx');
  const archives = read('../../app/components/settings/ArchivesAndHistoryPanel.tsx');
  const usage = read('../../settings/usage-settings.css');
  const routing = read('../../app/components/settings/model-routing.css');

  assert.doesNotMatch(updates, /<SettingsGroup[^>]*className="general-card"/);
  assert.match(updates, /className="updates-action-control"/);
  assert.match(frost, /\.settings-content \.general-card:not\(\.frost-settings-group\)/);
  assert.match(rule(frost, '.settings-content .updates-action-control {'), /justify-content:\s*flex-end/);

  assert.match(archives, /<ChoiceStrip[^>]*className="settings-segmented"/);
  const seg = rule(frost, '.settings-content .ui-choice-strip.settings-segmented {');
  assert.match(seg, /background:\s*var\(--segment-track\)/);
  assert.match(seg, /margin:\s*0 0 16px/);
  assert.match(rule(frost, '.settings-content .ui-choice-strip.settings-segmented > button:is([aria-selected=\'true\'], [aria-checked=\'true\']) {'), /background:\s*var\(--segment-active-bg\)/);

  const restore = rule(page, '.archived-conversation-actions .archived-conversation-restore {');
  assert.doesNotMatch(restore, /azure-seal/);
  assert.match(restore, /color:\s*var\(--graphite-base\)/);
  const archivedBtns = rule(page, '.archived-conversation-actions button {');
  assert.match(archivedBtns, /height:\s*30px/);
  const archivedMeta = rule(page, '.archived-conversation-meta {');
  assert.match(archivedMeta, /font-size:\s*12px/);
  assert.match(archivedMeta, /color:\s*var\(--graphite-soft\)/);
  assert.match(archivedMeta, /margin-top:\s*4px/);

  assert.doesNotMatch(rule(page, '.shortcut-reset {'), /azure-seal/);
  assert.match(rule(routing, '.settings-page .settings-content > .model-routing-panel {'), /gap:\s*0/);
  assert.match(rule(usage, '.usage-filter-bar {'), /border-bottom:\s*0/);
  assert.match(rule(usage, '.usage-diagnostics {'), /border-top:\s*0/);
  assert.match(rule(frost, '.settings-content .settings-permissions .ws-approval-rules {'), /margin:\s*18px 0 0/);
});
