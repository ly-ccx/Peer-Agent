import type { I18nRuntime } from '@peer-agent/i18n';
import type { UpdaterStatus } from '@peer-agent/protocol';
import { useEffect, useRef, useState, type CSSProperties, type RefObject } from 'react';
import { Overlay } from './Overlay';
import { selectReleaseNotesByLocale } from './releaseNotesLocale';
import { ReleaseNotesView } from './ReleaseNotesView';
import { shouldDismissUpdateProgress } from './updateProgressDismiss';
import { describeUpdateTransfer, formatByteSize } from '../state/formatUpdateTransfer';

/**
 * UpdateModal —— 更新摘要弹窗（表达层）。
 *
 * 职责（按确认的产品设计，下载阶段不再霸屏）：
 *   - available：Changelog 卡片 —— 新版本做主标题，from 旧版本 + 更新内容 +「更新」「稍后」。
 *     点「更新」= 触发后台下载并收向升级按钮，进度由环形数字表达，
 *     下载完成由同一位置的「安装」按钮承接。
 *   - checking：正在检查更新…
 *   - not-available：已是最新 +「重新检查」。
 *   - error：错误信息 +（可选）打开 Release 页 +「重新检查」。
 *   - downloading：用户主动点开徽标时展示进度条（不自动弹）。
 *     用户一直停在这个弹窗时，下载完成会自己收起，安装交给徽标旁的按钮。
 *
 * 下载中 / 已下载 / 待打开的常驻展示分别交给「徽标环形进度」与「徽标旁安装按钮」。
 *
 * 能力真相在主进程；本组件仅触发 onUpdate/onOpenReleasePage/onRecheck/onClose 回调。
 * 关闭统一经 Overlay 的 requestClose 走退场动画，不再直接卸载。
 */

function DismissProgressOnComplete({
  active,
  onDismiss,
}: {
  readonly active: boolean;
  readonly onDismiss: () => void;
}) {
  const onDismissRef = useRef(onDismiss);
  onDismissRef.current = onDismiss;
  const fired = useRef(false);
  useEffect(() => {
    if (!active) {
      fired.current = false;
      return;
    }
    if (fired.current) return;
    fired.current = true;
    onDismissRef.current();
  }, [active]);
  return null;
}

export function UpdateModal({
  i18n,
  open,
  status,
  displayPercent,
  onUpdate,
  onInstall,
  restoreFocusRef,
  onOpenReleasePage,
  onRecheck,
  onClose,
  progressTarget,
  pendingDownload = false,
}: {
  readonly i18n: I18nRuntime;
  /** 由 VersionBadge 控制是否展示；false 时不挂载 Overlay。 */
  readonly open: boolean;
  readonly status: UpdaterStatus;
  readonly displayPercent: number;
  /** 触发后台下载（download）。调用后弹窗会带动画收起。 */
  readonly onUpdate: () => void;
  readonly onInstall?: () => void;
  readonly restoreFocusRef?: RefObject<HTMLElement | null>;
  /** 错误兜底：打开 GitHub Release 页面（status.releaseUrl 存在时）。 */
  readonly onOpenReleasePage: () => void;
  readonly onRecheck: () => void;
  readonly onClose: () => void;
  readonly progressTarget?: () => HTMLElement | null;
  readonly pendingDownload?: boolean;
}) {
  const [closingStatus, setClosingStatus] = useState<UpdaterStatus | null>(null);
  useEffect(() => { if (!open) setClosingStatus(null); }, [open]);
  const displayed = closingStatus ?? status;
  const { phase } = displayed;
  const newVersion = displayed.availableVersion ?? '';
  const trackingProgress = useRef(false);
  if (!open) trackingProgress.current = false;
  else if (status.phase === 'downloading' || (pendingDownload && !closingStatus)) trackingProgress.current = true;
  const dismissProgress = shouldDismissUpdateProgress({
    open,
    trackingProgress: trackingProgress.current,
    closing: closingStatus != null,
    phase: status.phase,
  });
  const showProgress = phase === 'downloading' || (pendingDownload && !closingStatus) || dismissProgress;
  if (!open) return null;

  const localizedReleaseNotes = selectReleaseNotesByLocale(displayed.releaseNotes, i18n.locale);
  const display = dismissProgress || (closingStatus && closingStatus.percent === 100) ? 100 : displayPercent;
  const percent = Math.round(display);
  const { title, pair, speed, eta, verifying, connection, hasPercent } = describeUpdateTransfer(displayed, i18n);
  const transfer = pair ?? connection;
  const progressDetail = verifying ? i18n.t('updater.transfer.verifyingDetail') : [speed, eta].filter(Boolean).join(' · ');
  const packageSize = formatByteSize(displayed.packageSizeBytes);

  return (
    <Overlay
      onClose={onClose}
      ariaLabel={i18n.t('updater.modal.title')}
      panelClassName="updater-modal"
      restoreFocusRef={restoreFocusRef}
      closeTarget={closingStatus ? progressTarget : undefined}
    >
      {({ requestClose }) => (
        <>
          <DismissProgressOnComplete
            active={dismissProgress}
            onDismiss={() => {
              setClosingStatus({ ...status, phase: 'downloading', percent: 100 });
              requestClose();
            }}
          />
          {showProgress ? (
            <div className="updater-modal-body updater-modal-transfer">
              <div className="updater-modal-transfer-heading">
                <h2 className="updater-modal-title">{title}</h2>
                {hasPercent ? <span className="update-progress-percent">{percent}%</span> : null}
              </div>
              <div
                className="updater-modal-progress"
                role="progressbar"
                aria-label={title}
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={hasPercent ? percent : undefined}
              >
                <span
                  className="updater-modal-progress-fill"
                  style={{ '--pa-update-pct': hasPercent ? display : 0 } as CSSProperties}
                />
              </div>
              {transfer || progressDetail ? (
                <div className="updater-modal-telemetry">
                  <span>{transfer}</span>
                  {progressDetail ? <span>{progressDetail}</span> : null}
                </div>
              ) : null}
              {displayed.isFallbackFull ? (
                <p className="updater-modal-fallback">{i18n.t('updater.transfer.fallbackFull')}</p>
              ) : null}
              <div className="updater-modal-transfer-footer">
                <p>{i18n.t('updater.transfer.backgroundHint')}</p>
                <button type="button" className="updater-btn ghost" onClick={requestClose}>
                  {i18n.t('updater.modal.close')}
                </button>
              </div>
            </div>
          ) : phase === 'not-available' ? (
          <div className="updater-modal-body">
            <h2 className="updater-modal-title">{i18n.t('updater.modal.title')}</h2>
            <p className="updater-modal-uptodate">{i18n.t('updater.modal.upToDate')}</p>
            <div className="updater-modal-actions">
              <button type="button" className="updater-btn" onClick={onRecheck}>
                {i18n.t('updater.modal.checkAgain')}
              </button>
              <button type="button" className="updater-btn ghost" onClick={requestClose}>
                {i18n.t('updater.modal.close')}
              </button>
            </div>
          </div>
        ) : phase === 'error' ? (
          <div className="updater-modal-body">
            <h2 className="updater-modal-title">{i18n.t('updater.modal.title')}</h2>
            <p className="updater-modal-error">
              {i18n.t('updater.modal.error', { message: status.error ?? '' })}
            </p>
            <div className="updater-modal-actions">
              {status.releaseUrl ? (
                <button type="button" className="updater-btn primary" onClick={onOpenReleasePage}>
                  {i18n.t('updater.modal.openReleasePage')}
                </button>
              ) : null}
              <button type="button" className="updater-btn" onClick={onRecheck}>
                {i18n.t('updater.modal.checkAgain')}
              </button>
              <button type="button" className="updater-btn ghost" onClick={requestClose}>
                {i18n.t('updater.modal.close')}
              </button>
            </div>
          </div>
        ) : phase === 'downloaded' && onInstall ? (
          <div className="updater-modal-body">
            <h2 className="updater-modal-title">{i18n.t('updater.badge.ready', { version: newVersion })}</h2>
            <div className="updater-modal-actions">
              <button type="button" className="updater-btn ghost" onClick={requestClose}>
                {i18n.t('updater.modal.close')}
              </button>
              <button type="button" className="updater-btn primary" onClick={() => { requestClose(); onInstall(); }}>
                {i18n.t('updater.badge.install')}
              </button>
            </div>
          </div>
        ) : phase === 'available' && newVersion ? (
          <div className="updater-modal-changelog">
            <div className="updater-modal-hero">
              <div className="updater-modal-pill">{i18n.t('updater.modal.newUpdatePill')}</div>
              <h2 className="updater-modal-version-title">v{newVersion}</h2>
              <p className="updater-modal-from">
                {i18n.t('updater.modal.fromVersion', { version: status.currentVersion })}
                {packageSize ? ` · ${i18n.t('updater.transfer.packageSize', { size: packageSize })}` : null}
              </p>
            </div>

            <div className="updater-modal-changelog-body">
              <div className="updater-modal-section-title">
                {i18n.t('updater.modal.releaseNotes')}
              </div>
              <div className="updater-modal-notes-body is-flat">
                {localizedReleaseNotes ? (
                  <ReleaseNotesView html={localizedReleaseNotes} />
                ) : (
                  <p className="updater-modal-empty-notes">
                    {i18n.t('updater.modal.noReleaseNotes')}
                  </p>
                )}
              </div>
            </div>

            <div className="updater-modal-footer">
              <p className="updater-modal-hint">
                {i18n.t('updater.modal.backgroundDownloadHint')}
              </p>
              <div className="updater-modal-actions">
                <button type="button" className="updater-btn ghost" onClick={requestClose}>
                  {i18n.t('updater.modal.later')}
                </button>
                <button
                  type="button"
                  className="updater-btn primary"
                  disabled={Boolean(closingStatus)}
                  onClick={() => {
                    setClosingStatus(status);
                    onUpdate();
                    requestClose();
                  }}
                >
                  {i18n.t('updater.modal.update')}
                </button>
              </div>
            </div>
          </div>
        ) : (
          <div className="updater-modal-body">
            <h2 className="updater-modal-title">{i18n.t('updater.modal.checking')}</h2>
            <div className="updater-modal-versions">
              <span className="updater-version-from">
                {i18n.t('updater.modal.currentVersion')}: v{status.currentVersion}
              </span>
            </div>
          </div>
        )}
        </>
      )}
    </Overlay>
  );
}
