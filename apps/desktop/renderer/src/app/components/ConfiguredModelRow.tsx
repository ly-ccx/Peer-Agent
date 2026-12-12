import { PeerIcon } from '../../ui/icons';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { LlmProviderConfigView, LlmProviderTestResult } from '@peer-agent/protocol';
import { useConfirm } from './ConfirmProvider';
import { OverflowMenu } from './OverflowMenu';
import { modelConnectionBadge } from './llmConnectionStatus';
import { selectedModelContextWindow } from './llmModelConfiguration';
import { isOAuthMethod } from './llmSubscriptionQuota';
import { ModelConnectionFeedback, modelConnectionState } from './ModelConnectionFeedback';

function compactTokens(value: number | undefined): string | null {
  if (!value) return null;
  if (value >= 1_000_000) return `${Number((value / 1_000_000).toFixed(1))}M`;
  if (value >= 1_000) return `${Number((value / 1_000).toFixed(1))}K`;
  return String(value);
}

export function ConfiguredModelRow({
  i18n, model, result, testing, testDisabled, duplicating = false,
  onSetDefault, onTest, onRepair, onDuplicate, onEdit, onDelete,
}: {
  readonly i18n: I18nRuntime;
  readonly model: LlmProviderConfigView;
  readonly result?: LlmProviderTestResult;
  readonly testing: boolean;
  readonly testDisabled: boolean;
  readonly duplicating?: boolean;
  readonly onSetDefault: () => void;
  readonly onTest: () => void;
  readonly onRepair: () => void;
  readonly onDuplicate: () => void;
  readonly onEdit: () => void;
  readonly onDelete: () => void;
}) {
  const zh = i18n.locale === 'zh-CN';
  const confirm = useConfirm();
  const label = model.modelLabel || model.model;
  const handleDelete = async () => {
    const ok = await confirm({
      title: zh ? '删除模型' : 'Delete model',
      message: zh
        ? `确认删除模型「${label}」的配置？此操作不可撤销。`
        : `Delete the configuration for model “${label}”? This cannot be undone.`,
      confirmText: zh ? '删除模型' : 'Delete model',
      cancelText: zh ? '取消' : 'Cancel',
      tone: 'danger',
    });
    if (ok) onDelete();
  };
  const state = testing ? 'checking' : modelConnectionState(model, result);
  const issue = state === 'unavailable' || state === 'needs_attention';
  const badge = state === 'available' && result?.latencyMs == null ? null : modelConnectionBadge(state, zh);
  const context = compactTokens(selectedModelContextWindow(model));
  const output = compactTokens(model.maxOutputTokens);
  const currency = model.currency === 'CNY' ? '¥' : '$';
  const inputPrice = model.inputPrice != null ? `${currency}${model.inputPrice}` : undefined;
  const outputPrice = model.outputPrice != null ? `${currency}${model.outputPrice}` : undefined;
  const price = inputPrice && outputPrice ? `${inputPrice}/${outputPrice}`
    : inputPrice ? `${zh ? '输入' : 'Input'} ${inputPrice}`
      : outputPrice ? `${zh ? '输出' : 'Output'} ${outputPrice}` : undefined;
  const summary = [
    context && `${context} ${zh ? '上下文' : 'context'}`,
    output && `${output} ${zh ? '输出' : 'output'}`,
    price,
    model.supportsVision && (zh ? '视觉' : 'Vision'),
    model.supportsReasoning && (zh ? '推理' : 'Reasoning'),
    model.supportsPromptCaching && (zh ? '缓存' : 'Cache'),
  ].filter(Boolean);
  const oauthNotConnected = isOAuthMethod(model.authMethod) && model.oauthStatus?.status !== 'connected';
  const defaultLabel = zh ? '设为默认' : 'Set default';

  return (
    <article className="llm-configured-model-row provider-model-row" data-connection-issue={issue || undefined}>
      <div className="provider-model-top">
        <div className="provider-model-info">
          <div className="provider-model-name">
            <strong>{label}</strong>
            {model.isDefault && <span className="provider-default-label">{zh ? '默认' : 'Default'}</span>}
            {badge && <span className="provider-status" data-tone={badge.tone}>
              <PeerIcon name="statusDot" size={9} />
              {badge.text}{state === 'available' ? ` · ${result?.latencyMs} ms` : ''}
            </span>}
          </div>
          <div className="provider-model-specs">
            <code title={model.model}>{model.model}</code>
            {summary.map(spec => <span key={String(spec)}>{' · '}{spec}</span>)}
          </div>
        </div>
        <div className="provider-model-actions">
          {!model.isDefault && <button className="provider-quiet-button" type="button" onClick={onSetDefault} disabled={oauthNotConnected}>{defaultLabel}</button>}
          <button className="provider-quiet-button provider-icon-button" type="button" onClick={onEdit} disabled={duplicating}
            aria-label={zh ? '编辑模型参数' : 'Edit model settings'} title={zh ? '编辑模型参数' : 'Edit model settings'}>
            <PeerIcon name="settings" size={16} />
          </button>
          <OverflowMenu zh={zh} label={zh ? `${label} 的更多操作` : `More actions for ${label}`} items={[
            { key: 'test', label: zh ? '测试连通性' : 'Test connectivity', disabled: testDisabled, onSelect: onTest },
            ...(!model.isDefault ? [{ key: 'default', label: defaultLabel, disabled: oauthNotConnected, onSelect: onSetDefault }] : []),
            { key: 'duplicate', label: duplicating ? (zh ? '复制中…' : 'Duplicating…') : (zh ? '复制' : 'Duplicate'), disabled: testing || duplicating, onSelect: onDuplicate },
            { key: 'delete', separatorBefore: true, label: zh ? '删除' : 'Delete', danger: true, disabled: testing || duplicating, onSelect: () => void handleDelete() },
          ]} />
        </div>
      </div>
      <ModelConnectionFeedback model={model} result={result} testing={testing} testDisabled={testDisabled} zh={zh} onTest={onTest} onRepair={onRepair} />
    </article>
  );
}
