import assert from 'node:assert/strict';
import test from 'node:test';
import { formatByteSize, formatEta, formatSpeed, formatTransferPair } from './formatUpdateTransfer.ts';

const KB = 1024;
const MB = KB * KB;
const GB = MB * KB;

test('sizes and mixed-unit transfers preserve binary thresholds and localized partial counts', () => {
  assert.equal(formatByteSize(0), '1 KB');
  assert.equal(formatByteSize(511), '1 KB');
  assert.equal(formatByteSize(1.6 * KB), '2 KB');
  assert.equal(formatByteSize(MB), '1.0 MB');
  assert.equal(formatByteSize(48.2 * MB), '48.2 MB');
  assert.equal(formatByteSize(1.24 * GB), '1.24 GB');
  assert.equal(formatByteSize(Infinity), null);
  assert.equal(formatTransferPair(48.2 * MB, 126.4 * MB), '48.2 / 126.4 MB');
  assert.equal(formatTransferPair(512 * KB, 126.4 * MB), '512 KB / 126.4 MB');
  assert.equal(formatTransferPair(48.2 * MB, 0), '已下载 48.2 MB');
  assert.equal(formatTransferPair(48.2 * MB, undefined, 'en-US'), '48.2 MB downloaded');
  assert.equal(formatTransferPair(undefined, MB), null);
});

test('speed and ETA are shown only inside their useful ranges', () => {
  assert.equal(formatSpeed(KB - 1), null);
  assert.equal(formatSpeed(6.4 * MB), '6.4 MB/s');
  assert.equal(formatSpeed(511.6 * KB), '512 KB/s');
  assert.equal(formatEta(48.2 * MB, 126.4 * MB, 6.4 * MB, 'zh-CN'), '剩余约 12 秒');
  assert.equal(formatEta(48.2 * MB, 126.4 * MB, 6.4 * MB, 'en-US'), '~12s left');
  assert.equal(formatEta(0, 130 * MB, MB, 'zh-CN'), '剩余约 2 分 10 秒');
  assert.equal(formatEta(0, 130 * MB, MB, 'en-US'), '~2m 10s left');
  assert.equal(formatEta(0, 60 * MB, MB, 'zh-CN'), '剩余约 1 分');
  assert.equal(formatEta(0, 3600 * MB, MB, 'en-US'), '~60m left');
  assert.equal(formatEta(0, 3601 * MB, MB, 'en-US'), null);
  assert.equal(formatEta(0, KB, MB, 'zh-CN'), null);
  assert.equal(formatEta(0, MB, 512, 'zh-CN'), null);
});
