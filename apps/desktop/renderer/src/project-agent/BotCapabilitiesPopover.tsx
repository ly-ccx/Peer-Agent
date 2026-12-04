import type { I18nRuntime } from '@peer-agent/i18n';
import { useEffect, useId, useRef, useState } from 'react';
import { PeerIcon } from '../ui/icons';
import type { BotCapabilitiesState } from './state/useBotCapabilities';
import './styles/bot-capabilities.css';

interface BotCapabilitiesButtonProps {
  readonly mode: 'bot' | 'inherited';
  readonly botName: string;
  readonly readOnlyTask?: boolean;
  readonly capabilities: BotCapabilitiesState;
  readonly i18n: I18nRuntime;
  readonly onOpenDrawerCapabilities?: () => void;
  readonly onOpenGlobalPlugins?: () => void;
  readonly onAdjustOnBot?: () => void;
}

export function BotCapabilitiesButton({
  mode,
  botName,
  readOnlyTask = false,
  capabilities,
  i18n,
  onOpenDrawerCapabilities,
  onOpenGlobalPlugins,
  onAdjustOnBot,
}: BotCapabilitiesButtonProps) {
  const [open, setOpen] = useState(false);
  const zh = i18n.locale.startsWith('zh');
  const manage = onOpenDrawerCapabilities ?? onAdjustOnBot;
  const anchorRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const popoverId = useId();
  const isInherited = mode === 'inherited';

  useEffect(() => {
    if (!open) return undefined;
    void capabilities.refresh();
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (target && anchorRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      setOpen(false);
      triggerRef.current?.focus();
    };
    document.addEventListener('mousedown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('mousedown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [open, capabilities.refresh]);

  const count = capabilities.mountedTotalCount;

  const triggerTitle = isInherited
    ? i18n.t('projectAgent.capabilities.inheritedTrigger', { bot: botName })
    : count > 0
      ? i18n.t('projectAgent.capabilities.triggerCount', { count })
      : i18n.t('projectAgent.capabilities.trigger');

  return (
    <div className="bot-cap-anchor" ref={anchorRef}>
      <button
        ref={triggerRef}
        type="button"
        className={`bot-profile bot-cap-trigger${count === 0 && !isInherited ? ' is-icon' : ''}${isInherited ? ' is-inherited' : ''}`}
        aria-label={triggerTitle}
        aria-expanded={open}
        aria-controls={open ? popoverId : undefined}
        aria-haspopup="dialog"
        title={triggerTitle}
        onClick={() => setOpen((current) => !current)}
      >
        <PeerIcon name="agentFacet" size={16} strokeWidth={1.75} />
        {count > 0 ? <span className="bot-cap-trigger-count">{count}</span> : null}
        {!isInherited && capabilities.hasOverrides ? (
          <span className="bot-cap-override-dot" aria-hidden="true" />
        ) : null}
      </button>

      {open ? (
        <div
          id={popoverId}
          className="bot-cap-popover"
          role="dialog"
          aria-label={isInherited
            ? i18n.t('projectAgent.capabilities.inheritedTitle', { bot: botName })
            : i18n.t('projectAgent.capabilities.title')}
        >
          <header className="bot-cap-popover-head"><strong>{zh ? '当前会话可用能力' : 'Available in this conversation'}</strong></header>
          <div className="bot-cap-popover-body">
            {capabilities.error ? <p role="alert">{zh ? '能力暂不可读' : 'Capabilities unavailable'} <button onClick={() => void capabilities.refresh()}>{zh ? '重试' : 'Retry'}</button></p>
              : capabilities.loading ? <p role="status">{i18n.t('projectAgent.capabilities.loading')}</p> : <p>
                {zh ? `${capabilities.mountedSkillCount} 项技能 · ${capabilities.mountedMcpCount} 个服务 · ${capabilities.mountedMcpToolCount} 个工具`
                  : `${capabilities.mountedSkillCount} skills · ${capabilities.mountedMcpCount} services · ${capabilities.mountedMcpToolCount} tools`}</p>}
            {capabilities.mcps.filter(m => m.effectiveEnabled && (!m.trusted || m.healthStatus === 'failed')).map(m =>
              <p className="bot-cap-tag is-warn" key={m.id}>{m.name} · {i18n.t(m.trusted ? 'projectAgent.capabilities.badge.unhealthy' : 'projectAgent.capabilities.badge.untrusted')}</p>)}
          </div>
          {manage && <footer className="bot-cap-popover-foot"><button className="bot-cap-foot-btn" onClick={() => { setOpen(false); manage(); }}>
            {zh ? '在机器人设置中管理' : 'Manage in bot settings'} <PeerIcon name="arrowRight" size={14}/></button></footer>}
        </div>
      ) : null}
    </div>
  );
}
