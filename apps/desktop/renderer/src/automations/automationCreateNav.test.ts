import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

const centerUrl = new URL('./AutomationCenter.tsx', import.meta.url);
const shellUrl = new URL('../project-agent/BotListShell.tsx', import.meta.url);

test('Automation list "New" jumps to chat new-task home via onCreateNew', async () => {
  const [center, shell, i18n] = await Promise.all([
    readFile(centerUrl, 'utf8'),
    readFile(shellUrl, 'utf8'),
    readFile(new URL('./automationI18n.ts', import.meta.url), 'utf8'),
  ]);

  assert.match(center, /readonly onCreateNew\?: \(\) => void;/);
  assert.match(center, /setCreateOptions\(false\); onCreateNew\(\)/);
  assert.match(center, /setCreateOptions\(false\); openEditor\(\)/);
  assert.match(center, /copy\.newAutomation/);
  assert.match(center, /copy\.createAutomation/);

  // Editing an existing automation still uses the local editor path.
  assert.match(center, /onEdit=\{\(\) => openEditor\(selected\.definition\)\}/);

  assert.match(shell, /onCreateNew=\{\(\) => \{ closeDirectory\(\); openTaskConversation\(\{draft:getAutomationCopy\(isZh\)\.chatDraftTemplate\}\); \}\}/);

  assert.match(i18n, /chatDraftTemplate: `Let's set up a scheduled task together/);
  assert.match(i18n, /chatDraftTemplate: `帮我设置一个定时任务/);
});
