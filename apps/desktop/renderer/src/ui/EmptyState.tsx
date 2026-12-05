import type { ReactNode } from 'react';

const labels = {
  empty: ['尚无内容', 'Nothing here yet'],
  filtered: ['没有匹配项', 'No matches'],
  unavailable: ['暂不可读', 'Temporarily unavailable'],
  restricted: ['权限受限', 'Access restricted'],
} as const;

export function EmptyState({ kind, zh, message, children }: {
  kind: keyof typeof labels; zh: boolean; message?: string; children?: ReactNode;
}) {
  return <div className="ui-empty-state" data-kind={kind}>
    <p role="status">{message ?? labels[kind][zh ? 0 : 1]}</p>{children}
  </div>;
}
