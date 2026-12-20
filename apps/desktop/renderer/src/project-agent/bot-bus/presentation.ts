import type { I18nRuntime } from '@peer-agent/i18n';
import type { BotBusLease } from '@peer-agent/protocol';

export type BotNames = ReadonlyMap<string, string>;

export function botName(id: string, names: BotNames): string {
  return names.get(id) ?? (id.length > 12 ? id.slice(0, 8) + '…' : id);
}

export function leaseResource(resource: BotBusLease['resource'], i18n: I18nRuntime): string {
  if (typeof resource === 'object') return i18n.t('hostLease.port', { port: resource.local_port });
  switch (resource) {
    case 'gpu_exclusive': return i18n.t('hostLease.gpu');
    case 'heavy_build_slots': return i18n.t('hostLease.build');
    case 'audio_realtime': return i18n.t('hostLease.audio');
  }
}

export function leaseRemaining(lease: BotBusLease, now: number): string {
  const deadline = lease.state === 'draining' ? Math.min(lease.drainUntil, lease.expires) : lease.expires;
  const seconds = Math.max(0, Math.ceil((deadline - now) / 1000));
  return [Math.floor(seconds / 60), seconds % 60].map(part => String(part).padStart(2, '0')).join(':');
}

export function busError(code: string, i18n: I18nRuntime): string {
  if (code === 'DAEMON_REQUIRED') return i18n.t('projectAgent.bus.daemonRequired');
  if (code === 'CORE_DISCONNECTED') return i18n.t('projectAgent.bus.disconnected');
  if (code === 'BUS_UNSUPPORTED') return i18n.t('projectAgent.bus.unsupported');
  return i18n.t('projectAgent.bus.failed', { code });
}
