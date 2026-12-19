import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const source = readFileSync(new URL('./SettingsPage.tsx', import.meta.url), 'utf8');
const css = readFileSync(new URL('../../styles/settings-page.css', import.meta.url), 'utf8');

test('settings header back control includes the title in the same button', () => {
  assert.match(
    source,
    /<button type="button" onClick=\{\(\) => navigate\(onBack\)\} aria-label=\{i18n\.t\('app\.settings'\)\} data-overlay-autofocus>[\s\S]*?<strong>\{i18n\.t\('app\.settings'\)\}<\/strong>\s*<\/button>/,
  );
  assert.doesNotMatch(source, /<\/button>\s*<strong>\{i18n\.t\('app\.settings'\)\}<\/strong>/);
  assert.match(css, /\.settings-nav-header button \{[\s\S]*gap:\s*var\(--space-2\)/);
  assert.match(css, /\.settings-nav-header button \{[\s\S]*-webkit-app-region:\s*no-drag/);
});

test('native titlebar and header are fixed above the only navigation scrollport', () => {
  assert.match(source, /className="settings-nav-safe-area"[\s\S]*className="settings-nav-fixed"[\s\S]*className="settings-nav-list"/);
  assert.doesNotMatch(source, /\bautoFocus\s*[={]/);
  assert.match(css, /data-os='darwin'\]\s+\.settings-nav-safe-area\s*\{\s*flex-basis: 42px/);
  assert.match(css, /\.settings-nav-list\s*\{[^}]*min-height: 0;[^}]*overflow-y: auto;/);
});

test('provider and runtime sections mount independently, and Git retains its General anchor', () => {
  const providers = readFileSync(new URL('./LlmSettingsPanel.tsx', import.meta.url), 'utf8');
  const git = readFileSync(new URL('./GitPanel.tsx', import.meta.url), 'utf8');
  assert.doesNotMatch(providers, /\bRuntimeEngines\b/);
  assert.match(source, /section === 'runtimes' \? \(\s*<RuntimeEngines/);
  assert.match(source, /initialSection === 'git'/);
  assert.match(source, /<GeneralPanel[\s\S]*locateGit=\{locateGit\}/);
  assert.match(git, /if \(locate\) anchor\.current\?\.scrollIntoView/);
});

test('legacy rules are shown only when there is saved content, a draft, or a read error', () => {
  const personalization = readFileSync(new URL('./SystemInstructionsPanel.tsx', import.meta.url), 'utf8');
  const legacy = readFileSync(new URL('./settings/LegacyGlobalRules.tsx', import.meta.url), 'utf8');
  assert.match(personalization, /<LegacyGlobalRules i18n=\{i18n\} returnFocusId=\{textareaId\} \/>/);
  assert.match(legacy, /Boolean\(form\.saved\.content\.trim\(\) \|\| form\.dirty \|\| form\.readError\)[\s\S]*if \(!visible\) return null/);
  assert.match(legacy, /'vault.global_rules.set'[\s\S]*expectedRevision: draft.revision/);
});

test('approval deep links keep the original rule identity and revocation returns focus to the filter', () => {
  const approvals = readFileSync(new URL('../../project-agent/workspace/ApprovalRules.tsx', import.meta.url), 'utf8');
  assert.match(source, /<WorkspaceVault[\s\S]*ruleId=\{ruleId\}/);
  assert.match(approvals, /includeRevoked: revoked/);
  assert.match(approvals, /document\.getElementById\('vault-rule-' \+ ruleId\)/);
  assert.match(approvals, /'vault\.rules\.revoke'[\s\S]*ruleId: rule\.id,[\s\S]*expectedRevision: rule\.revision/);
  assert.match(approvals, /historyFilter\.current\?\.querySelector\('button'\)\?\.focus\(\{ preventScroll: true \}\)/);
});

test('settings page no longer imports or renders the retired archived panel', () => {
  assert.doesNotMatch(source, /\bArchivesAndHistoryPanel\b|\bArchivedConversationsPanel\b/);
  assert.doesNotMatch(source, /section === 'archived'|onArchivedConversationsChanged/);
  assert.doesNotMatch(css, /\.archived-conversations?-|settings-archives/);
});
