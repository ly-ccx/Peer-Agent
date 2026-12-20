import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const shell = readFileSync(new URL('./BotListShell.tsx', import.meta.url), 'utf8');
const tools = readFileSync(new URL('./BotSidebarTools.tsx', import.meta.url), 'utf8');
const badge = readFileSync(new URL('../app/components/VersionBadge.tsx', import.meta.url), 'utf8');
const css = readFileSync(new URL('./styles/bot-list.css', import.meta.url), 'utf8');

test('the toolbar keeps New and the slim footer owns the version and updater', () => {
  assert.match(shell, /<BotSidebarTools\b[^>]*onCreate=\{openNewBot\}/s);
  assert.match(tools, /onClick=\{onCreate\}/);
  const footer = shell.match(/<footer className="bot-column-footer">([\s\S]*?)<\/footer>/)?.[1] ?? '';
  assert.match(footer, /className="ws-footer-version"[\s\S]*variant="bot-subtitle"[\s\S]*variant="bot-upgrade"/);
  assert.match(badge, /className="bot-version-subtitle" title=\{version\}>\{version\}/);
  assert.match(badge, /className=\{`bot-upgrade/);
  assert.match(badge, /<UpdateProgressRing size="md"/);
  assert.match(badge, /isReady \? \(\s*i18n\.t\('updater\.badge\.install'\)/);
  assert.match(badge, /i18n\.t\('updater\.modal\.update'\)/);
  assert.match(css, /\.bot-version-subtitle\s*\{/);
  assert.match(css, /\.bot-upgrade\.is-progress\s*\{/);
  assert.doesNotMatch(css, /conic-gradient/);
});
