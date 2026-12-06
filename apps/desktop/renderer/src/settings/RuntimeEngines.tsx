import { ExecutorIcon, executorKindFromRuntime } from '../project-agent/ExecutorIcon';
import { engineDetails, engineLabel, engineState, engineStatus, probeRuntime, quotaSourceLabel, runtimeReason, useRuntimeCatalog, useRuntimeObservations } from './runtimeCatalog';
import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../ui/icons';
import './runtime-engines.css';

const PROTOCOL_LABELS: Record<string, string> = {
  peer: 'Peer Native',
  codex_app_server: 'App-Server',
  claude_stream_json: 'stream-json',
};

export function RuntimeEngines({ i18n, modelCount, onOpenProviders }: {
  i18n: I18nRuntime;
  modelCount: number;
  onOpenProviders: () => void;
}) {
  const zh = i18n.locale.startsWith('zh');
  const catalog = useRuntimeCatalog();
  const observations = useRuntimeObservations();
  const instances = catalog?.instances ?? [];
  const anyBusy = instances.some(({ kind }) => observations[kind]?.busy);
  return <article className="general-panel settings-flat-page llm-runtime-engines">
    <header className="frost-page-heading">
      <h1>{i18n.t('settings.runtimes')}</h1>
      <p>{i18n.t('settings.runtimes.description')}</p>
    </header>
    <section className="llm-runtime-instances">
      <header className="llm-runtime-heading">
        <h2>{i18n.t('settings.runtimes.instances')}</h2>
        <button type="button" className="ui-button is-ghost" disabled={!instances.length || anyBusy}
          onClick={() => void Promise.all(instances.map(({ kind }) => probeRuntime(kind)))}>{zh ? '检测全部' : 'Probe all'}</button>
      </header>
      {catalog?.diagnostic && <p role="status">{runtimeReason(catalog.diagnostic, zh)}</p>}
      {!catalog && <p role="status">{i18n.t('forms.loading')}</p>}
      <div className="llm-runtime-list">
        {instances.map(({ kind, instanceId, protocol }) => {
          const observation = observations[kind];
          const result = observation?.result;
          const state = engineState(observation);
          const details = engineDetails(observation, zh);
          const quota = result?.capabilities && quotaSourceLabel(result.capabilities.quotaSource, zh);
          const probeLabel = result || observation?.error
            ? (zh ? '重新检测' : 'Probe again')
            : (zh ? '检测' : 'Probe');
          return (
            <article className="llm-runtime-card" key={instanceId}>
              <span className="llm-runtime-tile"><ExecutorIcon size={18} kind={executorKindFromRuntime(kind)} /></span>
              <div className="llm-runtime-copy">
                <div>
                  <strong>{engineLabel(kind, zh)}</strong>{' '}
                  <code>{PROTOCOL_LABELS[protocol] ?? protocol}</code>{' '}
                  {result?.version && state !== 'gated' && state !== 'ready' && <code>v{result.version}</code>}
                </div>
                {details ? <small>{details}</small>
                  : kind === 'peer' ? <small>{zh ? `已连接 ${modelCount} 个模型` : `${modelCount} connected models`}</small>
                  : state === 'ready' && quota && <small>{zh ? '额度来源' : 'Quota source'} · {quota}</small>}
              </div>
              <div className="llm-runtime-actions">
                <span className="llm-runtime-status settings-inline-status" role="status" data-state={state}>
                  {engineStatus(observation, zh)}{state === 'ready' && result?.version ? ` · v${result.version}` : ''}
                </span>
                <button type="button" className="ui-button is-ghost" aria-busy={!!observation?.busy} disabled={observation?.busy}
                  onClick={() => void probeRuntime(kind)}>{probeLabel}</button>
              </div>
            </article>
          );
        })}
      </div>
      <small>{zh ? '检测在隔离临时目录执行版本检查和协议握手。' : 'Probes check the version and protocol handshake in an isolated temporary directory.'}</small>
    </section>
    <div className="settings-flat-callout">
      <p>{i18n.t('settings.runtimes.providersHint')}</p>
      <button className="ui-button is-ghost" type="button" onClick={onOpenProviders}>
        {i18n.t('settings.runtimes.openProviders')} <PeerIcon name="arrowRight" size={14} />
      </button>
    </div>
  </article>;
}
