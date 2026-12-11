import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const read = (relativePath: string) => readFileSync(new URL(relativePath, import.meta.url), 'utf8');

function rule(css: string, selector: string) {
  const start = css.indexOf(selector);
  assert.notEqual(start, -1, `missing selector: ${selector}`);
  const open = css.indexOf('{', start);
  const close = css.indexOf('}', open);
  return css.slice(open + 1, close);
}

function assertCanonicalRowTitle(body: string, label: string) {
  assert.match(body, /font-size:\s*(?:0?\.875rem|var\(--ui-font-body\))/, `${label} font-size`);
  assert.match(body, /font-weight:\s*600\b/, `${label} font-weight`);
  assert.match(body, /line-height:\s*1\.4\b/, `${label} line-height`);
  assert.match(body, /color:\s*var\(--graphite-base\)/, `${label} color`);
}

function assertCanonicalRowHelp(body: string, label: string) {
  assert.match(body, /font-size:\s*var\(--settings-help-size/, `${label} font-size`);
  assert.match(body, /font-weight:\s*400\b/, `${label} font-weight`);
  assert.match(body, /line-height:\s*1\.55\b/, `${label} line-height`);
  assert.match(body, /color:\s*var\(--settings-help-color/, `${label} color`);
}

test('global assistant preference rows share the canonical general setting row heading and label contract', () => {
  const globalBotRows = read('../project-agent/GlobalBotPreferenceRows.tsx');
  const generalPanel = read('../app/components/GeneralPanel.tsx');
  const busMute = read('../project-agent/bot-bus/BusMuteSetting.tsx');
  const frost = read('../ui/settings/frost-settings.css');
  const botDrawer = read('../project-agent/styles/bot-drawer.css');

  assert.match(generalPanel, /<GlobalBotPreferenceRows i18n=\{i18n\} \/>/);
  assert.match(generalPanel, /<div className="general-setting-row">[\s\S]*?<div className="general-setting-copy">[\s\S]*?<h3>\{i18n\.t\('settings\.bots\.proactivity'\)\}<\/h3>/);
  assert.match(generalPanel, /<div className="general-setting-row general-quiet-setting">[\s\S]*?<div className="general-setting-copy">[\s\S]*?<h3>\{i18n\.t\('settings\.bots\.quietHours'\)\}<\/h3>/);

  assert.match(
    globalBotRows,
    /className=\{drawer \? 'bot-settings-row bot-settings-toggle-row' : 'general-setting-row'\}/,
  );
  assert.match(
    globalBotRows,
    /\{drawer \? <label htmlFor=\{controlId\}>\{control\.label\}<\/label> : <h3><label htmlFor=\{controlId\}>\{control\.label\}<\/label><\/h3>\}/,
  );
  assert.match(
    busMute,
    /variant === 'general' \? <h3><label htmlFor=\{id\}>\{title\}<\/label><\/h3>/,
  );

  assertCanonicalRowTitle(rule(frost, '.settings-content .general-setting-copy h3 {'), '.general-setting-copy h3');
  assertCanonicalRowTitle(rule(frost, '.settings-content .general-setting-copy > label {'), '.general-setting-copy > label');
  assertCanonicalRowHelp(rule(frost, '.settings-content .general-setting-copy p {'), '.general-setting-copy p');
  assert.match(rule(frost, '.settings-content .general-setting-copy h3 > label {'), /font:\s*inherit/);

  // Drawer styles must never leak gap/hover overrides onto global settings rows.
  assert.doesNotMatch(botDrawer, /\.global-bot-preferences\s+\.general-setting-row\b/);
});

test('all swept global settings pages unify setting row titles and descriptions to the Frost v2 3-tier scale', () => {
  const frost = read('../ui/settings/frost-settings.css');
  const settingsPage = read('../styles/settings-page.css');
  const personalization = read('../app/components/personalization.css');
  const provider = read('../app/components/provider-settings.css');
  const routing = read('../app/components/settings/model-routing.css');
  const security = read('../app/components/settings/security-connectivity.css');

  // General Git SettingsRow (.ui-settings-copy)
  assertCanonicalRowTitle(rule(frost, '.settings-content .ui-settings-copy label {'), '.ui-settings-copy label');
  assertCanonicalRowHelp(rule(frost, '.settings-content .ui-settings-copy p {'), '.ui-settings-copy p');

  // Appearance
  assertCanonicalRowTitle(rule(frost, '.settings-content .appearance-settings-row-title {'), '.appearance-settings-row-title');

  // Personalization / Personal Memory
  assert.match(rule(personalization, '.settings-memory-header h2 {'), /font-size:\s*13px/);
  assert.match(rule(personalization, '.settings-memory-header h2 {'), /font-weight:\s*620/);
  assertCanonicalRowTitle(
    rule(personalization, '.settings-content .settings-user-memory .bot-memory-setting-row > div > span {'),
    '.settings-user-memory .bot-memory-setting-row > div > span',
  );
  assertCanonicalRowHelp(
    rule(personalization, '.settings-content .settings-user-memory .bot-memory-setting-row .bot-drawer-note {'),
    '.settings-user-memory .bot-memory-setting-row .bot-drawer-note',
  );

  // Shortcuts
  assertCanonicalRowTitle(rule(settingsPage, '.shortcut-description strong,'), '.shortcut-description strong');
  assertCanonicalRowHelp(rule(settingsPage, '.shortcut-description span {'), '.shortcut-description span');

  // Providers (Fallback vision)
  assertCanonicalRowTitle(rule(frost, '.settings-content .llm-fallback-vision-copy strong {'), 'frost fallback vision strong');
  assertCanonicalRowTitle(rule(provider, '.llm-fallback-vision-copy strong {'), 'provider fallback vision strong');
  assertCanonicalRowHelp(rule(provider, '.llm-fallback-vision-help {'), 'provider fallback vision help');

  // Model Routing (toggle strip + role rows)
  assertCanonicalRowTitle(rule(routing, '.routing-prefer-copy-title {'), '.routing-prefer-copy-title');
  assertCanonicalRowTitle(rule(routing, '.routing-role-name {'), '.routing-role-name');
  assertCanonicalRowHelp(rule(routing, '.routing-prefer-copy-desc {'), '.routing-prefer-copy-desc');
  assertCanonicalRowHelp(rule(routing, '.routing-role-desc {'), '.routing-role-desc');

  // Security & Permissions + Mobile Remote Access
  assertCanonicalRowTitle(rule(security, '.security-row-main h3 {'), '.security-row-main h3');
  assertCanonicalRowHelp(rule(security, '.security-row-main p {'), '.security-row-main p');
  assert.doesNotMatch(rule(security, '.security-page .peer-switch {'), /width:\s*36px/);

  // Legacy Remote Access toggle row
  assertCanonicalRowTitle(rule(frost, '.settings-content .remote-access-enable h3 {'), '.remote-access-enable h3');
  assertCanonicalRowHelp(rule(frost, '.settings-content .remote-access-enable p {'), '.remote-access-enable p');
});

test('bot drawer setting rows share unified compact typography across tabs without distorted switch sizing', () => {
  const botSettings = read('../project-agent/styles/bot-settings.css');
  const botDrawer = read('../project-agent/styles/bot-drawer.css');

  const rowRule = rule(botSettings, '.bot-drawer-body .bot-settings-row {');
  assert.match(rowRule, /font-size:\s*var\(--ui-font-control\)/);
  assert.match(rowRule, /font-weight:\s*600/);
  assert.match(rowRule, /line-height:\s*1\.4/);

  const memoryTitle = rule(botSettings, '.bot-drawer-body .bot-memory-setting-row > div > span {');
  assert.match(memoryTitle, /font-size:\s*var\(--ui-font-control\)/);
  assert.match(memoryTitle, /font-weight:\s*600/);
  assert.match(memoryTitle, /line-height:\s*1\.4/);

  const memorySwitch = rule(botDrawer, '.bot-drawer-body .bot-memory-setting-row .peer-switch {');
  assert.doesNotMatch(memorySwitch, /min-height:\s*32px/);
});
