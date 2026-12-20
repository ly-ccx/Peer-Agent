import type { RuntimeCapabilities, RuntimeKind } from '@peer-agent/protocol';
import type { RuntimeDirectoryEntry } from './runtimeDirectoryState';

export const engineLabel = (kind: RuntimeKind, _zh: boolean) =>
  ({ peer: 'Peer Core', codex: 'Codex CLI', claude_code: 'Claude Code', acp: 'ACP' })[kind];

const quotaSourceLabels: Record<RuntimeCapabilities['quotaSource'], readonly [string, string]> = {
  subscription: ['订阅窗口', 'Subscription window'],
  api_ledger: ['用量账本', 'Usage ledger'],
  log: ['本机日志', 'Local logs'],
  combined: ['订阅与账本', 'Subscription and ledger'],
};

export function quotaSourceLabel(source: RuntimeCapabilities['quotaSource'], zh: boolean) {
  return quotaSourceLabels[source]?.[zh ? 0 : 1];
}

export function engineState(entry: RuntimeDirectoryEntry, checking = false) {
  if (!entry.instance.enabled) return 'disabled';
  if (checking) return 'checking';
  const probe = entry.probe;
  const code = probe?.diagnostic ?? probe?.admissionCode;
  if (code === 'runtime_account_unverified') return 'unverified';
  if (code === 'runtime_acp_auth_required' || code === 'codex_unauthorized') return 'needsLogin';
  if (code === 'runtime_catalog_probe_timeout' || code === 'runtime_model_catalog_timeout') return 'timedOut';
  if (entry.manifest.category === 'builtin' || probe?.admitted) return 'ready';
  if (probe?.diagnostic === 'runtime_not_installed') return 'missing';
  if (probe?.diagnostic === 'runtime_spawn_failed') return 'spawnFailed';
  if (probe?.diagnostic === 'runtime_probe_timeout') return 'timedOut';
  if (probe?.protocol) return 'gated';
  if (probe) return 'unavailable';
  return entry.source === 'discovered' ? 'detected' : 'unprobed';
}

export function engineStatus(entry: RuntimeDirectoryEntry, zh: boolean, checking = false) {
  const labels = {
    unverified: ['账号目录未验证', 'Account catalog unverified'],
    disabled: ['已停用', 'Disabled'],
    checking: ['检测中…', 'Probing…'],
    ready: ['就绪', 'Ready'],
    gated: ['仅探测', 'Probe only'],
    missing: ['未检测到 CLI', 'CLI not detected'],
    spawnFailed: ['CLI 启动失败', 'CLI failed to start'],
    timedOut: ['检测超时', 'Probe timed out'],
    needsLogin: ['待登录', 'Sign-in required'],
    unavailable: ['探测失败', 'Probe failed'],
    detected: ['已发现 · 待检测', 'Discovered · probe pending'],
    unprobed: ['尚未检测', 'Not probed'],
  };
  const state = engineState(entry, checking);
  const label = labels[state][zh ? 0 : 1];
  return entry.probe?.version && state !== 'checking' ? `${label} · v${entry.probe.version}` : label;
}

/** Quiet boundary for an admitted ACP engine. Absent until the probe is ready. */
export function acpBoundaryNote(entry: RuntimeDirectoryEntry, zh: boolean) {
  if (engineState(entry) !== 'ready' || entry.manifest.transport !== 'acp_stdio') return undefined;
  const floor = entry.manifest.acpPolicy?.verifiedVersion;
  if (floor) {
    return zh
      ? `已接入 ACP 权限回调与环境策略锁（v${floor} 及以上已验证）。`
      : `Connected with ACP permission callbacks and environment policy lock (verified for v${floor}+).`;
  }
  return zh
    ? '已接入标准 ACP 权限回调；引擎进程内未触发回调的自主操作遵循其自身安全策略。'
    : "Connected via standard ACP permission callbacks; autonomous in-process actions follow the engine's own policy.";
}

export function engineDetails(entry: RuntimeDirectoryEntry, zh: boolean) {
  const probe = entry.probe;
  if (!probe || probe.admitted) return undefined;
  const diagnostic = probe.diagnostic ?? probe.admissionCode;
  return probe.admissionBlockers.length
    ? probe.admissionBlockers.map(blocker => runtimeReason(blocker.code, zh, blocker.reason)).join(' ')
    : diagnostic ? runtimeReason(diagnostic, zh) : undefined;
}

const reasons: Record<string, [string, string]> = {
  RUNTIME_INSTANCE_REVISION_CONFLICT: ['配置已在别处更新。请重新载入最新配置后再保存。', 'The configuration changed elsewhere. Reload it before saving again.'],
  RUNTIME_INSTANCE_NOT_ADMITTED: ['Core 尚未准入此实例。请检查诊断并重新检测。', 'Core has not admitted this instance. Check diagnostics and probe again.'],
  RUNTIME_BINDING_REJECTED: ['当前会话无法切换到所选引擎或模型，请检查引擎状态后重试。', 'This conversation could not switch to the selected engine or model. Check the engine status and try again.'],
  RUNTIME_ADMISSION_BLOCKED: ['所选引擎尚未通过本机准入检测，请检查登录与配置后重新检测。', 'The selected engine has not passed local admission checks. Check sign-in and settings, then probe again.'],
  CONVERSATION_RUNTIME_REJECTED: ['当前会话拒绝切换到所选引擎，请检查会话状态后重试。', 'This conversation rejected the engine switch. Check the conversation state and try again.'],
  CONVERSATION_LEGACY_READONLY: ['当前历史会话为只读状态，无法切换引擎。', 'This archived conversation is read-only and cannot switch engines.'],
  CONVERSATION_HANDED_OFF_READONLY: ['当前会话已交接为只读，请在新会话中切换引擎。', 'This conversation was handed off and is read-only. Switch engines in the new conversation.'],
  runtime_scope_mismatch: ['所选引擎与当前作用域不匹配，请选择其他引擎。', 'The selected engine does not match this scope. Choose another engine.'],
  runtime_account_generation_changed: ['实例账号代次已变更。', 'The runtime account has changed.'],
  CONVERSATION_RUNTIME_UNAVAILABLE: ['所选引擎实例暂不可用。', 'The selected engine instance is unavailable.'],
  CONVERSATION_RUNTIME_LOCKED: ['当前对话暂不可切换该引擎，请检查引擎状态或新开对话。', 'This conversation cannot switch to that engine right now. Check the engine status or start a new chat.'],
  RUNTIME_INSTANCE_NOT_FOUND: ['此实例已不存在，请选择其他引擎。', 'This instance is missing. Choose another engine.'],
  RUNTIME_INSTANCE_INVALID_BINARY: ['请选择存在且可执行的本机文件。', 'Choose an existing executable file.'],
  RUNTIME_INSTANCE_INVALID_CONFIG_DIR: ['请填写存在的独立配置目录。', 'Enter an existing dedicated configuration directory.'],
  RUNTIME_INSTANCE_INVALID_PATH: ['请填写安全的绝对路径。', 'Enter a safe absolute path.'],
  RUNTIME_INSTANCE_INVALID_LAUNCH_ARGS: ['只支持 ACP 模式参数 acp、--acp 或 --experimental-acp。', 'Use only one ACP mode argument: acp, --acp, or --experimental-acp.'],
  RUNTIME_INSTANCE_INVALID_CONFIG: ['请检查实例名称和配置字段。', 'Check the instance name and configuration fields.'],
  runtime_acp_policy_unverified: ['协议已握手，当前版本的权限回调尚未通过准入。', 'The protocol handshake passed. Permission callbacks for this version await admission.'],
  runtime_acp_auth_required: ['引擎已安装，还需要完成本机登录。', 'The engine is installed and still needs a local sign-in.'],
  RUNTIME_INSTALL_CHECKSUM_MISMATCH: ['官方包校验没有通过，已清理未完成的安装。', 'The official package checksum did not match. The incomplete install was removed.'],
  RUNTIME_INSTALL_PREREQ_MISSING: ['本机还缺少安装这个引擎所需的工具。', 'This computer is missing a tool required to install the engine.'],
  RUNTIME_INSTALL_IN_PROGRESS: ['这个引擎正在安装，请等当前安装结束。', 'This engine is already being installed.'],
  RUNTIME_INSTALL_DOWNLOAD_FAILED: ['官方包下载没有完成，请检查网络后重试。', 'The official package download did not finish. Check the network and retry.'],
  RUNTIME_INSTALL_URL_REJECTED: ['官方安装地址不可用。', 'The official install address was rejected.'],
  RUNTIME_INSTALL_UNSUPPORTED: ['这个引擎没有可一键安装的官方分发。', 'This engine has no managed official distribution.'],
  RUNTIME_INSTALL_EXTRACT_REJECTED: ['官方包解压被拒绝，已清理未完成的安装。', 'The package extract was rejected. The incomplete install was removed.'],
  RUNTIME_INSTALL_ENTRY_MISSING: ['安装完成，但没有找到可执行入口。', 'The install finished without an executable entry.'],
  RUNTIME_INSTALL_PACKAGE_FAILED: ['隔离预装没有成功。', 'The isolated package install failed.'],
  runtime_version_unsupported: ['本机版本低于已验证下限，请升级后再使用。', 'This build is older than the verified minimum. Upgrade it before use.'],
  runtime_config_dir_unavailable: ['无法访问该配置目录。', 'The configuration directory is unavailable.'],
  runtime_pool_unavailable: ['无法读取运行池，请重试。', 'The process pool is unavailable. Try again.'],
  runtime_not_installed: ['未在本机可执行路径检测到 CLI，安装后可重新检测。', 'No CLI was detected on the local executable search path. Install it, then probe again.'],
  runtime_hard_round_limit_unverified: ['尚未验证派发前的硬轮数上限。', 'The pre-dispatch round limit is unverified.'],
  runtime_tree_containment_unverified: ['尚未验证所有后代进程均可收容。', 'Containment of all descendant processes is unverified.'],
  runtime_private_approval_unverified: ['尚未验证所有工具路径均有阻断式审批。', 'Blocking approval is unverified on some tool paths.'],
  runtime_model_catalog_unavailable: ['未能读取引擎模型列表，可重新检测。', 'The engine model list is unavailable. Probe again to retry.'],
  runtime_model_unavailable: ['所选模型未出现在引擎模型列表中。', 'The selected model is unavailable for this engine.'],
  runtime_model_outside_scope: ['模型超出该 Bot 的作用域。', 'The model is outside this bot’s scope.'],
  runtime_effort_unavailable: ['引擎未提供该强度。', 'This effort is unavailable for the engine.'],
  runtime_kind_reserved: ['此引擎仍处于预留阶段。', 'This engine is reserved for a future release.'],
  runtime_profile_unavailable: ['所选引擎配置不可用。', 'The selected engine profile is unavailable.'],
  invalid_runtime_binding: ['引擎配置无效。', 'The engine configuration is invalid.'],
  runtime_probe_directory: ['无法准备隔离检测目录。', 'The isolated probe directory is unavailable.'],
  runtime_probe_timeout: ['检测超时，可重新检测。', 'The probe timed out. Probe again to retry.'],
  runtime_catalog_probe_timeout: ['模型目录探测超时，可重新探测。', 'The model catalog probe timed out. Probe again to retry.'],
  runtime_host_admission_unverified: ['尚未确认此引擎可以运行生产回合。', 'Core has yet to admit this engine for production turns.'],
  runtime_protocol_timeout: ['协议握手超时。', 'The protocol handshake timed out.'],
  runtime_spawn_failed: ['请检查可执行权限和运行依赖，再重新检测。', 'Check executable permissions and runtime dependencies, then probe again.'],
  runtime_invalid_version: ['无法识别 CLI 版本。', 'The CLI version is unrecognized.'],
  runtime_stop_unconfirmed: ['尚未确认检测进程已退出。', 'Probe process termination is unconfirmed.'],
  runtime_handshake_failed: ['协议握手失败。', 'The protocol handshake failed.'],
  runtime_schema_incompatible: ['CLI 协议版本不兼容。', 'The CLI protocol schema is incompatible.'],
  runtime_schema_unavailable: ['未能读取 CLI 协议。', 'The CLI protocol schema is unavailable.'],
  codex_unauthorized: ['当前账号没有模型目录访问权限，请检查登录状态。', 'Catalog access denied. Check your sign-in.'],
  runtime_catalog_cursor_loop: ['目录分页游标重复。', 'The catalog repeated a cursor.'],
  runtime_catalog_invalid_cursor: ['目录分页游标无效。', 'Invalid catalog cursor.'],
  runtime_catalog_page_limit: ['目录超过分页上限。', 'Catalog page limit exceeded.'],
  runtime_frame_limit: ['引擎响应过大。', 'Engine response too large.'],
  runtime_account_unverified: ['账号目录未验证，保存实例后可检测。', 'Account catalog unverified. Save the instance to check it.'],
  runtime_model_catalog_timeout: ['模型目录查询超时，请重新检测。', 'Catalog query timed out. Re-check the engine.'],
  runtime_probe_unavailable: ['暂时无法读取引擎检测结果。', 'The engine probe result is unavailable.'],
  runtime_save_failed: ['未收到引擎配置保存回执。', 'No receipt was returned for this engine change.'],
  peer_core_not_ready: ['Core 暂不可达。', 'Core is unavailable.'],
};
export function runtimeReason(code: string, zh: boolean, fallback?: string) {
  return reasons[code]?.[zh ? 0 : 1] ?? fallback ?? code;
}

export type AcpCatalogNotice = 'none' | 'auth' | 'failed' | 'undeclared';

const catalogFailures = new Set([
  'runtime_catalog_probe_timeout',
  'runtime_acp_method_unsupported',
  'runtime_acp_request_failed',
  'runtime_invalid_frame',
  'runtime_disconnected',
  'runtime_protocol_timeout',
  'runtime_model_catalog_unavailable',
]);

/** Why an ACP engine has no selectable models. Peer and admitted catalogs stay quiet. */
export function acpCatalogNotice(entry: RuntimeDirectoryEntry | undefined): AcpCatalogNotice {
  if (!entry || entry.manifest.transport !== 'acp_stdio') return 'none';
  const code = entry.probe?.diagnostic ?? entry.probe?.admissionCode ?? '';
  if (code === 'runtime_acp_auth_required') return 'auth';
  if (catalogFailures.has(code)) return 'failed';
  const models = entry.probe?.capabilities?.models ?? [];
  if (entry.probe?.admitted && models.length === 0) return 'undeclared';
  return 'none';
}

export function acpCatalogNoticeCopy(kind: AcpCatalogNotice, zh: boolean) {
  if (kind === 'auth') {
    return zh
      ? '该引擎当前未登录，暂无法拉取可用模型'
      : 'Sign in to this engine to load available models.';
  }
  if (kind === 'failed') {
    return zh
      ? '未能拉取模型列表（探测超时或出错）'
      : 'Could not load models from this engine.';
  }
  if (kind === 'undeclared') {
    return zh
      ? '该引擎未声明可选模型，将使用默认模型'
      : 'This engine did not declare selectable models. The default model will be used.';
  }
  return undefined;
}
