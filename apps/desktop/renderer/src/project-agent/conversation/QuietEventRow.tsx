import {
  generateAvatar,
  type QuietRailProjection,
  type QuietActorRef,
  type QuietInspectTarget,
  type BotAvatar as Avatar,
} from '@peer-agent/protocol';
import { createContext, useContext, type Dispatch, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { EntityLinkContext, type EntityLinks } from '../../chat/components/markdown/EntityLinkContext';
import { PeerIcon } from '../../ui/icons';
import { BotAvatar } from '../BotAvatar';
import type { QuietAction, QuietState } from '../state/quietFeedInspectorState';
import '../styles/quiet-orchestration-rail.css';

export interface RailProps {
  i18n: I18nRuntime;
  avatar: Avatar;
  label: string;
  workspaceId: string;
  beforeProcessToggle: () => void;
}
export const QuietContext = createContext<{
  state: QuietState;
  dispatch: Dispatch<QuietAction>;
  open: (target: QuietInspectTarget, trigger: HTMLElement, id?: string) => void;
  links: EntityLinks;
} | null>(null);
export function ReplyEntities({ children }: { children: ReactNode }) {
  return (
    <EntityLinkContext.Provider value={useContext(QuietContext)?.links ?? null}>
      {children}
    </EntityLinkContext.Provider>
  );
}
export function ActorIcon({ actor }: { actor: QuietActorRef }) {
  return (
    <BotAvatar
      avatar={generateAvatar(actor.avatarSeed || actor.id)}
      workspaceId={actor.id}
      label={actor.displayName}
    />
  );
}
export function ProviderIcon({ provider, kind }: { provider: QuietActorRef; kind: string }) {
  return /github/i.test(provider.id) || ['pr', 'workflow_run'].includes(kind) ? (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="currentColor">
      <path
        fillRule="evenodd"
        d="M8 1.2a6.8 6.8 0 0 0-2.15 13.25c.34.06.47-.15.47-.33v-1.26c-1.9.41-2.3-.81-2.3-.81-.31-.79-.76-1-.76-1-.62-.42.05-.42.05-.42.68.05 1.05.7 1.05.7.61 1.04 1.6.74 1.99.57.06-.44.24-.74.43-.91-1.52-.17-3.11-.76-3.11-3.38 0-.75.27-1.36.7-1.84-.07-.17-.3-.87.07-1.81 0 0 .58-.19 1.88.7a6.5 6.5 0 0 1 3.42 0c1.3-.89 1.88-.7 1.88-.7.37.94.14 1.64.07 1.81.44.48.7 1.09.7 1.84 0 2.63-1.6 3.2-3.12 3.37.25.21.46.63.46 1.27v1.89c0 .18.13.4.47.33A6.8 6.8 0 0 0 8 1.2Z"
      />
    </svg>
  ) : (
    <PeerIcon name={kind === 'webhook' ? 'globe' : kind === 'process_exit' ? 'terminal' : 'clock'} size={14} />
  );
}
export function QuietEventRow({item,locale}: {item: QuietRailProjection; locale:'zh'|'en'}) {
  return <div data-result={item.resultId} data-attempt={item.attemptId}>
    <span>{item.actorLabel}</span> {item.display[locale]}
  </div>;
}
