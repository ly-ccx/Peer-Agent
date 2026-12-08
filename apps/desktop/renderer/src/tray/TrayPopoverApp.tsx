import { generateAvatar, type BotAvatar as BotAvatarModel } from '@peer-agent/protocol';
import { createI18n } from '@peer-agent/i18n';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { clientApi } from '../clientApi';
import { BotAvatar } from '../project-agent/BotAvatar';
import './tray-popover.css';

type TrayBot = {
  readonly workspaceId: string;
  readonly name: string;
  readonly avatar?: { readonly kind?: string } | null;
  readonly summary?: string;
  readonly mood?: string;
};

type TraySnapshot = {
  readonly locale?: string;
  readonly needsYouCount?: number;
  readonly workingCount?: number;
  readonly needsYou?: readonly TrayBot[];
  readonly working?: readonly TrayBot[];
  readonly automation?: { readonly activeCount?: number; readonly globallyPaused?: boolean };
};

const EMPTY_SNAPSHOT: TraySnapshot = {
  locale: 'zh-CN',
  needsYou: [],
  working: [],
  needsYouCount: 0,
  workingCount: 0,
  automation: { activeCount: 0, globallyPaused: false },
};

function catAvatar(avatar: TrayBot['avatar'], workspaceId: string): BotAvatarModel {
  if (avatar && avatar.kind === 'generated') return avatar as BotAvatarModel;
  return generateAvatar(workspaceId);
}

function moodOf(mood: string | undefined) {
  return mood === 'needs_you' || mood === 'working' ? mood : 'idle';
}

export function TrayPopoverApp() {
  const [snapshot, setSnapshot] = useState<TraySnapshot>(EMPTY_SNAPSHOT);
  const panelRef = useRef<HTMLElement | null>(null);
  const i18n = createI18n(snapshot.locale);
  const t = i18n.t;
  const needs = snapshot.needsYou ?? [];
  const working = snapshot.working ?? [];
  const needsCount = Number(snapshot.needsYouCount) || 0;
  const workingCount = Number(snapshot.workingCount) || working.length;
  const activeCount = Number(snapshot.automation?.activeCount) || 0;
  const paused = snapshot.automation?.globallyPaused === true;

  useLayoutEffect(() => {
    document.documentElement.dataset.surface = 'tray-popover';
    return () => {
      delete document.documentElement.dataset.surface;
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    void clientApi.traySnapshot().then((next) => {
      if (!cancelled && next) setSnapshot(next);
    }).catch(() => {});
    const unsubscribe = clientApi.onTraySnapshotChanged((next) => {
      if (!cancelled && next) setSnapshot(next);
    });
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, []);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') void clientApi.trayAct({ action: 'dismiss' });
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  useLayoutEffect(() => {
    const node = panelRef.current;
    if (!node) return undefined;
    const report = () => clientApi.trayLayout({ height: Math.min(460, Math.ceil(node.scrollHeight)) });
    report();
    const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(report) : null;
    observer?.observe(node);
    return () => observer?.disconnect();
  }, [snapshot]);

  const headline = needsCount > 0 && workingCount > 0
    ? t('tray.headline.both', { needs: needsCount, working: workingCount })
    : needsCount > 0
      ? t('tray.headline.needs', { count: needsCount })
      : workingCount > 0
        ? t('tray.headline.working', { count: workingCount })
        : t('tray.headline.idle');

  return (
    <section className="tray-popover" ref={panelRef} role="dialog" aria-label="Peer Agent">
      <header className="tray-popover-header">
        <BotAvatar avatar={generateAvatar('peer')} label="Peer" workspaceId="peer" animate={false} />
        <div className="tray-popover-copy">
          <strong>Peer Agent</strong>
          <span>{headline}</span>
        </div>
        <button type="button" className="tray-popover-open" onClick={() => void clientApi.trayAct({ action: 'open-main' })}>
          {t('tray.openMain')}
        </button>
      </header>
      {needs.length > 0 && (
        <section className="tray-popover-section" aria-label={t('tray.needsYou')}>
          <h2>{t('tray.needsYou')}</h2>
          {needs.map((bot) => (
            <button
              key={`needs-${bot.workspaceId}`}
              type="button"
              className="tray-popover-row"
              onClick={() => void clientApi.trayAct({ action: 'open-bot', workspaceId: bot.workspaceId })}
            >
              <BotAvatar avatar={catAvatar(bot.avatar, bot.workspaceId)} label={bot.name} workspaceId={bot.workspaceId} mood={moodOf(bot.mood)} animate={false} />
              <span className="tray-popover-row-copy">
                <b>{bot.name}</b>
                {bot.summary ? <span className="tray-popover-summary">{bot.summary}</span> : null}
              </span>
              <i className="tray-popover-dot" aria-hidden="true" />
            </button>
          ))}
        </section>
      )}
      {working.length > 0 && (
        <section className="tray-popover-section" aria-label={t('tray.working')}>
          <h2>{t('tray.working')}</h2>
          {working.map((bot) => (
            <button
              key={`working-${bot.workspaceId}`}
              type="button"
              className="tray-popover-row"
              onClick={() => void clientApi.trayAct({ action: 'open-bot', workspaceId: bot.workspaceId })}
            >
              <BotAvatar avatar={catAvatar(bot.avatar, bot.workspaceId)} label={bot.name} workspaceId={bot.workspaceId} mood="working" animate={false} />
              <span className="tray-popover-row-copy">
                <b>{bot.name}</b>
                {bot.summary ? <span className="tray-popover-summary">{bot.summary}</span> : null}
              </span>
              <i className="tray-popover-dot is-working" aria-hidden="true" />
            </button>
          ))}
        </section>
      )}
      {needs.length === 0 && working.length === 0 && (
        <p className="tray-popover-idle">{t('tray.idleBots')}</p>
      )}
      <section className="tray-popover-section">
        <div className="tray-popover-automation">
          <button type="button" className="tray-popover-automation-open" onClick={() => void clientApi.trayAct({ action: 'open-automations' })}>
            {t('tray.automations', { count: activeCount })}
          </button>
          {activeCount > 0 && (
            <button
              type="button"
              className="tray-popover-quiet"
              onClick={() => void clientApi.trayAct({ action: 'toggle-automations', paused: !paused })}
            >
              {paused ? t('tray.resumeAll') : t('tray.pauseAll')}
            </button>
          )}
        </div>
      </section>
      <footer className="tray-popover-footer">
        <button type="button" onClick={() => void clientApi.trayAct({ action: 'ask-peer' })}>{t('tray.askPeer')}</button>
        <button type="button" onClick={() => void clientApi.trayAct({ action: 'quota' })}>{t('tray.usage')}</button>
        <button type="button" onClick={() => void clientApi.trayAct({ action: 'settings' })}>{t('tray.settings')}</button>
        <button type="button" className="tray-popover-quit" onClick={() => void clientApi.trayAct({ action: 'quit' })}>{t('tray.quit')}</button>
      </footer>
    </section>
  );
}
