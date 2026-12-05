import { useEffect, useState, useSyncExternalStore } from 'react';
import type { RuntimeKind, RuntimeProbeResult } from '@peer-agent/protocol';
import { clientApi } from '../clientApi';

type Catalog = Awaited<ReturnType<typeof clientApi.runtimeList>>;
type Observation = { busy?: boolean; result?: RuntimeProbeResult; error?: string };
let observations: Partial<Record<RuntimeKind, Observation>> = {};
const listeners = new Set<() => void>();
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}
function publish(kind: RuntimeKind, value: Observation) {
  observations = { ...observations, [kind]: value };
  for (const notify of listeners) notify();
}
export function useRuntimeObservations() {
  return useSyncExternalStore(subscribe, () => observations, () => observations);
}
export function useRuntimeCatalog() {
  const [catalog, setCatalog] = useState<Catalog>();
  useEffect(() => {
    let live = true;
    void Promise.resolve().then(() => clientApi.runtimeList()).then(value => { if (live) setCatalog(value); }, () => {
      if (live) setCatalog({ schemaVersion: 1, kinds: [], instances: [], diagnostic: 'peer_core_not_ready' });
    });
    return () => { live = false; };
  }, []);
  return catalog;
}
export async function probeRuntime(kind: RuntimeKind) {
  if (observations[kind]?.busy) return;
  publish(kind, { ...observations[kind], busy: true });
  try {
    const result = await clientApi.runtimeProbe({ kind });
    if (result.kind !== kind) throw Error('runtime_probe_mismatch');
    publish(kind, { result });
  } catch {
    publish(kind, { error: 'runtime_probe_unavailable' });
  }
}
export const engineLabel = (kind: RuntimeKind, zh: boolean) =>
  ({ peer: zh ? 'Peer 内置引擎' : 'Peer Built-in', codex: 'Codex CLI', claude_code: 'Claude Code', acp: 'ACP' })[kind];

export function engineStatus(kind: RuntimeKind, observation: Observation | undefined, zh: boolean) {
  const probe = observation?.result;
  if (probe?.diagnostic === 'runtime_not_installed') return zh ? '未安装' : 'Not installed';
  if (probe?.admissionBlockers.length) return zh ? '仅探针' : 'Probe only';
  if (observation?.error || probe?.diagnostic) return zh ? '不可用' : 'Unavailable';
  if (kind === 'peer' || probe?.capabilities && probe.protocol) return zh ? '就绪' : 'Ready';
  return zh ? '未检测' : 'Not probed';
}
const reasons: Record<string, [string, string]> = {
  runtime_not_installed: ['本机未检测到 CLI，安装并登录后可重新检测。', 'Install and sign in to the CLI, then probe again.'],
  runtime_hard_round_limit_unverified: ['尚未验证派发前的硬轮数上限。', 'The pre-dispatch round limit is unverified.'],
  runtime_tree_containment_unverified: ['尚未验证所有后代进程均可收容。', 'Containment of all descendant processes is unverified.'],
  runtime_private_approval_unverified: ['尚未验证所有工具路径均有阻断式审批。', 'Blocking approval is unverified on some tool paths.'],
  runtime_model_outside_scope: ['模型超出该 Bot 的作用域。', 'The model is outside this bot’s scope.'],
  runtime_effort_unavailable: ['引擎未提供该强度。', 'This effort is unavailable for the engine.'],
  runtime_kind_reserved: ['此引擎仍处于预留阶段。', 'This engine is reserved for a future release.'],
  runtime_profile_unavailable: ['所选引擎配置不可用。', 'The selected engine profile is unavailable.'],
  invalid_runtime_binding: ['引擎配置无效。', 'The engine configuration is invalid.'],
  runtime_probe_directory: ['无法准备隔离检测目录。', 'The isolated probe directory is unavailable.'],
  runtime_probe_timeout: ['检测超时，可重新检测。', 'The probe timed out. Probe again to retry.'],
  runtime_protocol_timeout: ['协议握手超时。', 'The protocol handshake timed out.'],
  runtime_spawn_failed: ['本机 CLI 未能启动。', 'The local CLI could not start.'],
  runtime_invalid_version: ['无法识别 CLI 版本。', 'The CLI version is unrecognized.'],
  runtime_stop_unconfirmed: ['尚未确认检测进程已退出。', 'Probe process termination is unconfirmed.'],
  runtime_handshake_failed: ['协议握手失败。', 'The protocol handshake failed.'],
  runtime_schema_incompatible: ['CLI 协议版本不兼容。', 'The CLI protocol schema is incompatible.'],
  runtime_schema_unavailable: ['未能读取 CLI 协议。', 'The CLI protocol schema is unavailable.'],
  runtime_probe_unavailable: ['暂时无法读取引擎检测结果。', 'The engine probe result is unavailable.'],
  runtime_save_failed: ['未收到引擎配置保存回执。', 'No receipt was returned for this engine change.'],
  peer_core_not_ready: ['Core 暂不可达。', 'Core is unavailable.'],
};
export function runtimeReason(code: string, zh: boolean, fallback?: string) {
  return reasons[code]?.[zh ? 0 : 1] ?? fallback ?? code;
}
