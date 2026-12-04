export const persistentWorkspaceZh = {
  'workspace.pages': '文档',
  'workspace.routines': '自动任务',
  'workspace.vault': '权限规则',
  'workspace.approval.allow_once': '仅允许这一次',
  'workspace.approval.allow_always': '始终允许，并保存为规则',
  'workspace.approval.deny': '拒绝',
  'workspace.approval.scope': '作用范围：{scope}',
  'workspace.approval.owner': '发起审批的机器人',
  'workspace.approval.openRule': '前往权限规则撤销',
} as const;
export type PersistentWorkspaceKey = keyof typeof persistentWorkspaceZh;

export const persistentWorkspaceEn = {
  'workspace.pages': 'Pages',
  'workspace.routines': 'Routines',
  'workspace.vault': 'Permission rules',
  'workspace.approval.allow_once': 'Allow once',
  'workspace.approval.allow_always': 'Always allow and save a rule',
  'workspace.approval.deny': 'Deny',
  'workspace.approval.scope': 'Scope: {scope}',
  'workspace.approval.owner': 'Requested by',
  'workspace.approval.openRule': 'Review or revoke the permission rule',
} satisfies Record<PersistentWorkspaceKey, string>;
