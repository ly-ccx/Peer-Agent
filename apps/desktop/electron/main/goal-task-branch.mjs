import { resolveGitBranchPrefix } from '@peer-agent/system-context';
import { createGoalTaskBranchAdapter as createPortableAdapter } from './host-runtime/index.mjs';
export { slugifyTaskBranchName, planNeedsTaskBranch } from './host-runtime/index.mjs';
export function createGoalTaskBranchAdapter(options = {}) {
  return createPortableAdapter({ resolvePrefix: () => resolveGitBranchPrefix(), ...options });
}
