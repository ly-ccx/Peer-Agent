import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import type { RemoteAccessDevice, RemoteAccessStatus } from '@peer-agent/protocol';
import {
  formatPairingCode,
  onlineDeviceCount,
  pickPendingConfirmation,
  placeMobileRemotePopover,
  remoteStatusSummary,
  sidebarRemoteDot,
  type RemoteSummaryKind,
} from './mobileRemotePopoverState.ts';

function status(patch: Partial<RemoteAccessStatus> = {}): RemoteAccessStatus {
  return {
    ok: true,
    enabled: false,
    revision: 1,
    lanDiscoveryEnabled: false,
    lanAdvertising: false,
    relayUrl: null,
    relayRoutesReady: 0,
    relayCleanupPending: 0,
    directEndpoints: [],
    directBindAddress: null,
    lanListener: null,
    directListener: null,
    candidateEndpoints: [],
    hostId: 'host',
    hostDisplayName: 'Mac',
    hostEd25519PubKey: 'pub',
    deviceCount: 0,
    activeConnections: [],
    pendingConfirmations: [],
    ...patch,
  };
}

function device(activeConnections: number): RemoteAccessDevice {
  return {
    deviceId: `device-${activeConnections}`,
    deviceName: 'Phone',
    pairedAtMs: 1,
    lastActiveAtMs: 1,
    channel: 'lan',
    activeConnections,
  };
}

const phraseKey = {
  off: 'mobileRemote.statusOff',
  pending: 'mobileRemote.statusPending',
  lan: 'mobileRemote.statusLan',
  relay: 'mobileRemote.statusRelay',
  online: 'mobileRemote.statusOnline',
} as const;

function phrases(locale: 'zh-CN' | 'en-US') {
  const i18n = createI18n(locale);
  return (kind: RemoteSummaryKind, count?: number) => i18n.t(phraseKey[kind], { count: count ?? 0 });
}

test('底栏状态点覆盖未开启、已开启未就绪、就绪或在线、以及 6 位待确认', () => {
  assert.equal(sidebarRemoteDot(undefined), 'none');
  assert.equal(sidebarRemoteDot(status({ enabled: false, lanListener: '127.0.0.1:1' })), 'none');
  assert.equal(sidebarRemoteDot(status({ enabled: true })), 'none');
  assert.equal(sidebarRemoteDot(status({
    enabled: true,
    candidateEndpoints: [{ kind: 'lanMdns', service: '_peer._tcp' }],
  })), 'ok');
  assert.equal(sidebarRemoteDot(status({ enabled: true }), [device(1)]), 'ok');
  assert.equal(sidebarRemoteDot(status({ enabled: true }), [device(0)]), 'none');
  assert.equal(sidebarRemoteDot(status({
    enabled: true,
    candidateEndpoints: [{ kind: 'lanMdns', service: '_peer._tcp' }],
    pendingConfirmations: [{ confirmationId: 'c1', pairingId: 'p1', fingerprint: '482917', channel: 'lan' }],
  }), [device(1)]), 'warn');
});

test('只收下启用后的 6 位确认码，并格式化成两段', () => {
  const pending = [
    { confirmationId: 'short', pairingId: 'p1', fingerprint: '48291', channel: 'lan' as const },
    { confirmationId: 'long', pairingId: 'p1', fingerprint: '4829171', channel: 'lan' as const },
    { confirmationId: 'words', pairingId: 'p1', fingerprint: 'abcdef', channel: 'lan' as const },
    { confirmationId: 'other', pairingId: 'p2', fingerprint: '111222', channel: 'lan' as const },
    { confirmationId: 'match', pairingId: 'p1', fingerprint: '482917', channel: 'lan' as const },
  ];
  const enabled = status({ enabled: true, pendingConfirmations: pending });
  assert.equal(pickPendingConfirmation(status({ pendingConfirmations: pending })), undefined);
  assert.equal(pickPendingConfirmation(enabled)?.confirmationId, 'other');
  assert.equal(pickPendingConfirmation(enabled, { pairingId: 'p1' })?.fingerprint, '482917');
  assert.equal(pickPendingConfirmation(enabled, { pairingId: 'p1', acceptedId: 'match' }), undefined);
  assert.equal(pickPendingConfirmation(enabled, { pairingId: 'p1', dismissedIds: new Set(['match']) }), undefined);
  assert.equal(formatPairingCode('482917'), '482 · 917');
  assert.equal(formatPairingCode('48291'), '48291');
  assert.equal(formatPairingCode('482 917'), '482 917');
});

test('状态摘要区分零网络、待确认、局域网、中继和在线数', () => {
  const zh = phrases('zh-CN');
  const en = phrases('en-US');
  const offline = [device(0)];
  const online = [device(1), device(0), device(2)];
  assert.equal(onlineDeviceCount(status(), online), 2);
  assert.equal(remoteStatusSummary(undefined, online, zh), '未开启 · 零网络监听');
  assert.equal(remoteStatusSummary(status({ enabled: false, lanListener: '0.0.0.0:9' }), online, en), 'Off · No network listener');
  assert.equal(remoteStatusSummary(status({ enabled: true }), offline, zh), '局域网直连就绪');
  assert.equal(remoteStatusSummary(status({ enabled: true }), online, en), 'LAN direct connection ready · 2 online');
  assert.equal(remoteStatusSummary(status({ enabled: true, relayUrl: 'wss://relay.example' }), online, zh), '局域网 + 加密中继就绪 · 2 台在线');
  const pending = status({
    enabled: true,
    relayUrl: 'wss://relay.example',
    pendingConfirmations: [{ confirmationId: 'c1', pairingId: 'p1', fingerprint: '482917', channel: 'relay' }],
  });
  assert.equal(remoteStatusSummary(pending, online, zh), '收到手机扫码请求 · 待确认');
  assert.equal(remoteStatusSummary(pending, online, en), 'Phone scan received · Confirm the code');
});

test('浮层夹在视口内，窄宽度不超过 372 且保留 12px 边距', () => {
  const anchored = placeMobileRemotePopover({
    triggerLeft: 120, triggerTop: 700, columnLeft: 0, panelWidth: 372, panelHeight: 280,
    viewportWidth: 1280, viewportHeight: 800,
  });
  assert.deepEqual(anchored, { left: 12, top: 411, width: 372 });
  const narrow = placeMobileRemotePopover({
    triggerLeft: 20, triggerTop: 40, panelWidth: 372, panelHeight: 500,
    viewportWidth: 200, viewportHeight: 180,
  });
  assert.equal(narrow.width, 176);
  assert.equal(narrow.left, 12);
  assert.equal(narrow.top, 12);
  assert.ok(narrow.left + narrow.width <= 200 - 12);
});
