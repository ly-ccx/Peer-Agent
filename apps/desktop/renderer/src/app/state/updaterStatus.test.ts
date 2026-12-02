import assert from 'node:assert/strict';
import test from 'node:test';
import type { UpdaterStatus } from '@peer-agent/protocol';
import { reduceUpdaterStatus } from './updaterStatus.ts';

const downloaded: UpdaterStatus = {
  currentVersion: '0.1.0-rc.35',
  channel: 'beta',
  preference: 'auto',
  enabled: true,
  phase: 'downloaded',
  availableVersion: '0.1.0-rc.36',
  percent: 100,
};

test('a late full progress event does not reopen a finished download', () => {
  const next = reduceUpdaterStatus(downloaded, { type: 'download-progress', percent: 100 });
  assert.equal(next, downloaded);
  assert.equal(next.phase, 'downloaded');
});

test('progress before completion still updates the downloading snapshot', () => {
  const next = reduceUpdaterStatus(
    { ...downloaded, phase: 'downloading', percent: 40 },
    { type: 'download-progress', percent: 80 },
  );
  assert.equal(next.phase, 'downloading');
  assert.equal(next.percent, 80);
});

test('download completion is what leaves the progress phase', () => {
  const next = reduceUpdaterStatus(
    { ...downloaded, phase: 'downloading', percent: 100 },
    { type: 'update-downloaded', version: '0.1.0-rc.36' },
  );
  assert.equal(next.phase, 'downloaded');
  assert.equal(next.percent, 100);
});

test('telemetry follows connecting, unknown total, verifying, completion and failure', () => {
  const available = reduceUpdaterStatus({ ...downloaded, phase: 'idle' }, {
    type: 'update-available', version: '0.1.0-rc.36', packageSizeBytes: 1000,
  });
  const connecting = reduceUpdaterStatus(available, {
    type: 'download-progress', percent: 0, downloadStage: 'connecting',
    transferredBytes: 0, totalBytes: 1000, isFallbackFull: false,
  });
  assert.equal(connecting.packageSizeBytes, 1000);
  const transferring = reduceUpdaterStatus(connecting, {
    type: 'download-progress', downloadStage: 'downloading', transferredBytes: 400,
    bytesPerSecond: 1024, isFallbackFull: true,
  });
  assert.equal(transferring.totalBytes, undefined);
  assert.equal(transferring.transferredBytes, 400);
  assert.equal(transferring.bytesPerSecond, 1024);
  assert.equal(transferring.isFallbackFull, true);

  const verifying = reduceUpdaterStatus(transferring, {
    type: 'download-progress', percent: 100, downloadStage: 'verifying',
    transferredBytes: 1000, totalBytes: 1000, bytesPerSecond: undefined,
  });
  assert.equal(verifying.phase, 'downloading');
  assert.equal(verifying.bytesPerSecond, undefined);
  const ready = reduceUpdaterStatus(verifying, { type: 'update-downloaded' });
  assert.equal(ready.totalBytes, 1000);
  assert.equal(ready.packageSizeBytes, 1000);
  assert.equal(ready.phase, 'downloaded');
  assert.equal(reduceUpdaterStatus(ready, { type: 'download-progress', downloadStage: 'connecting' }), ready);

  const failed = reduceUpdaterStatus(transferring, { type: 'error', message: 'timeout' });
  assert.equal(failed.isFallbackFull, undefined);
  assert.equal(failed.transferredBytes, undefined);
  assert.equal(failed.packageSizeBytes, undefined);
  assert.equal(failed.downloadStage, undefined);
  assert.equal(reduceUpdaterStatus(failed, { type: 'download-progress', percent: 42 }), failed);
  assert.equal(reduceUpdaterStatus(failed, {
    type: 'download-progress', percent: 0, downloadStage: 'connecting',
  }).phase, 'downloading');
});
