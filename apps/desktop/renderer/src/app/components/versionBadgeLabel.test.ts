import assert from 'node:assert/strict';
import test from 'node:test';
import { versionBadgeLabel } from './versionBadgeLabel.ts';

test('version labels preserve the package version in one line', () => {
  for (const version of ['0.1.0', '0.1.0-rc.5', '0.1.0-rc.999', '0.1.0-beta.12', '2.0.0-alpha.1', '2.0.0+build.4']) {
    assert.equal(versionBadgeLabel(version), `v${version}`);
  }
});
