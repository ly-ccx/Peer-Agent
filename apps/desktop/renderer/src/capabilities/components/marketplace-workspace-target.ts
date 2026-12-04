import { createI18n, type TranslationKey } from '@peer-agent/i18n';
import type { SkillInstallTarget } from '@peer-agent/protocol';

export function defaultWorkspaceSelection(targets: readonly SkillInstallTarget[]): readonly string[] {
  const available = targets.filter((target) => target.available);
  const target = available.find((target) => target.isActive) ?? available[0];
  return target ? [target.workspaceId] : [];
}

export function workspaceSelectionLabel(names: readonly string[], i18n = createI18n()): string {
  if (names.length > 1) return i18n.t('skillMarket.selectionCount', { count: names.length });
  return names[0] ?? i18n.t('skillMarket.chooseRobot');
}

export function marketplaceInstallLabel(verb: string, scope: 'global' | 'workspace', count: number, i18n = createI18n()): string {
  if (scope === 'global') return i18n.t('skillMarket.installGlobal', { verb });
  return count > 1 ? i18n.t('skillMarket.installSeveral', { verb, count }) : i18n.t('skillMarket.installOne', { verb });
}

export function skillWorkspacePathKey(value: string | null | undefined): string | undefined {
  if (!value) return undefined;
  // Rust canonicalizes Windows paths to the verbatim namespace. The IPC directory uses ordinary paths.
  const normalized = value.replaceAll('\\', '/').replace(/^\/\/\?\/UNC\//i, '//').replace(/^\/\/\?\//, '');
  return /^[A-Za-z]:\/|^\/\//.test(normalized) ? normalized.toLowerCase() : normalized;
}

const TARGET_ERRORS: Readonly<Partial<Record<string, TranslationKey>>> = {
  workspace_install_target_required: 'skillMarket.chooseRobot',
  workspace_install_target_missing: 'skillMarket.targetError.workspace_install_target_missing',
  workspace_install_target_not_directory: 'skillMarket.targetError.workspace_install_target_not_directory',
  workspace_install_target_unreadable: 'skillMarket.targetError.workspace_install_target_unreadable',
  workspace_install_target_not_registered: 'skillMarket.targetError.workspace_install_target_not_registered',
  workspace_install_target_mismatch: 'skillMarket.targetError.workspace_install_target_mismatch',
  workspace_install_target_changed: 'skillMarket.targetError.workspace_install_target_mismatch',
  skill_install_path_conflict: 'skillMarket.targetError.skill_install_path_conflict',
  EACCES: 'skillMarket.targetError.EACCES',
  EPERM: 'skillMarket.targetError.EACCES',
  EROFS: 'skillMarket.targetError.EROFS',
  ENOENT: 'skillMarket.targetError.ENOENT',
  ENOSPC: 'skillMarket.targetError.ENOSPC',
};

export function describeWorkspaceInstallError(error?: string, code?: string, i18n = createI18n()): string | undefined {
  const key = (code && TARGET_ERRORS[code]) || (error && TARGET_ERRORS[error]);
  return key ? i18n.t(key) : undefined;
}
