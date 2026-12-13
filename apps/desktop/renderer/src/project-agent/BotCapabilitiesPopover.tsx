import type { I18nRuntime } from '@peer-agent/i18n';
import { useEffect, useId, useRef, useState } from 'react';
import { Overlay } from '../app/components/Overlay';
import { PeerIcon } from '../ui/icons';
import type { BotCapabilitiesState, BotMountedMcpItem, BotMountedSkillItem } from './state/useBotCapabilities';
import './styles/bot-capabilities.css';

interface BotCapabilitiesButtonProps {
  readonly mode: 'bot' | 'inherited';
  readonly botName: string;
  readonly readOnlyTask?: boolean;
  readonly capabilities: BotCapabilitiesState;
  readonly i18n: I18nRuntime;
  readonly onOpenDrawerCapabilities?: (trigger?: HTMLButtonElement | null) => void;
  readonly onOpenGlobalPlugins?: () => void;
  readonly onAdjustOnBot?: (trigger?: HTMLButtonElement | null) => void;
}

const PREVIEW_LIMIT = 4;

interface CapabilityPreviewItem {
  readonly id: string;
  readonly kind: 'skill' | 'mcp';
  readonly name: string;
}

function enabledSkills(skills: readonly BotMountedSkillItem[]): BotMountedSkillItem[] {
  return skills.filter((skill) => skill.effectiveEnabled);
}

function healthyMcps(mcps: readonly BotMountedMcpItem[]): BotMountedMcpItem[] {
  return mcps.filter((mcp) => mcp.effectiveEnabled && mcp.trusted && mcp.healthStatus !== 'failed');
}

function attentionMcps(mcps: readonly BotMountedMcpItem[]): BotMountedMcpItem[] {
  return mcps.filter((mcp) => mcp.effectiveEnabled && (!mcp.trusted || mcp.healthStatus === 'failed'));
}

function previewItems(capabilities: BotCapabilitiesState): CapabilityPreviewItem[] {
  return [
    ...enabledSkills(capabilities.skills).map((skill) => ({
      id: `skill:${skill.skillId}`,
      kind: 'skill' as const,
      name: skill.name,
    })),
    ...healthyMcps(capabilities.mcps).map((mcp) => ({
      id: `mcp:${mcp.id}`,
      kind: 'mcp' as const,
      name: mcp.name,
    })),
  ];
}

function dialogTitle(mode: 'bot' | 'inherited', botName: string, i18n: I18nRuntime): string {
  return mode === 'inherited'
    ? i18n.t('projectAgent.capabilities.inheritedTitle', { bot: botName })
    : i18n.t('projectAgent.capabilities.title');
}

function BotCapabilitiesPopoverContent({
  mode,
  botName,
  capabilities,
  i18n,
  onManage,
  onRetry,
}: {
  readonly mode: 'bot' | 'inherited';
  readonly botName: string;
  readonly capabilities: BotCapabilitiesState;
  readonly i18n: I18nRuntime;
  readonly onManage?: () => void;
  readonly onRetry: () => void;
}) {
  const zh = i18n.locale.startsWith('zh');
  const isInherited = mode === 'inherited';
  const isEmpty = capabilities.mountedSkillCount === 0
    && capabilities.mountedMcpCount === 0
    && capabilities.mountedMcpToolCount === 0;
  const preview = previewItems(capabilities);
  const shown = preview.slice(0, PREVIEW_LIMIT);
  const hiddenCount = preview.length - shown.length;
  const warnings = attentionMcps(capabilities.mcps);

  return (
    <>
      <header className="bot-cap-popover-head">
        <strong>{zh ? '当前会话可用能力' : 'Available in this conversation'}</strong>
        {isInherited ? (
          <span className="bot-cap-popover-source">{zh ? `继承自 ${botName}` : `Inherited from ${botName}`}</span>
        ) : null}
      </header>
      <div className="bot-cap-popover-body">
        {capabilities.error ? (
          <p className="bot-cap-status" role="alert">
            <span>{zh ? '能力暂不可读' : 'Capabilities unavailable'}</span>
            <button type="button" className="bot-cap-retry" onClick={onRetry}>{zh ? '重试' : 'Retry'}</button>
          </p>
        ) : capabilities.loading ? (
          <p className="bot-cap-status" role="status">{i18n.t('projectAgent.capabilities.loading')}</p>
        ) : isEmpty ? (
          <div className="bot-cap-quiet">
            <p className="bot-cap-quiet-title">{zh ? '暂未挂载自定义技能或 MCP 服务' : 'No custom skills or MCP services mounted'}</p>
            <p className="bot-cap-quiet-hint">
              {zh
                ? '当前仅使用内置基础能力，可在机器人设置中按需启用技能与外部服务。'
                : 'Using built-in capabilities only. Enable skills or MCP servers in bot settings.'}
            </p>
          </div>
        ) : (
          <>
            <div className="bot-cap-stats">
              <div className="bot-cap-stat">
                <span className="bot-cap-stat-value">{capabilities.mountedSkillCount}</span>
                <span className="bot-cap-stat-label">{zh ? '技能' : 'Skills'}</span>
              </div>
              <div className="bot-cap-stat">
                <span className="bot-cap-stat-value">{capabilities.mountedMcpCount}</span>
                <span className="bot-cap-stat-label">{zh ? 'MCP 服务' : 'MCP services'}</span>
              </div>
              <div className="bot-cap-stat">
                <span className="bot-cap-stat-value">{capabilities.mountedMcpToolCount}</span>
                <span className="bot-cap-stat-label">{zh ? '工具' : 'Tools'}</span>
              </div>
            </div>
            {warnings.map((mcp) => (
              <p className="bot-cap-warn" key={mcp.id}>
                <PeerIcon name="warning" size={12} />
                <span className="bot-cap-warn-name">{mcp.name}</span>
                <span className="bot-cap-warn-reason">
                  {i18n.t(mcp.trusted
                    ? 'projectAgent.capabilities.badge.unhealthy'
                    : 'projectAgent.capabilities.badge.untrusted')}
                </span>
              </p>
            ))}
            {shown.length > 0 ? (
              <div className="bot-cap-preview">
                {shown.map((item) => (
                  <div className="bot-cap-preview-item" key={item.id}>
                    <PeerIcon name={item.kind === 'skill' ? 'agentSpark' : 'blocks'} size={12} />
                    <span>{item.name}</span>
                  </div>
                ))}
                {hiddenCount > 0 ? (
                  <p className="bot-cap-preview-more">{zh ? `还有 ${hiddenCount} 项…` : `${hiddenCount} more…`}</p>
                ) : null}
              </div>
            ) : null}
          </>
        )}
      </div>
      {onManage ? (
        <footer className="bot-cap-popover-foot">
          <div className="bot-cap-foot-rule" aria-hidden="true" />
          <button type="button" className="bot-cap-foot-btn" onClick={onManage}>
            <span>{zh ? '在机器人设置中管理' : 'Manage in bot settings'}</span>
            <PeerIcon name="chevronRight" size={12} />
          </button>
        </footer>
      ) : null}
    </>
  );
}

export function BotCapabilitiesPopoverView({
  mode,
  botName,
  capabilities,
  i18n,
  popoverId,
  onManage,
  onRetry,
}: {
  readonly mode: 'bot' | 'inherited';
  readonly botName: string;
  readonly capabilities: BotCapabilitiesState;
  readonly i18n: I18nRuntime;
  readonly popoverId: string;
  readonly onManage?: () => void;
  readonly onRetry: () => void;
}) {
  return (
    <div
      id={popoverId}
      className="bot-cap-popover"
      role="dialog"
      aria-label={dialogTitle(mode, botName, i18n)}
    >
      <BotCapabilitiesPopoverContent
        mode={mode}
        botName={botName}
        capabilities={capabilities}
        i18n={i18n}
        onManage={onManage}
        onRetry={onRetry}
      />
    </div>
  );
}

export function BotCapabilitiesButton({
  mode,
  botName,
  capabilities,
  i18n,
  onOpenDrawerCapabilities,
  onAdjustOnBot,
}: BotCapabilitiesButtonProps) {
  const [open, setOpen] = useState(false);
  const manage = onOpenDrawerCapabilities ?? onAdjustOnBot;
  const edgeRef = useRef<HTMLSpanElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const manageDispatched = useRef(false);
  const popoverId = useId();
  const isInherited = mode === 'inherited';

  useEffect(() => {
    if (!open) return;
    void capabilities.refresh();
  }, [open, capabilities.refresh]);

  const count = capabilities.mountedTotalCount;

  const triggerTitle = isInherited
    ? i18n.t('projectAgent.capabilities.inheritedTrigger', { bot: botName })
    : count > 0
      ? i18n.t('projectAgent.capabilities.triggerCount', { count })
      : i18n.t('projectAgent.capabilities.trigger');

  const overlayAnchor = edgeRef.current ?? triggerRef.current;

  return (
    <div className="bot-cap-anchor">
      <span ref={edgeRef} className="bot-cap-popover-edge" aria-hidden="true" />
      <button
        ref={triggerRef}
        type="button"
        className={`bot-profile bot-cap-trigger${count === 0 && !isInherited ? ' is-icon' : ''}${isInherited ? ' is-inherited' : ''}`}
        aria-label={triggerTitle}
        aria-expanded={open}
        aria-controls={open ? popoverId : undefined}
        aria-haspopup="dialog"
        title={triggerTitle}
        onClick={() => {
          manageDispatched.current = false;
          setOpen((current) => !current);
        }}
      >
        <PeerIcon name="agentFacet" size={16} />
        {count > 0 ? <span className="bot-cap-trigger-count">{count}</span> : null}
        {!isInherited && capabilities.hasOverrides ? (
          <span className="bot-cap-override-dot" aria-hidden="true" />
        ) : null}
      </button>

      {open && overlayAnchor ? (
        <Overlay
          id={popoverId}
          anchor={overlayAnchor}
          restoreFocusRef={triggerRef}
          ariaLabel={dialogTitle(mode, botName, i18n)}
          panelClassName="bot-cap-popover"
          onClose={() => {
            manageDispatched.current = false;
            setOpen(false);
          }}
        >
          <BotCapabilitiesPopoverContent
            mode={mode}
            botName={botName}
            capabilities={capabilities}
            i18n={i18n}
            onManage={manage ? () => {
              if (manageDispatched.current) return;
              manageDispatched.current = true;
              setOpen(false);
              manage(triggerRef.current);
            } : undefined}
            onRetry={() => { void capabilities.refresh(); }}
          />
        </Overlay>
      ) : null}
    </div>
  );
}
