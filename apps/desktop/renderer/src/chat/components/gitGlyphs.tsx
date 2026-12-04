import { PeerIcon } from '../../ui/icons';
export function GitBranchGlyph() {
  return (
    <PeerIcon name="gitBranch" size={12} />
  );
}

export function GitWorktreeGlyph() {
  return (
    <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M12 22V16" />
      <path d="M7 16 12 5l5 11Z" />
    </svg>
  );
}
