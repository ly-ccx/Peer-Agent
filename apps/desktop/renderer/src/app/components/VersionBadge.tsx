import type { I18nRuntime } from '@peer-agent/i18n';
import type { UpdateChannelPreference } from '@peer-agent/protocol';
import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { useUpdater } from '../state/useUpdater';
import { useSmoothedUpdateProgress } from '../state/useSmoothedUpdateProgress';
import { describeUpdateTransfer } from '../state/formatUpdateTransfer';
import { UpdateProgressRing } from './UpdateProgressRing';
import { UpdateProgressTooltip } from './UpdateProgressTooltip';
import { UpdateModal } from './UpdateModal';
import { Dropdown } from './Dropdown';
import { versionBadgeLabel } from './versionBadgeLabel';
import { PeerIcon } from '../../ui/icons';

/**
 * VersionBadge —— 版本与更新的表达层。
 *
 * classic：经典侧边栏底部。版本号本身可点；下载中保留进度环，完成后在旁边放「安装」。
 * bot-subtitle：机器人列表里，Peer 名称下的缩小版本号。只展示，不承接更新。
 * bot-upgrade：有更新时才出现，放在「新建」左侧。
 *   点击仍打开更新摘要弹窗；确认下载后按钮缩小成环形进度，数字居中。
 *   下载完成后同一位置展开成写着「安装」的按钮。
 *
 * 能力真相在主进程，本组件通过 useUpdater 消费状态与动作。
 */
export function VersionBadge({ i18n, showChannel = false, variant = 'classic' }: {
  readonly i18n: I18nRuntime;
  readonly showChannel?: boolean;
  readonly variant?: 'classic' | 'bot-subtitle' | 'bot-upgrade';
}) {
  if (variant === 'bot-subtitle') return <BotVersionSubtitle i18n={i18n} />;
  if (variant === 'bot-upgrade') return <BotUpgradeControl i18n={i18n} />;
  return <ClassicVersionBadge i18n={i18n} showChannel={showChannel} />;
}

function BotVersionSubtitle({ i18n }: { readonly i18n: I18nRuntime }) {
  const { status } = useUpdater();
  if (!status) return null;
  const label = versionBadgeLabel(status.currentVersion);
  if (status.phase === 'downloading') {
    const { subtitle } = describeUpdateTransfer(status, i18n);
    return (
      <span key="transfer" className="sidebar-version-badge bot-version-subtitle is-downloading motion-enter-fade">
        {subtitle}
      </span>
    );
  }
  return (
    <span key="version" className="sidebar-version-badge bot-version-subtitle motion-enter-fade" title={`v${status.currentVersion}`}>
      <span className="sidebar-version-text">{label.version}</span>
      {label.stage ? <span className="sidebar-version-stage">{label.stage}</span> : null}
      {import.meta.env.DEV ? (
        <span className="sidebar-version-dev-tag" aria-label="开发版本">
          开发
        </span>
      ) : null}
    </span>
  );
}

function BotUpgradeControl({ i18n }: { readonly i18n: I18nRuntime }) {
  const { status, hasUpdate, check, download, install, openReleasePage } = useUpdater();
  const [modalOpen, setModalOpen] = useState(false);
  const [pendingDownload, setPendingDownload] = useState(false);
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const tooltipId = useId();
  const buttonRef = useRef<HTMLButtonElement>(null);
  const progressTarget = useCallback(() => buttonRef.current, []);
  const phase = status?.phase;

  useEffect(() => {
    if (!pendingDownload) return;
    if (phase === 'downloading' || phase === 'downloaded' || phase === 'error') {
      setPendingDownload(false);
    }
  }, [phase, pendingDownload]);

  const isDownloading = phase === 'downloading';
  const isReady = phase === 'downloaded';
  const isAvailable = hasUpdate && !isDownloading && !isReady && !pendingDownload;
  const isError = phase === 'error';
  const showProgress = (isDownloading || pendingDownload) && !isReady && !isError;
  const stage = isDownloading ? status?.downloadStage : 'connecting';
  const displayPercent = useSmoothedUpdateProgress(
    isDownloading ? status?.percent : 0, stage, status?.totalBytes, showProgress, status?.isFallbackFull,
  );
  if (!status) return null;

  const { hasPercent, subtitle } = describeUpdateTransfer(status, i18n);
  const progressPercent = Math.round(displayPercent);
  const showTooltip = showProgress && !modalOpen && (hovered || focused);
  const readyVersion = status.availableVersion ?? '';
  const title = showProgress
    ? stage === 'verifying'
      ? i18n.t('updater.transfer.verifying')
      : hasPercent ? i18n.t('updater.badge.downloading', { percent: progressPercent }) : subtitle
    : isReady
      ? i18n.t('updater.badge.ready', { version: readyVersion })
      : isError
        ? i18n.t('updater.modal.error', { message: status.error ?? '' })
        : hasUpdate
          ? i18n.t('updater.badge.updateAvailable')
          : i18n.t('updater.badge.upToDate');
  const visible = showProgress || isAvailable || isReady || isError;

  return (
    <>
      {visible ? (
        <button
          ref={buttonRef}
          type="button"
          className={`bot-upgrade${showProgress ? ' is-progress' : ''}${isReady && !showProgress ? ' is-install' : ''}${isError && !showProgress ? ' is-error' : ''}`}
          title={showProgress ? undefined : title}
          aria-label={isReady ? i18n.t('updater.badge.install') : isAvailable ? i18n.t('updater.badge.ariaHasUpdate') : title}
          aria-describedby={showTooltip ? tooltipId : undefined}
          onPointerEnter={() => setHovered(true)}
          onPointerLeave={() => setHovered(false)}
          onFocus={(event) => setFocused(event.currentTarget.matches(':focus-visible'))}
          onBlur={() => setFocused(false)}
          onKeyDown={(event) => {
            if (event.key === 'Escape' && showTooltip) {
              setHovered(false);
              setFocused(false);
            }
          }}
          onClick={() => {
            if (isReady && !showProgress) {
              void install();
              return;
            }
            setModalOpen(true);
            if (!showProgress && !hasUpdate && phase !== 'error') void check();
          }}
        >
          {showProgress ? (
            <UpdateProgressRing size="md" percent={hasPercent ? displayPercent : undefined} stage={stage} />
          ) : isReady ? (
            i18n.t('updater.badge.install')
          ) : (
            <PeerIcon name={isError ? 'warning' : 'arrowDown'} size={15} strokeWidth={1.75} />
          )}
        </button>
      ) : null}
      {showTooltip ? (
        <UpdateProgressTooltip anchor={buttonRef} i18n={i18n} status={status} percent={hasPercent ? progressPercent : undefined} id={tooltipId} />
      ) : null}
      <UpdateModal
        i18n={i18n}
        open={modalOpen}
        status={status}
        displayPercent={displayPercent}
        pendingDownload={pendingDownload}
        onClose={() => setModalOpen(false)}
        progressTarget={progressTarget}
        onUpdate={() => {
          setPendingDownload(true);
          void download().finally(() => setPendingDownload(false));
        }}
        onOpenReleasePage={() => void openReleasePage()}
        onRecheck={() => void check()}
      />
    </>
  );
}

function ClassicVersionBadge({ i18n, showChannel = false }: {
  readonly i18n: I18nRuntime;
  readonly showChannel?: boolean;
}) {
  const { status, hasUpdate, check, download, install, openReleasePage, setChannel } = useUpdater();
  const [modalOpen, setModalOpen] = useState(false);
  const badgeRef = useRef<HTMLDivElement>(null);
  const progressTarget = useCallback(() => badgeRef.current?.querySelector<HTMLElement>('.sidebar-version-install-btn')
    ?? badgeRef.current?.querySelector<HTMLElement>('.sidebar-version-progress')
    ?? badgeRef.current, []);
  // Reserve the visible destination until the host publishes download state.
  const [pendingDownload, setPendingDownload] = useState(false);

  const phase = status?.phase;
  // 一旦进入下载中或任一终态，pending 使命完成，清除以交还真相给主进程状态。
  useEffect(() => {
    if (!pendingDownload) return;
    if (phase === 'downloading' || phase === 'downloaded' || phase === 'error') {
      setPendingDownload(false);
    }
  }, [phase, pendingDownload]);

  const isDownloading = phase === 'downloading';
  const isReady = phase === 'downloaded';
  const isAvailable = hasUpdate && !isDownloading && !isReady && !pendingDownload;
  const showProgress = (isDownloading || pendingDownload) && !isReady && phase !== 'error';
  const stage = isDownloading ? status?.downloadStage : 'connecting';
  const displayPercent = useSmoothedUpdateProgress(
    isDownloading ? status?.percent : 0, stage, status?.totalBytes, showProgress, status?.isFallbackFull,
  );
  if (!status) return null;

  const readyVersion = status.availableVersion ?? '';
  const progressPercent = Math.round(displayPercent);
  const { pair, speed, connection, hasPercent } = describeUpdateTransfer(status, i18n);
  const progressHint = stage === 'verifying'
    ? i18n.t('updater.transfer.verifying')
    : [
      hasPercent ? i18n.t('updater.badge.downloading', { percent: progressPercent }) : null,
      pair ?? connection,
      speed,
    ].filter(Boolean).join(' · ');

  const handleClick = () => {
    // 下载中：打开下载进度弹窗，绝不触发检测（进度由弹窗内进度条 + 徽标环形进度表达）。
    if (isDownloading || pendingDownload) {
      setModalOpen(true);
      return;
    }
    setModalOpen(true);
    if (!hasUpdate && phase !== 'error') {
      void check();
    }
  };

  const title = showProgress
    ? progressHint
    : isReady
      ? i18n.t('updater.badge.ready', { version: readyVersion })
      : hasUpdate
        ? i18n.t('updater.badge.updateAvailable')
        : status.phase === 'error'
          ? i18n.t('updater.modal.error', { message: status.error ?? '' })
          : status.phase === 'checking'
            ? i18n.t('updater.badge.checking')
            : i18n.t('updater.badge.upToDate');

  return (
    <>
      <div ref={badgeRef} className={`sidebar-version-badge ${hasUpdate ? 'has-update' : ''}${showProgress ? ' is-progress' : ''}`}>
        <button
          type="button"
          className="sidebar-version-text-btn"
          title={title}
          aria-label={isAvailable ? i18n.t('updater.badge.ariaHasUpdate') : title}
          onClick={handleClick}
        >
          <span className="sidebar-version-text">v{status.currentVersion}</span>
          {import.meta.env.DEV ? (
            <span className="sidebar-version-dev-tag" aria-label="开发版本">
              开发
            </span>
          ) : null}
          {isAvailable ? (
            <span className="sidebar-version-update-icon">
              <svg
                width="13"
                height="13"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <circle cx="12" cy="12" r="9" />
                <path d="M12 7v9" />
                <path d="m8.5 12.5 3.5 3.5 3.5-3.5" />
              </svg>
            </span>
          ) : null}
          {phase === 'error' ? <PeerIcon name="warning" size={13} /> : null}
        </button>

        {showProgress ? (
          <span
            className="sidebar-version-progress"
            title={title}
            aria-label={title}
            role="progressbar"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={hasPercent ? progressPercent : undefined}
          >
            <UpdateProgressRing size="xs" percent={hasPercent ? displayPercent : undefined} stage={stage} />
            {hasPercent ? <span className="sidebar-version-progress-text">{progressPercent}%</span> : null}
          </span>
        ) : null}

        {isReady ? (
          <button
            type="button"
            className="sidebar-version-install-btn"
            onClick={() => void install()}
            title={title}
          >
            {i18n.t('updater.badge.install')}
          </button>
        ) : null}

        {showChannel ? (
          <Dropdown
            className="sidebar-version-channel"
            value={status.preference}
            triggerLabel={i18n.t(`updater.badge.channel.${status.preference}`)}
            options={[
              { value: 'auto', label: i18n.t('updater.settings.channel.auto') },
              { value: 'beta', label: i18n.t('updater.settings.channel.beta') },
              { value: 'stable', label: i18n.t('updater.settings.channel.stable') },
            ]}
            ariaLabel={i18n.t('updater.settings.channel')}
            title={i18n.t('updater.settings.channel.description')}
            menuPlacement="up"
            onChange={(value) => void setChannel(value as UpdateChannelPreference)}
          />
        ) : null}
      </div>

      <UpdateModal
        i18n={i18n}
        open={modalOpen}
        status={status}
        displayPercent={displayPercent}
        pendingDownload={pendingDownload}
        onClose={() => setModalOpen(false)}
        progressTarget={progressTarget}
        onUpdate={() => {
          setPendingDownload(true);
          void download().finally(() => setPendingDownload(false));
        }}
        onOpenReleasePage={() => void openReleasePage()}
        onRecheck={() => void check()}
      />
    </>
  );
}
