// Synthetic facts used only in the isolated Electron renderer fixture.
export function installSecurityFixtureApi() {
  const uri = 'peer://pair/' + 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-'.repeat(7);
  const host = { ok: true, hostId: 'synthetic-host', revision: 1, enabled: true, lanDiscoveryEnabled: true, lanAdvertising: true,
    lanListener: '192.0.2.20:12345', directListener: null, relayUrl: null, directEndpoints: [], relayRoutesReady: 0,
    pendingConfirmations: [], candidateEndpoints: [{ kind: 'lanMdns', service: '_peer-daemon._tcp.local.' }] };
  const device = { deviceId: 'test-device', deviceName: 'Test phone', activeConnections: 1, channel: 'lan', lastActiveAtMs: Date.now() };
  const policy = { ok: true, revision: 0, policy: { enabled: false, allowed_apps: [], bot_apps: {} },
    helper: { ready: false, preflight: { accessibility: 'unknown', screen_capture: 'unknown' } }, hardBlacklist: { bundlePrefixes: [] } };
  const off = () => () => {};
  const payloads = { preflights: 0, stops: 0, revocations: [], confirmations: [], uri, scanned: false, shortExpiry: false };
  window.fixture = payloads;
  window.peerAgent = {
    computerUseHotkeyStatus: async () => true,
    computerUse: {
      policy: { get: async () => policy },
      preflight: async () => { payloads.preflights++; return { ok: true, preflight: { accessibility: 'granted', screen_capture: 'not_granted' } }; },
      emergencyStop: async () => {
        payloads.stops++;
        if (payloads.stops === 1) throw Error('fixture disconnect');
        return { ok: true, stopGeneration: payloads.stops, quiesced: payloads.stops > 2, budgetMet: payloads.stops > 2, elapsedMs: 13.76 };
      },
    },
    remoteAccessStatus: async () => ({ ...host, pendingConfirmations: payloads.scanned && !payloads.confirmations.length
      ? [{ pairingId: 'test-pairing', confirmationId: 'test-confirmation', channel: 'lan', fingerprint: '482917' }] : [] }),
    remoteAccessListDevices: async () => ({ ok: true, hostId: host.hostId, revision: host.revision,
      devices: payloads.revocations.length ? [] : [device] }),
    remoteAccessCreatePairing: async () => ({ ok: true, pairingId: 'test-pairing', expiresAtMs: Date.now() + (payloads.shortExpiry ? 800 : 60_000), uri }),
    remoteAccessConfirmPairing: async details => { payloads.confirmations.push(details); return { ok: true }; },
    remoteAccessRevokeDevice: async details => { payloads.revocations.push(details); return { ok: true, ...details, revoked: true, relayCleanupPending: false }; },
    onChatStreamNotice: off, onGoalRunnerChanged: off, onShortcutsChanged: off, onConversationChanged: off,
    onConversationsChanged: off, onChatStream: off, onShellTaskNotice: off, onRuntimeLine: off,
    getShortcutStatus: async () => ({ bindings: {}, sendMessage: 'enter' }),
    getClientSession: async () => ({ localAccessLevel: 'ask_before_local' }),
    conversationsGet: async () => null,
    conversationsList: async () => [],
    chatCompactionGet: async () => null,
    chatStreamReattach: async () => null,
    goalRunnerGetState: async () => null,
    getGitWorkspaceStatus: async () => null,
    llmListProviders: async () => [],
  };
}

export const securityFixture = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { ComputerUseActivityContext, ComputerUseEmergencyStop } from './renderer/src/components/computer-use/ComputerUseEmergencyStop.tsx';
import { ComputerUseSettings } from './renderer/src/app/components/settings/ComputerUseSettings.tsx';
import { MobileRemoteAccess } from './renderer/src/app/components/settings/MobileRemoteAccess.tsx';
import './renderer/src/styles.css';

const params = new URLSearchParams(location.search);
const mode = params.get('view');
document.documentElement.dataset.theme = params.get('theme');
document.documentElement.dataset.os = (/Macintosh|Mac OS X/.test(navigator.userAgent)) ? 'macos' : 'linux';
const i18n = createI18n(params.get('lang'));
document.documentElement.lang = i18n.locale;
const activity = mode === 'live' ? { id: 'fixture-session', conversationId: null, windowLabel: 'Figma · peer-ui.fig',
  startedAtMs: Date.now() - 18_000, foregroundLeaseHeld: true, hotkeyRegistered: true } : null;
createRoot(document.getElementById('root')).render(
  mode === 'remote' ? <MobileRemoteAccess i18n={i18n} /> :
  mode === 'permissions' ? <article className="security-page"><ComputerUseSettings i18n={i18n} /></article> :
  <ComputerUseActivityContext.Provider value={activity}>
    <ComputerUseEmergencyStop i18n={i18n} conversationId={null} />
  </ComputerUseActivityContext.Provider>
);
`;
