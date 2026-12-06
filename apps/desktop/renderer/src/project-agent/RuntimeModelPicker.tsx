import type { RuntimeBinding, RuntimeCapabilities } from '@peer-agent/protocol';
import { ModelPicker } from '../ui/model-picker/ModelPicker';
import { selectionGroupsFromItems } from '../ui/model-picker/modelSelection';
import { isEffortLevel } from '../chat/state/preferences';

const DEFAULT_MODEL = ':runtime-default';

export function RuntimeModelPicker({ binding, name, capabilities, zh, compact, disabled, saving, onChange }: {
  binding: RuntimeBinding;
  name: string;
  capabilities?: RuntimeCapabilities | null;
  zh: boolean;
  compact?: boolean;
  disabled?: boolean;
  saving?: boolean;
  onChange: (binding: RuntimeBinding) => void;
}) {
  const defaultLabel = zh ? '引擎默认模型' : 'Engine default model';
  const models = [
    { value: DEFAULT_MODEL, label: defaultLabel },
    ...(capabilities?.models ?? []).map(model => ({ value: model, label: model })),
  ];
  return <ModelPicker className={compact ? "bot-model-picker" : undefined} variant={compact ? 'compact' : 'field'} isZh={zh}
    busy={saving} selectionDisabled={disabled}
    groups={selectionGroupsFromItems(models.map(model => ({
      ...model, group: name, supportsReasoning: Boolean(capabilities?.efforts.length),
      reasoningEffortLevels: capabilities?.efforts.length ? ['default', ...capabilities.efforts] : undefined,
    })))}
    label={binding.model ?? defaultLabel} title={binding.model ?? defaultLabel} selectedModelId={binding.model ?? DEFAULT_MODEL}
    ariaLabel={zh ? '引擎模型' : 'Engine model'}
    effort={isEffortLevel(binding.effort) ? binding.effort : 'default'}
    onSelectModel={model => onChange({ ...binding, model: model === DEFAULT_MODEL ? undefined : model })}
    onEffortChange={effort => onChange({ ...binding, effort: effort === 'default' ? undefined : effort })}
  />;
}
