import type { I18nRuntime } from '@peer-agent/i18n';
import type { ModelRoutingMenuOption } from '@peer-agent/protocol';
import { effortShortLabel } from '../../chat/state/preferences.ts';
import type { DrawerSession } from '../state/drawerState';

export function frozenTaskModel(session: DrawerSession, models: readonly ModelRoutingMenuOption[], i18n: I18nRuntime) {
  if (!session.modelLabel) return null;
  const model = models.find(item => item.id === session.modelProviderId && (!session.modelId || item.model === session.modelId));
  const name = model?.label || session.modelLabel;
  const effort = session.modelEffort ? effortShortLabel(session.modelEffort, i18n.locale.startsWith('zh')) : undefined;
  return {
    name,
    effort,
    title: effort ? i18n.t('projectAgent.task.frozenModelWithEffort', { name, effort })
      : i18n.t('projectAgent.task.frozenModel', { name }),
  };
}

export type FrozenTaskModel = NonNullable<ReturnType<typeof frozenTaskModel>>;
