export const persistentWorkspaceZh = {
  'workspace.pages': '文档',
  'workspace.routines': '例行',
  'workspace.vault': '规则',
  'workspace.approval.allow_once': '允许一次',
  'workspace.approval.allow_always': '始终允许（写入 Vault）',
  'workspace.approval.deny': '拒绝',
  'workspace.approval.scope': '作用范围：{scope}',
  'workspace.approval.owner': '审批归属原发言 Bot',
  'workspace.approval.openRule': '去 Vault 撤销 →',
} as const;
export type PersistentWorkspaceKey = keyof typeof persistentWorkspaceZh;

export const persistentWorkspaceEn = {
  'workspace.pages': 'Pages',
  'workspace.routines': 'Routines',
  'workspace.vault': 'Vault',
  'workspace.approval.allow_once': 'Allow once',
  'workspace.approval.allow_always': 'Always allow (Vault)',
  'workspace.approval.deny': 'Deny',
  'workspace.approval.scope': 'Scope: {scope}',
  'workspace.approval.owner': 'Approval owner',
  'workspace.approval.openRule': 'Review in Vault →',
} satisfies Record<PersistentWorkspaceKey, string>;
