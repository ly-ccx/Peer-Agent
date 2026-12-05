import { ExecutorIcon, executorKindFromRuntime } from '../project-agent/ExecutorIcon';
import { engineLabel, engineStatus, probeRuntime, runtimeReason, useRuntimeCatalog, useRuntimeObservations } from './runtimeCatalog';
import './runtime-engines.css';

export function RuntimeEngines({ zh, modelCount }: { zh: boolean; modelCount: number }) {
  const catalog = useRuntimeCatalog();
  const observations = useRuntimeObservations();
  const instances = catalog?.instances ?? [];
  const anyBusy = instances.some(({ kind }) => observations[kind]?.busy);
  return <section className="llm-runtime-engines">
    <header className="llm-connected-band"><h2>{zh ? '执行引擎' : 'Execution engines'}</h2>
      {instances.length > 0 && <span className="llm-connected-meta">{instances.length} {zh ? '个引擎 · Peer 默认就绪' : 'engines · Peer ready'}</span>}
      <button type="button" className="ui-button" disabled={!instances.length || anyBusy}
        onClick={() => void Promise.all(instances.map(({ kind }) => probeRuntime(kind)))}>{zh ? '检测全部' : 'Probe all'}</button>
    </header>
    {catalog?.diagnostic && <p role="status">{runtimeReason(catalog.diagnostic, zh)}</p>}
    <div className="llm-runtime-list">{instances.map(({ kind, instanceId, protocol }) => {
      const observation = observations[kind], result = observation?.result;
      const blockers = result?.admissionBlockers ?? [];
      const diagnostic = observation?.error ?? result?.diagnostic;
      const knownProtocols: Record<string, string> = { peer: 'Peer Native', codex_app_server: 'App-Server', claude_stream_json: 'stream-json' };
      return <article className="llm-runtime-card" key={instanceId}>
        <span className="llm-runtime-tile"><ExecutorIcon size={18} kind={executorKindFromRuntime(kind)} /></span>
        <div className="llm-runtime-copy"><div><strong>{engineLabel(kind, zh)}</strong> <code>{knownProtocols[protocol] ?? protocol}</code> {result?.version && <code>v{result.version}</code>}</div>
          <small>{kind === 'peer' ? (zh ? `默认 · 已连接 ${modelCount} 个模型 · 支持 Browser / Vault / MCP / 独立验收` : `Default · ${modelCount} connected models · Browser / Vault / MCP / independent verification`)
            : blockers.length ? (zh ? '协议已握手 · 仅探针，生产回合受准入门禁限制' : 'Handshake complete · probe only, production turns gated')
            : diagnostic ? runtimeReason(diagnostic, zh) : result?.capabilities ? `${zh ? '额度来源' : 'Quota source'} · ${result.capabilities.quotaSource} · ${result.capabilities.models.length} ${zh ? '个模型' : 'models'}`
            : (zh ? '尚未检测 · 点击检测在隔离临时目录执行零推理握手' : 'Probe for a zero-inference handshake in an isolated temporary directory.')}</small>
          {(blockers.length > 0 || diagnostic) && <div className="llm-runtime-note">{blockers.map(b => <div key={b.code} title={b.reason}>{runtimeReason(b.code, zh, b.reason)} <code>{b.missingCapability}</code></div>)}{diagnostic && <code>{diagnostic}</code>}</div>}
        </div><div className="llm-runtime-actions"><span className="llm-runtime-status" data-state={blockers.length ? 'gated' : !diagnostic && (kind === 'peer' || result?.capabilities && result.protocol) ? 'ready' : undefined}>
          {engineStatus(kind, observation, zh)}</span><button type="button" className="ui-button" aria-busy={!!observation?.busy} disabled={observation?.busy}
            onClick={() => void probeRuntime(kind)}>{observation?.busy ? (zh ? '检测中…' : 'Probing…') : (zh ? '检测' : 'Probe')}</button></div>
      </article>;
    })}</div>
    <small>{zh ? '检测仅在临时隔离目录执行只读握手，零推理、零项目写入。通用 ACP Registry 将在下一阶段接入。' : 'Probes use a read-only handshake in a temporary directory, with zero inference or project writes. ACP Registry support is planned for the next phase.'}</small>
  </section>;
}
