import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import { pairingQr } from './pairingQr.ts';
import {
  MOBILE_APP_DOWNLOAD_URL,
  copyText,
  mobileDownloadAffordances,
  type MobileDownloadPhase,
} from './mobileDownload.ts';

const downloadKeys = [
  'mobileRemote.downloadApp',
  'mobileRemote.downloadTitle',
  'mobileRemote.downloadBackConnect',
  'mobileRemote.downloadBackPair',
  'mobileRemote.downloadScan',
  'mobileRemote.downloadScanHint',
  'mobileRemote.downloadAndroid',
  'mobileRemote.downloadAndroidNote',
  'mobileRemote.downloadIos',
  'mobileRemote.downloadIosNote',
  'mobileRemote.downloadQrLabel',
  'mobileRemote.downloadCopy',
  'mobileRemote.downloadCopied',
  'mobileRemote.downloadOpenBrowser',
  'mobileRemote.appTitle',
  'mobileRemote.appBody',
  'mobileRemote.downloadQrShow',
  'mobileRemote.downloadQrHide',
  'mobileRemote.downloadOpenPage',
  'mobileRemote.downloadSettingsTitle',
  'mobileRemote.downloadSettingsBody',
] as const;

test('手机端下载地址固定指向官网锚点，二维码只编码这个地址', () => {
  assert.equal(MOBILE_APP_DOWNLOAD_URL, 'https://ly-ccx.github.io/Peer-Agent/#download-mobile');
  const drawing = pairingQr(MOBILE_APP_DOWNLOAD_URL);
  assert.ok(drawing.size > 21);
  assert.match(drawing.path, /^M/);
  assert.ok(drawing.path.length > 40);
});

test('未开启、已开启和下载子视图各自最多一个下载入口', () => {
  const phases: MobileDownloadPhase[] = ['off', 'connect', 'download', 'loading'];
  for (const phase of phases) {
    const row = mobileDownloadAffordances(phase);
    assert.equal(row.view, phase);
    assert.ok(row.cardDownload + row.footerDownload <= 1);
  }
  assert.deepEqual(mobileDownloadAffordances('off'), { view: 'off', cardDownload: 1, footerDownload: 0 });
  assert.deepEqual(mobileDownloadAffordances('connect'), { view: 'connect', cardDownload: 0, footerDownload: 1 });
  assert.deepEqual(mobileDownloadAffordances('download'), { view: 'download', cardDownload: 0, footerDownload: 0 });
  assert.deepEqual(mobileDownloadAffordances('loading'), { view: 'loading', cardDownload: 0, footerDownload: 0 });
});

test('复制失败时不抛出，无焦点时退回本地复制', async () => {
  const host = globalThis as { navigator?: Navigator; document?: Document };
  const previousNavigator = host.navigator;
  const previousDocument = host.document;
  const calls: string[] = [];
  Object.defineProperty(host, 'navigator', {
    configurable: true,
    value: { clipboard: { writeText: async () => { throw new Error('unfocused'); } } },
  });
  Object.defineProperty(host, 'document', {
    configurable: true,
    value: {
      createElement: () => ({ value: '', style: {}, setAttribute() {}, select() {}, remove() {} }),
      body: { append() {} },
      execCommand: (command: string) => { calls.push(command); return true; },
    },
  });
  try {
    assert.equal(await copyText(MOBILE_APP_DOWNLOAD_URL), true);
    assert.deepEqual(calls, ['copy']);
    Object.defineProperty(host, 'document', {
      configurable: true,
      value: {
        createElement: () => { throw new Error('unavailable'); },
        body: {},
        execCommand: () => false,
      },
    });
    assert.equal(await copyText(MOBILE_APP_DOWNLOAD_URL), false);
  } finally {
    if (previousNavigator === undefined) delete host.navigator;
    else Object.defineProperty(host, 'navigator', { configurable: true, value: previousNavigator });
    if (previousDocument === undefined) delete host.document;
    else Object.defineProperty(host, 'document', { configurable: true, value: previousDocument });
  }
});

test('中英文下载文案都有译文，浮层把下载态放进定位依赖', () => {
  const zh = createI18n('zh-CN');
  const en = createI18n('en-US');
  const sharedNames = new Set(['mobileRemote.downloadAndroid', 'mobileRemote.downloadIos']);
  for (const key of downloadKeys) {
    assert.notEqual(zh.t(key), key, key);
    assert.notEqual(en.t(key), key, key);
    if (!sharedNames.has(key)) assert.notEqual(zh.t(key), en.t(key), key);
  }
  assert.equal(zh.t('mobileRemote.downloadApp'), '下载手机端');
  assert.equal(zh.t('mobileRemote.downloadCopied'), '已复制');
  assert.equal(en.t('mobileRemote.downloadCopied'), 'Copied');
  assert.equal(en.t('mobileRemote.appTitle'), 'Peer Mobile App');
  assert.match(zh.t('mobileRemote.appBody'), /TestFlight 筹备中/);
  assert.match(zh.t('mobileRemote.downloadIosNote'), /TestFlight 筹备中/);
  assert.match(en.t('mobileRemote.downloadOpenBrowser'), /browser/i);
  const popover = readFileSync(new URL('../../../project-agent/MobileRemotePopover.tsx', import.meta.url), 'utf8');
  const view = readFileSync(new URL('./mobileDownloadView.tsx', import.meta.url), 'utf8');
  assert.match(popover, /livePair, downloadOpen\]/);
  assert.match(popover, /mobileDownloadAffordances\(downloadPhase\)/);
  assert.match(popover, /name="download"/);
  assert.match(view, /name="chevronLeft"/);
  assert.match(view, /name="externalLink"/);
  assert.match(view, /name="copy"/);
  assert.match(view, /1_500/);
  assert.doesNotMatch(popover, /←|↗/);
  assert.doesNotMatch(view, /←|↗/);
});
