const unavailable = '[inert],[hidden],[aria-hidden="true"]';
const detailsButton = '.bot-message-action-details, .bot-trace-inline, .bot-reply-context > button, .bot-recovery-history-body > button';
const replyThreadButton = '.bot-reply-thread-bar';

function focusWithoutScrolling(target: HTMLElement | null | undefined): boolean {
  if (!target?.isConnected || target.closest(unavailable) || !target.getClientRects().length) return false;
  target.focus({ preventScroll: true });
  return target.ownerDocument.activeElement === target;
}

/** The saved opener can be a node the virtual list already replaced. */
function liveReplyButton(
  primary: HTMLElement,
  replyId: string | null | undefined,
  preferReplyThread = false,
): HTMLElement | null {
  if (!replyId) return null;
  const doc = primary.ownerDocument as Document & { getElementById?: (id: string) => HTMLElement | null };
  if (typeof doc.getElementById !== 'function') return null;
  const host = doc.getElementById(`bot-msg-${replyId}`);
  if (!host || !primary.contains(host)) return null;
  const root = host.closest<HTMLElement>('.bot-reply, .bot-system') ?? host;
  const button = preferReplyThread
    ? (root.querySelector<HTMLElement>(replyThreadButton) ?? root.querySelector<HTMLElement>(detailsButton))
    : root.querySelector<HTMLElement>(detailsButton);
  return button && primary.contains(button) ? button : null;
}

function messageIdOf(opener: HTMLElement | null): string | null {
  const host = opener?.closest<HTMLElement>('[id^="bot-msg-"]');
  return host?.id.startsWith('bot-msg-') ? host.id.slice('bot-msg-'.length) : null;
}

export function restoreResourceWorkspaceFocus(
  primary: HTMLElement,
  opener: HTMLElement | null,
  replyId: string | null = null,
  preferReplyThread = false,
): void {
  const active = primary.ownerDocument.activeElement;
  // A task action may have already focused its exact message or Composer.
  if (active && primary.contains(active) && !active.closest(unavailable)) return;
  const wantReplyThread = preferReplyThread || Boolean(opener?.classList?.contains('bot-reply-thread-bar'));
  // Closing reply details must return to the button that is mounted now.
  // The node captured at open is often detached after a reflow, while the
  // same message's details control is still in the thread.
  if (focusWithoutScrolling(liveReplyButton(primary, replyId, wantReplyThread))) return;
  if (primary.contains(opener) && focusWithoutScrolling(opener)) return;
  if (focusWithoutScrolling(liveReplyButton(primary, messageIdOf(opener), wantReplyThread))) return;

  const main = primary.querySelector<HTMLElement>('.bot-main');
  // After a virtualized row is removed, leave the conversation at its current reading position.
  if (focusWithoutScrolling(main?.querySelector<HTMLElement>('.bot-thread'))) return;
  for (const composer of main?.querySelectorAll('textarea') ?? []) {
    if (focusWithoutScrolling(composer)) return;
  }
  focusWithoutScrolling(main);
}
