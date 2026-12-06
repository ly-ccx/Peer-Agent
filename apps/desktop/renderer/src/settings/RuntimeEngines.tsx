import { ExecutorIcon, executorKindFromRuntime } from '../project-agent/ExecutorIcon';
import { engineDetails, engineLabel, engineState, engineStatus, probeRuntime, quotaSourceLabel, runtimeReason, useRuntimeCatalog, useRuntimeObservations } from './runtimeCatalog';
import './runtime-engines.css';

export function RuntimeEngines({ zh, modelCount }: { zh: boolean; modelCount: number }) {
  const catalog = useRuntimeCatalog();
  const observations = useRuntimeObservations();
  const instances = catalog?.instances ?? [];
  const anyBusy = instances.some(({ kind }) => observations[kind]?.busy);
  return <section className="llm-runtime-engines">
    <header className="llm-connected-band"><h2>{zh ? '执行引擎' : 'Execution engines'}</h2>
      {instances.length > 0 && <span className="llm-connected-meta">{instances.length} {zh ? '个引擎 · 默认使用 Peer' : 'engines · Peer is the default'}</span>}
      <button type="button" className="ui-button" disabled={!instances.length || anyBusy}
        onClick={() => void Promise.all(instances.map(({ kind }) => probeRuntime(kind)))}>{zh ? '检测全部' : 'Probe all'}</button>
    </header>
    {catalog?.diagnostic && <p role="status">{runtimeReason(catalog.diagnostic, zh)}</p>}
    <div className="llm-runtime-list">{instances.map(({ kind, instanceId, protocol }) => {
      const observation = observations[kind], result = observation?.result;
      const state = engineState(observation);
      const details = engineDetails(observation, zh);
      const quota = result?.capabilities && quotaSourceLabel(result.capabilities.quotaSource, zh);
      const knownProtocols: Record<string, string> = { peer: 'Peer Native', codex_app_server: 'App-Server', claude_stream_json: 'stream-json' };
      return <article className="llm-runtime-card" key={instanceId}>
        <span className="llm-runtime-tile"><ExecutorIcon size={18} kind={executorKindFromRuntime(kind)} /></span>
        <div className="llm-runtime-copy"><div><strong>{engineLabel(kind, zh)}</strong> <code>{knownProtocols[protocol] ?? protocol}</code> {result?.version && state !== 'gated' && state !== 'ready' && <code>v{result.version}</code>}</div>
          {details ? <small>{details}</small>
            : kind === 'peer' ? <small>{zh ? `已连接 ${modelCount} 个模型` : `${modelCount} connected models`}</small>
            : state === 'ready' && quota && <small>{zh ? '额度来源' : 'Quota source'} · {quota}</small>}
        </div><div className="llm-runtime-actions"><span className="llm-runtime-status" role="status" data-state={state}>
          {engineStatus(observation, zh)}{state === 'ready' && result?.version ? ` · v${result.version}` : ''}</span><button type="button" className="ui-button" aria-busy={!!observation?.busy} disabled={observation?.busy}
            onClick={() => void probeRuntime(kind)}>{result || observation?.error ? (zh ? '重新检测' : 'Probe again') : (zh ? '检测' : 'Probe')}</button></div>
      </article>;
    })}</div>
    <small>{zh ? '检测在隔离临时目录执行版本检查和协议握手。' : 'Probes check the version and protocol handshake in an isolated temporary directory.'}</small>
  </section>;
}
