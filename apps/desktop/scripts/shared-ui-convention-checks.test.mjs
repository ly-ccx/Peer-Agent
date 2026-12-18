import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { seedUiAutomation, seedSharedUiFixture, sharedUiShots } from './shared-ui-convention-checks.mjs';

test('UI fixtures persist a paused receipt and an actual renamed Git file', t => {
  const home = mkdtempSync(path.join(os.tmpdir(), 'peer-ui-fixture-test-'));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const fixture = seedSharedUiFixture({ home });
  seedUiAutomation({ home, workspacePath: fixture.workspacePath });
  const def = JSON.parse(readFileSync(path.join(home, 'automations', 'definitions', 'rc-ui-conventions.json'), 'utf8'));
  const run = JSON.parse(readFileSync(path.join(home, 'automations', 'runs', 'rc-ui-conventions-receipt.json'), 'utf8'));
  assert.equal(def.status, 'paused');
  assert.ok(run.receipt.previousSummary);
  assert.match(execFileSync('git', ['-C', fixture.workspacePath, 'diff', '--find-renames', fixture.baseCommit, 'HEAD'], { encoding: 'utf8' }), /rename to new-name.ts/);
  const image = readFileSync(path.join(fixture.workspacePath, 'preview.png'));
  assert.equal(image.readUInt32BE(16), 320);
  assert.equal(image.readUInt32BE(20), 180);
  assert.equal(new Set(sharedUiShots).size, 18);
});
