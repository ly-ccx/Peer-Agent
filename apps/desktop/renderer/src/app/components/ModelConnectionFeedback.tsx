import type { LlmProviderConfigView, LlmProviderTestResult } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import { connectionAdvice, modelConnectionBadge } from './llmConnectionStatus';

export function modelConnectionState(model: LlmProviderConfigView, result?: LlmProviderTestResult) {
  if (model.enabled === false) return 'disabled';
  const state = result?.connectionState ?? (result ? (result.success ? 'available' : 'unavailable') : model.connectionState);
  // A partial diagnostic on a specific model can contain a rejected inference
  // request even when the endpoint or credential passed its checks.
  if (state === 'partial' && (result?.errorCategory || model.lastErrorCategory || model.lastDiagnostic?.errorCategory)) {
    return 'needs_attention';
  }
  return state;
}

export function ModelConnectionFeedback({ model, result, testing, testDisabled, zh, onTest, onRepair }: {
  model: LlmProviderConfigView;
  result?: LlmProviderTestResult;
  testing: boolean;
  testDisabled: boolean;
  zh: boolean;
  onTest: () => void;
  onRepair?: () => void;
}) {
  const state = modelConnectionState(model, result);
  const issue = state === 'unavailable' || state === 'needs_attention';
  const diagnostic = result?.diagnostic ?? model.lastDiagnostic;
  const category = result?.errorCategory ?? diagnostic?.errorCategory ?? model.lastErrorCategory;
  const stages = result?.stages ?? diagnostic?.stages;
  const detail = diagnostic?.sanitizedDetail ?? result?.error ?? model.connectionStateReason;
  const additionalDetail = detail && !stages?.some(stage => stage.title === detail) ? detail : undefined;
  const badge = modelConnectionBadge(testing ? 'checking' : state, zh);

  if (!testing && !issue && !result?.success) return null;
  return (
    <div className="provider-test-feedback" data-tone={badge?.tone} role="status">
      <div className="provider-test-summary">
        <span>
          <PeerIcon name={testing ? 'statusDot' : issue ? 'info' : 'check'} size={14} />
          {testing ? badge?.text : issue ? connectionAdvice(category, zh)
            : [badge?.text, result?.latencyMs != null ? `${result.latencyMs} ms` : null].filter(Boolean).join(' · ')}
        </span>
        {issue && !testing && <div className="provider-actions">
          <button type="button" className="provider-quiet-button" onClick={onTest} disabled={testDisabled}>{zh ? '重新测试' : 'Retest'}</button>
          {onRepair && <button type="button" className="provider-quiet-button" onClick={onRepair}>{zh ? '检查设置' : 'Review settings'}</button>}
        </div>}
      </div>
      {!testing && (additionalDetail || !!stages?.length) && (
        <details className="llm-diagnostic-details">
          <summary>
            <PeerIcon name="chevronRight" size={14} className="llm-diagnostic-caret" />
            <span>{zh ? '诊断详情' : 'Diagnostics'}</span>
          </summary>
          {!!stages?.length && <ul className="llm-test-stages">
            {stages.map(stage => <li key={stage.id} className={`stage-${stage.status}`}>
              <PeerIcon name={stage.status === 'passed' ? 'check' : stage.status === 'failed' ? 'close' : 'minus'} size={12} />
              <span title={stage.detail}>{stage.title}</span>
            </li>)}
          </ul>}
          {additionalDetail && <small>{additionalDetail}</small>}
        </details>
      )}
    </div>
  );
}
