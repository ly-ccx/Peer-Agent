import type { I18nRuntime } from '@peer-agent/i18n';
import type { ModelRoutingMenuOption } from '@peer-agent/protocol';
import { effortShortLabel } from '../../chat/state/preferences.ts';
import type { DrawerSession } from '../state/drawerState';

function placeholderModel(value: string | undefined) {
  return !value || value.trim().toLowerCase() === 'default';
}

function splitComposite(value: string | undefined) {
  if (!value?.includes('::')) return { provider: undefined, model: undefined };
  const index = value.lastIndexOf('::');
  const provider = value.slice(0, index).trim();
  const model = value.slice(index + 2).trim();
  return {
    provider: placeholderModel(provider) ? undefined : provider,
    model: placeholderModel(model) ? undefined : model,
  };
}

function sameIdentity(left: string | undefined, right: string | undefined) {
  return Boolean(left && right && (left === right || left === right.split('::').at(-1)));
}

export function frozenTaskModel(session: DrawerSession, models: readonly ModelRoutingMenuOption[], i18n: I18nRuntime) {
  const fromProvider = splitComposite(session.modelProviderId);
  const fromLabel = splitComposite(session.modelLabel);
  const modelId = !placeholderModel(session.modelId) ? session.modelId : fromProvider.model || fromLabel.model;
  const providerId = fromProvider.provider
    || (!placeholderModel(session.modelProviderId) && !session.modelProviderId?.includes('::') ? session.modelProviderId : undefined);
  const rawProvider = session.modelProviderId;
  const matchesProvider = (item: ModelRoutingMenuOption) => Boolean(
    providerId && (item.id === providerId || item.id === rawProvider || item.groupId === providerId),
  );
  const model = models.find(item => matchesProvider(item) && sameIdentity(item.model, modelId))
    ?? (modelId ? models.find(item => item.model === modelId) : undefined)
    ?? (!modelId && providerId ? models.find(matchesProvider) : undefined);
  const recorded = !placeholderModel(session.modelLabel) && session.modelLabel !== providerId && session.modelLabel !== rawProvider
    ? session.modelLabel : undefined;
  const name = model?.label || modelId || recorded;
  if (!name || placeholderModel(name)) return null;
  const effort = session.modelEffort && !placeholderModel(session.modelEffort)
    ? effortShortLabel(session.modelEffort, i18n.locale.startsWith('zh')) : undefined;
  return {
    name,
    effort,
    title: effort ? i18n.t('projectAgent.task.frozenModelWithEffort', { name, effort })
      : i18n.t('projectAgent.task.frozenModel', { name }),
  };
}

export type FrozenTaskModel = NonNullable<ReturnType<typeof frozenTaskModel>>;
