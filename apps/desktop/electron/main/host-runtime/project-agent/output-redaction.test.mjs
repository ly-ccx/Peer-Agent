import assert from 'node:assert/strict';
import test from 'node:test';
import { redactOutputSecrets } from './output-redaction.mjs';

test('shell output keeps descriptive paths and redacts standalone and joined keys', () => {
  const paths = 'apps/desktop/task-workspace-panel-view.tsx PeerAgent/task-440-handoff-card-upgrade';
  assert.equal(redactOutputSecrets(paths), paths);
  assert.equal(redactOutputSecrets('ask-abcdefghijklmnopqrst sk-ant-a1b2c3d4e5f6g7h8'),
    'a[REDACTED_API_KEY] [REDACTED_API_KEY]');
});
