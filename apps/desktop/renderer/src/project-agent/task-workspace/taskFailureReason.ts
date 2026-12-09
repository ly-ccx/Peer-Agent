export interface TaskFailureFact {
  readonly code: string;
  readonly message?: string;
}

/** User-facing failure copy shared by the stage banner and the details drawer. */
export function formatFailureReason(code: string, isZh: boolean): string {
  const knownZh: Record<string, string> = {
    tool_not_projected: '此任务无法使用所需工具',
    WORKER_MODEL_UNAVAILABLE: '工作会话执行模型不可用',
    agent_loop_exhausted: '已达到单次执行的最大工具轮次上限',
    model_timeout: '模型响应超时',
    model_transport_failed: '模型网络连接中断',
    model_stream_interrupted: '模型输出流意外中断',
    model_http_rejected: '模型服务拒绝了本次请求',
    BACKGROUND_VERSION_CHANGED: '执行期间状态发生并发变更，请查看详情',
    permission_denied: '操作被权限边界拒绝',
    git_path_not_found: 'Git 查询路径不存在或无法读取',
    verifier_timeout: '独立核验超时（5 分钟）',
    verifier_permission_denied: '核验会话触发了只读边界限制',
    verifier_report_invalid: '未能读取核验结论，请重新核验',
    verifier_host_interrupted: '执行端重启，结果检查已中断',
    artifact_invalid:
      '子任务结束时未产出有效交付报告（artifact_invalid），可点击详情查看执行轨迹或重新派发。',
  };
  const knownEn: Record<string, string> = {
    tool_not_projected: 'The tool this task needs is unavailable',
    WORKER_MODEL_UNAVAILABLE: 'Worker model is unavailable',
    agent_loop_exhausted: 'Reached the maximum tool-turn limit for this session',
    model_timeout: 'Model request timed out',
    model_transport_failed: 'Model network connection failed',
    model_stream_interrupted: 'Model response stream was interrupted',
    model_http_rejected: 'Model provider rejected the request',
    BACKGROUND_VERSION_CHANGED: 'State changed concurrently during execution. See details',
    permission_denied: 'Action denied by permission boundary',
    git_path_not_found: 'Git query path does not exist or cannot be read',
    verifier_timeout: 'Independent verification timed out',
    verifier_permission_denied: 'Verifier attempted an action outside its read-only boundary',
    verifier_report_invalid: 'The verification result could not be read. Try verifying again.',
    verifier_host_interrupted: 'Verification interrupted by host restart',
    artifact_invalid:
      'The delegated task ended without a valid delivery report (artifact_invalid). Open Details for the trace, or dispatch it again.',
  };
  const dict = isZh ? knownZh : knownEn;
  if (Object.hasOwn(dict, code)) return dict[code];
  return isZh
    ? '子任务在完成确认前中断，请点击「详情」查看失败码与记录'
    : 'The delegated task ended before completion could be confirmed. Open Details for the failure code and diagnostic message.';
}

/** Host prose that is not already the user-facing reason stays folded in diagnostics. */
export function failureDiagnosticText(failure: TaskFailureFact, isZh: boolean): string {
  const message = failure.message?.trim() ?? '';
  if (!message || message === failure.code) return '';
  return message === formatFailureReason(failure.code, isZh) ? '' : message;
}
