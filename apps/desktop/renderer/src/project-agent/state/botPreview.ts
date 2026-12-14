import type { BotListItem } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { matterFailureCopy } from './matterFailurePresentation.ts';
import { unavailablePreview } from './recoveryPresentation.ts';
import { stripPreviewMarkdown } from '../workspace/rosterPreviewFormat.ts';

export function botPreview(item: Pick<BotListItem, 'preview' | 'lastPreviewCard'>, i18n: I18nRuntime): string {
  const card = item.lastPreviewCard;
  if (card?.kind === 'agent_unavailable') return unavailablePreview(card, i18n);
  const cardPreview = card?.kind === 'matter_run_failure'
    ? i18n.t('projectAgent.matterFailure.sidebarRun', {
        title: matterFailureCopy(i18n, card, card.transition).title,
        number: card.number,
        matterTitle: card.title,
      }).trim()
    : card?.kind === 'matter_delivery' ? i18n.t('projectAgent.matterFailure.sidebarDelivery') : '';
  return cardPreview || stripPreviewMarkdown(item.preview).trim();
}
