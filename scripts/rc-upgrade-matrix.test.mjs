import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import {
  LEGACY_CROSS_MINOR_BASELINES,
  resolveUpgradeUpdaterVersions,
  runUpgradeMatrix,
} from './rc-upgrade-matrix.mjs';

test('all real tagged upgrade, downgrade, recovery and updater matrix rows pass', { timeout: 60000 }, async () => {
  const report = await runUpgradeMatrix();
  assert.equal(report.ok, true, JSON.stringify(report.checks.filter(row => !row.ok)) + (report.setupError || ''));
  const candidate = readFileSync(new URL('../VERSION', import.meta.url), 'utf8').trim();
  const published = execFileSync('git', ['tag', '--list', `v${candidate.split('-')[0]}-rc.*`], { encoding: 'utf8' })
    .trim().split('\n').filter(ref => /^v\d+\.\d+\.\d+-rc\.\d+$/.test(ref)).map(ref => ref.slice(1));
  const updaterRows = report.checks.filter(row => row.name.endsWith('auto -> GA stable updater graduation'));
  const expectedVersions = new Set([
    ...Array.from({ length: 5 }, (_, i) => `0.1.0-beta.${i + 1}`),
    '0.1.0-rc.55',
    ...published,
    ...(candidate.includes('-') ? [candidate] : []),
  ]);
  assert.equal(report.checks.length, 15 + expectedVersions.size);
  assert.equal(report.tags.length, 6);
  assert.deepEqual(new Set(updaterRows.map(row => row.name.split(' ')[0])), expectedVersions);
  assert.deepEqual(report.crossMinorBaselines, [...LEGACY_CROSS_MINOR_BASELINES]);
  assert.equal(report.fixtureRemoved, true);
  assert.ok(report.tags.every(tag => /^[0-9a-f]{40}$/.test(tag.commit) && tag.sourceFiles.length >= 20 && tag.sourceFiles.every(file => /^[0-9a-f]{64}$/.test(file.sha256))));
});

test('simulated 0.2.0-rc.1 candidate retains 0.1.0-rc.55 and 0.1.0 cross-minor baselines even when v0.2.0-rc.* tags are empty', { timeout: 60000 }, async () => {
  const resolved = resolveUpgradeUpdaterVersions({
    candidateVersion: '0.2.0-rc.1',
    publishedRcVersions: [],
  });
  assert.equal(resolved.releaseBase, '0.2.0');
  assert.ok(resolved.prereleaseGraduationVersions.includes('0.1.0-rc.55'));
  assert.ok(resolved.prereleaseGraduationVersions.includes('0.2.0-rc.1'));
  assert.ok(resolved.allBaselines.includes('0.1.0-rc.55'));
  assert.ok(resolved.allBaselines.includes('0.1.0'));

  const report = await runUpgradeMatrix({ candidateVersionOverride: '0.2.0-rc.1' });
  assert.equal(report.ok, true, JSON.stringify(report.checks.filter(row => !row.ok)) + (report.setupError || ''));
  assert.equal(report.candidateVersion, '0.2.0-rc.1');
  assert.equal(report.releaseBase, '0.2.0');
  assert.ok(report.checks.some(row => row.name === '0.1.0-rc.55 auto -> GA stable updater graduation' && row.ok));
  assert.ok(report.checks.some(row => row.name === '0.2.0-rc.1 auto -> GA stable updater graduation' && row.ok));
  assert.ok(report.checks.some(row => row.name.startsWith('cross-minor baseline 0.1.0-rc.55 -> 0.2.0-rc.1') && row.ok));
  assert.ok(report.checks.some(row => row.name.startsWith('cross-minor baseline 0.1.0 -> 0.2.0-rc.1') && row.ok));
});
