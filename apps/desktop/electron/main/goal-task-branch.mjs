import { resolveGitBranchPrefix } from '@peer-agent/protocol';
import { createGoalTaskBranchAdapter as createPortableAdapter } from './host-runtime/project-agent/goal-task-branch.mjs';
export { slugifyTaskBranchName, planNeedsTaskBranch } from './host-runtime/project-agent/goal-task-branch.mjs';
export function createGoalTaskBranchAdapter(options = {}) {
  return createPortableAdapter({ resolvePrefix: () => resolveGitBranchPrefix(), ...options });
}
