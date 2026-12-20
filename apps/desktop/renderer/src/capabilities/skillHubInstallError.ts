import { createI18n, type TranslationKey } from '@peer-agent/i18n';
/**
 * SkillHub 安装错误码 → 弹窗可读文案。
 *
 * 主进程 `skillhub-verified-installer.mjs` 抛出稳定错误码（如 skillhub_package_md5_mismatch）。
 * Electron IPC 可能包一层 `Error: code` 或 `Error invoking remote method ...: Error: code`，
 * 所以格式化前先抽底层 code，再映射成人话，并附带 code 便于排查。
 */

const ERROR_MESSAGES: Partial<Record<string, TranslationKey>> = {
  workspace_required: 'skillMarket.installError.workspace_required',
  skillhub_marketplace_not_available: 'skillMarket.installError.skillhub_marketplace_not_available',
  skillhub_signature_required: 'skillMarket.installError.skillhub_signature_required',
  skillhub_signature_payload_invalid: 'skillMarket.installError.skillhub_signature_payload_invalid',
  skillhub_hash_version_unsupported: 'skillMarket.installError.skillhub_hash_version_unsupported',
  skillhub_signature_key_unknown: 'skillMarket.installError.skillhub_signature_key_unknown',
  skillhub_signature_key_invalid: 'skillMarket.installError.skillhub_signature_key_invalid',
  skillhub_signature_key_untrusted: 'skillMarket.installError.skillhub_signature_key_untrusted',
  skillhub_signature_issuer_invalid: 'skillMarket.installError.skillhub_signature_issuer_invalid',
  skillhub_signature_invalid: 'skillMarket.installError.skillhub_signature_invalid',
  skillhub_signature_identity_mismatch: 'skillMarket.installError.skillhub_signature_identity_mismatch',
  skillhub_detail_identity_mismatch: 'skillMarket.installError.skillhub_detail_identity_mismatch',
  skillhub_signature_publisher_mismatch: 'skillMarket.installError.skillhub_signature_publisher_mismatch',
  skillhub_signature_coordinate_mismatch: 'skillMarket.installError.skillhub_signature_coordinate_mismatch',
  skillhub_invalid_detail_namespace: 'skillMarket.installError.skillhub_invalid_detail_namespace',
  skillhub_invalid_detail_slug: 'skillMarket.installError.skillhub_invalid_detail_slug',
  skillhub_invalid_detail_owner: 'skillMarket.installError.skillhub_invalid_detail_owner',
  skillhub_signature_content_hash_mismatch: 'skillMarket.installError.skillhub_signature_content_hash_mismatch',
  skillhub_package_md5_mismatch: 'skillMarket.installError.skillhub_package_md5_mismatch',
  skillhub_file_count_mismatch: 'skillMarket.installError.skillhub_file_count_mismatch',
  skillhub_content_hash_mismatch: 'skillMarket.installError.skillhub_content_hash_mismatch',
  skillhub_zip_invalid: 'skillMarket.installError.skillhub_zip_invalid',
  skillhub_zip_size_invalid: 'skillMarket.installError.skillhub_zip_size_invalid',
  skillhub_zip_path_unsafe: 'skillMarket.installError.skillhub_zip_path_unsafe',
  skillhub_zip_symlink_rejected: 'skillMarket.installError.skillhub_zip_symlink_rejected',
  skillhub_zip_duplicate_path: 'skillMarket.installError.skillhub_zip_duplicate_path',
  skillhub_zip_expansion_limit: 'skillMarket.installError.skillhub_zip_expansion_limit',
  skillhub_zip_missing_skill: 'skillMarket.installError.skillhub_zip_missing_skill',
  skillhub_install_failed: 'skillMarket.installError.skillhub_install_failed',
  skill_install_unreadable: 'skillMarket.installError.skill_install_unreadable',
  install_failed: 'skillMarket.installError.install_failed',
  zip_path_escape: 'skillMarket.installError.zip_path_escape',
};

const KNOWN_CODES = Object.keys(ERROR_MESSAGES).sort((a, b) => b.length - a.length);

/** 从 Error.message / IPC 包装串中抽出稳定错误码。 */
export function extractSkillHubInstallErrorCode(raw: unknown): string | null {
  if (raw == null) return null;
  const text = String(raw).trim();
  if (!text) return null;

  // 常见形态：code / Error: code / ... Error: code
  const trailing = text.match(/(?:^|[\s:])([a-z][a-z0-9_]{2,})$/i);
  if (trailing?.[1] && ERROR_MESSAGES[trailing[1]]) return trailing[1];

  for (const code of KNOWN_CODES) {
    if (text === code || text.includes(code)) return code;
  }

  // 未知但像错误码的 snake_case
  const snake = text.match(/\b([a-z][a-z0-9]+(?:_[a-z0-9]+)+)\b/i);
  return snake?.[1] ?? null;
}

export function describeSkillHubInstallErrorCode(code: string | null | undefined, i18n = createI18n()): string {
  const key = code && ERROR_MESSAGES[code];
  if (key) return i18n.t(key);
  return code ? i18n.t('skillMarket.unknownError', { code }) : i18n.t('skillMarket.installError.install_failed');
}

/**
 * 弹窗展示文案：人话 + 底层错误码。
 * 例：安装包 ZIP 的 MD5 与签名记录不一致…（skillhub_package_md5_mismatch）
 */
export function formatSkillHubInstallError(raw: unknown, i18n = createI18n()): string {
  const text = raw == null ? '' : String(raw).trim();
  const code = extractSkillHubInstallErrorCode(text || raw);
  if (!code) {
    return text ? i18n.t('skillMarket.rawError', { text }) : i18n.t('skillMarket.installError.install_failed');
  }
  const human = describeSkillHubInstallErrorCode(code, i18n);
  return ERROR_MESSAGES[code] ? i18n.t('skillMarket.errorWithCode', { human, code }) : human;
}
