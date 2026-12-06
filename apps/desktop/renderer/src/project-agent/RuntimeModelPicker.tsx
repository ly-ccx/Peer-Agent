import type { RuntimeBinding } from '@peer-agent/protocol';
import { ModelPicker } from '../ui/model-picker/ModelPicker';
import { selectionGroupsFromItems } from '../ui/model-picker/modelSelection';
import { isEffortLevel } from '../chat/state/preferences';
import { engineLabel, useRuntimeObservations } from '../settings/runtimeCatalog';

const DEFAULT_MODEL = ':runtime-default';

export function RuntimeModelPicker({ binding, zh, compact, disabled, saving, onChange }: {
  binding: RuntimeBinding;
  zh: boolean;
  compact?: boolean;
  disabled?: boolean;
  saving?: boolean;
  onChange: (binding: RuntimeBinding) => void;
}) {
  const observation = useRuntimeObservations()[binding.kind];
  const capabilities = observation?.result?.capabilities;
  const group = engineLabel(binding.kind, zh);
  const defaultLabel = binding.kind === 'codex'
    ? zh ? 'Codex 默认模型（跟随本机配置）' : 'Codex default model (local configuration)'
    : zh ? '引擎默认模型' : 'Engine default model';
  const compactDefault = binding.kind === 'codex' && compact
    ? zh ? 'Codex 默认模型' : 'Codex default model'
    : defaultLabel;
  const models = [
    { value: DEFAULT_MODEL, label: defaultLabel },
    ...(capabilities?.models ?? []).map(model => ({ value: model, label: model })),
  ];
  return <ModelPicker className={compact ? "bot-model-picker" : undefined} variant={compact ? 'compact' : 'field'} isZh={zh}
    busy={saving} selectionDisabled={disabled || observation?.result?.admitted !== true}
    groups={selectionGroupsFromItems(models.map(model => ({
      ...model, group, supportsReasoning: Boolean(capabilities?.efforts.length),
      reasoningEffortLevels: capabilities?.efforts.length ? ['default', ...capabilities.efforts] : undefined,
    })))}
    label={binding.model ?? compactDefault} title={binding.model ?? defaultLabel} selectedModelId={binding.model ?? DEFAULT_MODEL}
    ariaLabel={zh ? '引擎模型' : 'Engine model'}
    effort={isEffortLevel(binding.effort) ? binding.effort : 'default'}
    onSelectModel={model => onChange({ ...binding, model: model === DEFAULT_MODEL ? undefined : model })}
    onEffortChange={effort => onChange({ ...binding, effort: effort === 'default' ? undefined : effort })}
  />;
}
