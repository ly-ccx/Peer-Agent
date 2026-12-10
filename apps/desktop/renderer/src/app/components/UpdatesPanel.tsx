import { useRef, useState } from 'react';
import { PeerIcon } from '../../ui/icons';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { UpdateChannelPreference } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { useUpdater } from '../state/useUpdater';
import { useSmoothedUpdateProgress } from '../state/useSmoothedUpdateProgress';
import { describeUpdateTransfer } from '../state/formatUpdateTransfer';
import { UpdateProgressRing } from './UpdateProgressRing';
import { SettingsGroup } from '../../ui/settings/SettingsGroup';
import { Dropdown } from './Dropdown';

function ExternalLinkIcon() {
  return (
    <PeerIcon name="externalLink" size={13} />
  );
}

/**
 * UpdatesPanel —— 设置中的独立「更新与关于」分区（表达层）。
 *
 * 提供：
 *   - 当前版本号展示
 *   - 更新通道选择（auto / beta / stable），写回 settings 并触发主进程切换
 *   - 「检查更新」入口
 *   - 源仓库 / 反馈 / 发布说明外链（kind 交给主进程白名单打开）
 *
 * 能力真相在主进程，通过 useUpdater 共享同一份状态（与侧边栏徽标一致）。
 */
export function UpdatesPanel({ i18n }: { readonly i18n: I18nRuntime }) {
  const { status, check, download, install, setChannel } = useUpdater();

  const channelOptions = [
    { value: 'auto', label: i18n.t('updater.settings.channel.auto') },
    { value: 'beta', label: i18n.t('updater.settings.channel.beta') },
    { value: 'stable', label: i18n.t('updater.settings.channel.stable') },
  ];

  const preference: UpdateChannelPreference = status?.preference ?? 'auto';
  const checking = status?.phase === 'checking';
  const phase = status?.phase;
  const isAvailable = phase === 'available';
  const isDownloading = phase === 'downloading';
  const isReady = phase === 'downloaded';
  const displayPercent = useSmoothedUpdateProgress(
    status?.percent, status?.downloadStage, status?.totalBytes, isDownloading, status?.isFallbackFull,
  );
  const percent = Math.round(displayPercent);
  const { verifying, pair, speed, title, connection, hasPercent } = describeUpdateTransfer(status ?? {}, i18n);
  const telemetry = verifying ? title : [pair ?? connection, speed].filter(Boolean).join(' · ');

  return (
    <div className="general-panel settings-flat-page">
      <header className="frost-page-heading"><h1>{i18n.t('settings.updates')}</h1></header>
      <SettingsGroup title={i18n.t('updater.settings.title')} description={i18n.t('updater.settings.description')} className="general-section">

        <div className="general-setting-row">
          <div className="general-setting-copy">
            <h3>{i18n.t('updater.settings.currentVersion')}</h3>
            <p>{status?.currentVersion ? `v${status.currentVersion}` : (i18n.locale.startsWith('zh') ? '正在读取版本…' : 'Reading version…')}</p>
          </div>
          <div className="updates-action-control">
            {isReady ? (
              <button
                type="button"
                className="updater-btn primary"
                onClick={() => void install()}
              >
                {i18n.t('updater.badge.install')}
              </button>
            ) : isDownloading ? (
              <div
                className="updater-inline-progress"
                role="progressbar"
                aria-label={title}
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={hasPercent ? percent : undefined}
                aria-valuetext={[hasPercent ? `${percent}%` : null, telemetry].filter(Boolean).join(' · ')}
              >
                <span className="updater-inline-progress-value">
                  <UpdateProgressRing size="sm" percent={hasPercent ? displayPercent : undefined} stage={status?.downloadStage} />
                  {hasPercent ? <span>{percent}%</span> : null}
                </span>
                {telemetry ? <span>{telemetry}</span> : null}
              </div>
            ) : (
              <button
                type="button"
                className="updater-btn"
                disabled={checking || !status?.enabled}
                onClick={() => {
                  if (isAvailable) {
                    void download();
                  } else {
                    void check();
                  }
                }}
              >
                {checking
                  ? i18n.t('updater.settings.checking')
                  : isAvailable
                    ? i18n.t('updater.modal.update')
                    : i18n.t('updater.settings.checkNow')}
              </button>
            )}
          </div>
        </div>

        <div className="general-setting-row">
          <div className="general-setting-copy">
            <h3>{i18n.t('updater.settings.channel')}</h3>
            <p>{i18n.t('updater.settings.channel.description')}</p>
          </div>
          <div className="general-language-select">
            <Dropdown
              value={preference}
              options={channelOptions}
              ariaLabel={i18n.t('updater.settings.channel')}
              onChange={(value) => void setChannel(value as UpdateChannelPreference)}
            />
          </div>
        </div>

        {status?.enabled === false ? (
          <p className="general-setting-error">{i18n.t('updater.settings.disabledHint')}</p>
        ) : null}
      </SettingsGroup>

      <SettingsGroup title={i18n.t('updater.settings.help.title')} description={i18n.t('updater.settings.help.description')} className="general-section">
        <div className="settings-help-links">
          <button
            type="button"
            className="settings-help-link"
            onClick={() => { void clientApi.openProductLink('github'); }}
          >
            <ExternalLinkIcon />
            {i18n.t('updater.settings.help.github')}
          </button>
          <button
            type="button"
            className="settings-help-link"
            onClick={() => { void clientApi.openProductLink('feedback'); }}
          >
            <ExternalLinkIcon />
            {i18n.t('updater.settings.help.feedback')}
          </button>
          <button
            type="button"
            className="settings-help-link"
            onClick={() => { void clientApi.openProductLink('releaseNotes'); }}
          >
            <ExternalLinkIcon />
            {i18n.t('updater.settings.help.releaseNotes')}
          </button>
        </div>
        <DiagnosticsExportRow i18n={i18n} />
      </SettingsGroup>
    </div>
  );
}

function DiagnosticsExportRow({ i18n }: { i18n: I18nRuntime }) {
  const busy = useRef(false);
  const [state, setState] = useState<'busy' | 'saved' | 'cancelled' | 'failed'>();
  async function exportReport() {
    if (busy.current) return;
    busy.current = true;
    setState('busy');
    try {
      const result = await clientApi.projectAgentDiagnostics({ action: 'export' });
      setState(result.ok && result.saved ? 'saved' : result.ok && result.cancelled ? 'cancelled' : 'failed');
    } catch {
      setState('failed');
    } finally {
      busy.current = false;
    }
  }
  return <div className="general-setting-row settings-diagnostics-export" aria-busy={state === 'busy'}>
    <div className="general-setting-copy">
      <h3>{i18n.t('settings.diagnostics.title')}</h3>
      <p>{i18n.t('settings.diagnostics.description')}</p>
      {state ? <p role={state === 'failed' ? 'alert' : 'status'}>{i18n.t(`settings.diagnostics.${state}`)}</p> : null}
    </div>
    <button type="button" className="ui-button" aria-disabled={state === 'busy'} onClick={() => { void exportReport(); }}>
      {i18n.t('settings.diagnostics.export')}
    </button>
  </div>;
}
