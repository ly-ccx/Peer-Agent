import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const shell = readFileSync(new URL('./BotListShell.tsx', import.meta.url), 'utf8');
const badge = readFileSync(new URL('../app/components/VersionBadge.tsx', import.meta.url), 'utf8');
const css = readFileSync(new URL('./styles/bot-list.css', import.meta.url), 'utf8');

test('the new button is in the window toolbar and update status is in the sidebar footer', () => {
  assert.match(shell, /className="bot-brand-copy"[\s\S]*className="bot-brand-name"[\s\S]*variant="bot-subtitle"/);
  assert.match(shell, /className="bot-util-btn bot-new"[\s\S]*className="ws-footer-version"[\s\S]*variant="bot-upgrade"/);
  assert.doesNotMatch(shell, /metadata=\{<VersionBadge/);
  assert.doesNotMatch(shell, /variant="bot-footer"/);
  assert.match(badge, /variant === 'bot-subtitle'/);
  assert.match(badge, /className="sidebar-version-badge bot-version-subtitle\b/);
  assert.match(badge, /className=\{`bot-upgrade/);
  assert.match(badge, /<UpdateProgressRing size="md"/);
  assert.match(badge, /isReady \? \(\s*i18n\.t\('updater\.badge\.install'\)/);
  assert.match(badge, /name=\{isError \? 'warning' : 'arrowDown'\}/);
  assert.match(css, /\.bot-brand-copy\s*\{/);
  assert.match(css, /\.bot-version-subtitle\s*\{/);
  assert.match(css, /\.bot-upgrade\.is-progress\s*\{/);
  assert.match(css, /\.bot-upgrade\.is-install\s*,/);
  assert.doesNotMatch(css, /conic-gradient/);
  assert.doesNotMatch(css, /\.bot-column-footer \.sidebar-version-badge/);
});
