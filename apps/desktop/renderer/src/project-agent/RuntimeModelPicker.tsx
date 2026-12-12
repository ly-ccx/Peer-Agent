import { modelReasoningLevels, type RuntimeBinding, type RuntimeCapabilities, type RuntimeInstanceProbeResult } from '@peer-agent/protocol';
import { ModelPicker } from '../ui/model-picker/ModelPicker';
import { selectionGroupsFromItems } from '../ui/model-picker/modelSelection';
import { isEffortLevel } from '../chat/state/preferences';

const DEFAULT_MODEL = ':runtime-default';

export function RuntimeModelPicker({ binding, name, capabilities, routingModels, zh, compact, disabled, saving, onChange }: {
  binding: RuntimeBinding;
  name: string;
  routingModels?: RuntimeInstanceProbeResult['routingModels'];
  capabilities?: RuntimeCapabilities | null;
  zh: boolean;
  compact?: boolean;
  disabled?: boolean;
  saving?: boolean;
  onChange: (binding: RuntimeBinding) => void;
}) {
  const defaultLabel = zh ? '引擎默认模型' : 'Engine default model';
  const levels = (id: string) => {
    const row = routingModels?.find(candidate => candidate.id === id);
    return row ? modelReasoningLevels(row) : capabilities?.efforts ?? [];
  };
  const models = [
    { value: DEFAULT_MODEL, label: defaultLabel },
    ...(capabilities?.models ?? []).map(model => ({ value: model, label: model })),
  ];
  return <ModelPicker className={compact ? "bot-model-picker" : undefined} variant={compact ? 'compact' : 'field'} isZh={zh}
    busy={saving} selectionDisabled={disabled}
    groups={selectionGroupsFromItems(models.map(model => ({
      ...model, group: name,
      reasoningDefaultEffort: routingModels?.find(row => row.id === model.value)?.defaultReasoningEffort,
      supportsReasoning: Boolean(levels(model.value).length),
      reasoningEffortLevels: levels(model.value).length ? [...new Set(['default', ...levels(model.value)])] : undefined,
    })))}
    label={binding.model ?? defaultLabel} title={binding.model ?? defaultLabel} selectedModelId={binding.model ?? DEFAULT_MODEL}
    ariaLabel={zh ? '引擎模型' : 'Engine model'}
    effort={isEffortLevel(binding.effort) ? binding.effort : 'default'}
    onSelectModel={model => onChange({ ...binding, model: model === DEFAULT_MODEL ? undefined : model,
      effort: binding.effort && levels(model).some(id => id === binding.effort) ? binding.effort : undefined })}
    onEffortChange={effort => onChange({ ...binding, effort: effort === 'default' ? undefined : effort })}
  />;
}
