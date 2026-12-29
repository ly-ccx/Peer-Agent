#!/usr/bin/env node
/**
 * Pure-Rust NSH Desktop production packaging toolchain (ADR 166 §7.1–§7.2, Wave 6).
 *
 * Zero Electron / electron-builder dependencies. Supports:
 *   - macOS (`arm64`): Peer Agent.app + Developer ID Hardened Runtime (0 JIT exemptions)
 *     + optional notarization/stapling + P01/private_api gates + .zip / .dmg / .tar.gz
 *   - Windows (`x64` | `arm64`): portable directory + .zip + NSIS transition installer (.exe)
 *   - Linux (`x64` | `arm64`): AppDir + .tar.gz + .deb + .AppImage
 *
 * Usage:
 *   node scripts/package-desktop-nsh.mjs \
 *     --target <macos|windows|linux> --arch <arm64|x64> --version <semver> --out-dir <dir> \
 *     [--nsh-bin <path>] [--core-bin <path>] [--helper-bin <path>] [--skip-build] \
 *     [--sign-identity <id>] [--ad-hoc] [--notarize] [--local-uat-allow-no-timestamp] \
 *     [--allow-missing-makensis] [--allow-missing-appimagetool] [--allow-missing-dpkg-deb] \
 *     [--skip-helper-version-check] [--skip-private-api-check]
 */

import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  chmodSync,
  copyFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const REPOSITORY_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
export const BUNDLE_ID = 'com.peeragent.desktop';
export const PRODUCT_NAME = 'Peer Agent';
export const MACOS_TEAM_ID = '82672N97RP';
export const MACOS_MIN_SYSTEM_VERSION = '14.0';

export const FORBIDDEN_MACOS_ENTITLEMENTS = Object.freeze([
  'com.apple.security.cs.allow-jit',
  'com.apple.security.cs.allow-unsigned-executable-memory',
  'com.apple.security.cs.allow-dyld-environment-variables',
]);

export const REQUIRED_MACOS_ENTITLEMENTS = Object.freeze([
  'com.apple.security.network.client',
  'com.apple.security.files.user-selected.read-write',
]);

const SEMVER_RE = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;

export function assertValidVersion(version) {
  if (typeof version !== 'string' || !SEMVER_RE.test(version.trim())) {
    throw new Error(`Invalid SemVer version: ${JSON.stringify(version)}`);
  }
  return version.trim();
}

export function computeFileSha256(filePath) {
  return createHash('sha256').update(readFileSync(filePath)).digest('hex');
}

export function writeSha256Sums(outDir, filenames) {
  const uniqueSorted = [...new Set(filenames)].sort();
  const lines = uniqueSorted.map((name) => {
    const abs = path.join(outDir, name);
    if (!existsSync(abs)) {
      throw new Error(`Cannot hash missing packaging artifact: ${abs}`);
    }
    return `${computeFileSha256(abs)}  ${name}`;
  });
  const target = path.join(outDir, 'SHA256SUMS.txt');
  writeFileSync(target, `${lines.join('\n')}\n`, 'utf8');
  return { path: target, entries: uniqueSorted.map((name, i) => ({ name, sha256: lines[i].split('  ')[0] })) };
}

export function verifySha256Sums(outDir) {
  const sumsPath = path.join(outDir, 'SHA256SUMS.txt');
  const lines = readFileSync(sumsPath, 'utf8')
    .trim()
    .split('\n')
    .filter(Boolean);
  if (lines.length === 0) {
    throw new Error('SHA256SUMS.txt is empty');
  }
  const verified = [];
  for (const line of lines) {
    const match = /^([0-9a-f]{64})  (.+)$/.exec(line);
    if (!match) {
      throw new Error(`Malformed SHA256SUMS.txt line: ${line}`);
    }
    const [, expected, filename] = match;
    const actual = computeFileSha256(path.join(outDir, filename));
    if (actual !== expected) {
      throw new Error(`SHA-256 mismatch for ${filename}: expected ${expected}, got ${actual}`);
    }
    verified.push({ filename, sha256: actual });
  }
  return verified;
}

/**
 * Fail-closed validator for macOS entitlements XML (both source plist and
 * `codesign -d --entitlements :-` output). Refuses any JIT, unsigned executable
 * memory, or DYLD environment variable exemption.
 */
export function validateEntitlementsPlist(plistText, { requireStandardKeys = true } = {}) {
  if (typeof plistText !== 'string' || !plistText.includes('<dict')) {
    throw new Error('Invalid macOS entitlements plist: missing <dict> payload');
  }
  const forbiddenHits = FORBIDDEN_MACOS_ENTITLEMENTS.filter((key) => plistText.includes(key));
  if (forbiddenHits.length > 0) {
    throw new Error(
      `Forbidden macOS Hardened Runtime entitlement(s) detected (ADR 166 zero-JIT red line): ${forbiddenHits.join(', ')}`,
    );
  }
  if (requireStandardKeys) {
    for (const key of REQUIRED_MACOS_ENTITLEMENTS) {
      const pattern = new RegExp(`<key>\\s*${escapeRegex(key)}\\s*</key>\\s*<true\\s*/>`);
      if (!pattern.test(plistText)) {
        throw new Error(`Missing required macOS entitlement <key>${key}</key><true/>`);
      }
    }
  }
  return { ok: true, forbiddenHits: [], requiredKeys: [...REQUIRED_MACOS_ENTITLEMENTS] };
}

function escapeRegex(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function escapeXml(text) {
  return String(text)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&apos;');
}

export function renderMacInfoPlist({ version }) {
  const cleanVersion = assertValidVersion(version);
  const v = escapeXml(cleanVersion);
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>${BUNDLE_ID}</string>
  <key>CFBundleName</key>
  <string>${PRODUCT_NAME}</string>
  <key>CFBundleDisplayName</key>
  <string>${PRODUCT_NAME}</string>
  <key>CFBundleExecutable</key>
  <string>${PRODUCT_NAME}</string>
  <key>CFBundleShortVersionString</key>
  <string>${v}</string>
  <key>CFBundleVersion</key>
  <string>${v}</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>LSMinimumSystemVersion</key>
  <string>${MACOS_MIN_SYSTEM_VERSION}</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.developer-tools</string>
  <key>CFBundleIconFile</key>
  <string>icon.icns</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleURLName</key>
      <string>${BUNDLE_ID}.deeplink</string>
      <key>CFBundleTypeRole</key>
      <string>Viewer</string>
      <key>CFBundleURLSchemes</key>
      <array>
        <string>peer</string>
      </array>
    </dict>
  </array>
  <key>NSHumanReadableCopyright</key>
  <string>Copyright © 2026 Peer Agent</string>
</dict>
</plist>
`;
}

export function renderWindowsNsisScript({
  templatePath = path.join(REPOSITORY_ROOT, 'apps/desktop-nsh/build/windows-transition.nsi'),
  version,
  stageDir,
  outFile,
  iconFile = path.join(REPOSITORY_ROOT, 'apps/desktop-nsh/build/icon.ico'),
}) {
  const cleanVersion = assertValidVersion(version);
  const template = readFileSync(templatePath, 'utf8');
  const header = [
    '; Auto-parameterized by scripts/package-desktop-nsh.mjs',
    `!define APP_VERSION "${cleanVersion}"`,
    `!define STAGE_DIR "${stageDir}"`,
    `!define OUT_FILE "${outFile}"`,
    `!define ICON_FILE "${iconFile}"`,
    '',
  ].join('\n');
  return `${header}${template}`;
}

export function renderLinuxDesktopEntry() {
  return `[Desktop Entry]
Name=${PRODUCT_NAME}
Comment=Local-first Task Flow Agent
Exec=peer-agent %U
Icon=peer-agent
Type=Application
Categories=Development;
StartupWMClass=${BUNDLE_ID}
MimeType=x-scheme-handler/peer;
Terminal=false
`;
}

export function renderLinuxAppRun() {
  return `#!/bin/sh
set -eu
HERE="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
if [ -z "\${PEER_CORE_BINARY_PATH:-}" ] && [ -x "$HERE/usr/lib/peer-agent/bin/peer-native" ]; then
  export PEER_CORE_BINARY_PATH="$HERE/usr/lib/peer-agent/bin/peer-native"
fi
exec "$HERE/usr/bin/peer-agent" "$@"
`;
}

export function toDebianVersion(semver) {
  const clean = assertValidVersion(semver);
  // Debian sorts `~` strictly before the release (`0.2.0~rc.1 < 0.2.0`).
  return clean.replace('-', '~');
}

export function renderLinuxDebControl({ version, arch = 'x64' }) {
  const debArch = arch === 'arm64' ? 'arm64' : 'amd64';
  const debVersion = toDebianVersion(version);
  return `Package: peer-agent
Version: ${debVersion}
Section: devel
Priority: optional
Architecture: ${debArch}
Maintainer: Peer Agent <release@peeragent.dev>
Depends: libgtk-4-1 (>= 4.14), libpango-1.0-0, libdbus-1-3
Recommends: libwebkitgtk-6.0-4
Homepage: https://github.com/ly-ccx/Peer-Agent
Description: Peer Agent — Local-first Task Flow Agent
 Pure-Rust native desktop client for Peer Agent (GTK 4 / Pango).
`;
}

export function renderLinuxDebMaintainerScripts() {
  const refresh = `#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v update-mime-database >/dev/null 2>&1; then
  update-mime-database /usr/share/mime || true
fi
`;
  return { postinst: refresh, postrm: refresh };
}

export function validateHelperVersionMarker(helperPath, expectedVersion) {
  const cleanVersion = assertValidVersion(expectedVersion);
  const raw = readFileSync(helperPath);
  const needle = Buffer.from(`peer-helper-version:${cleanVersion}!`, 'utf8');
  if (!raw.includes(needle)) {
    throw new Error(
      `peer-credential-helper at ${helperPath} is missing embedded marker "peer-helper-version:${cleanVersion}!". `
      + 'Run scripts/stamp-version.mjs <version> and rebuild before packaging for release.',
    );
  }
  return true;
}

function defaultRun(command, args, options = {}) {
  const result = spawnSync(command, args, {
    encoding: 'utf8',
    maxBuffer: 32 * 1024 * 1024,
    windowsHide: true,
    ...options,
  });
  if (result.error) {
    throw result.error;
  }
  if (result.status !== 0) {
    const details = `${result.stdout ?? ''}\n${result.stderr ?? ''}`.trim();
    const err = new Error(`${command} ${args.join(' ')} exited with status ${result.status}${details ? `:\n${details}` : ''}`);
    err.status = result.status;
    err.stdout = result.stdout ?? '';
    err.stderr = result.stderr ?? '';
    throw err;
  }
  return { stdout: result.stdout ?? '', stderr: result.stderr ?? '' };
}

function commandExists(name, runner = defaultRun) {
  const finder = process.platform === 'win32' ? 'where' : 'which';
  try {
    runner(finder, [name], { stdio: 'pipe' });
    return true;
  } catch {
    return false;
  }
}

export function detectMacSigningIdentity({
  signIdentity,
  adHoc = false,
  env = process.env,
  runner = defaultRun,
} = {}) {
  const explicit = signIdentity || env.CSC_NAME || '';
  if (explicit) {
    return {
      identity: explicit,
      isDeveloperId: explicit !== '-' && explicit.includes('Developer ID Application'),
    };
  }
  if (adHoc) {
    if (env.CSC_LINK) {
      throw new Error('Cannot use --ad-hoc when CSC_LINK is configured (fail-closed)');
    }
    return { identity: '-', isDeveloperId: false };
  }
  const { stdout } = runner('/usr/bin/security', ['find-identity', '-v', '-p', 'codesigning'], {
    stdio: 'pipe',
  });
  const lines = stdout.split('\n');
  for (const line of lines) {
    const m = /"(Developer ID Application:[^"]*\(82672N97RP\))"/.exec(line);
    if (m) {
      return { identity: m[1], isDeveloperId: true };
    }
  }
  throw new Error(
    `No valid "Developer ID Application" signing identity for Team ${MACOS_TEAM_ID} found in keychain. `
    + 'Pass --sign-identity <id> or explicitly opt into --ad-hoc for unsigned CI verification (never silently downgraded).',
  );
}

export function signMacBinary({
  targetPath,
  identity,
  identifier,
  entitlementsPath,
  isDeveloperId = true,
  allowNoTimestamp = false,
  runner = defaultRun,
}) {
  const buildArgs = (timestampArg) => {
    const args = ['--force', '--sign', identity];
    if (isDeveloperId) {
      args.push('--options', 'runtime', timestampArg);
    }
    if (identifier) {
      args.push('--identifier', identifier);
    }
    if (entitlementsPath) {
      args.push('--entitlements', entitlementsPath);
    }
    args.push(targetPath);
    return args;
  };

  try {
    runner('/usr/bin/codesign', buildArgs('--timestamp'), { stdio: 'pipe' });
    return { timestampUsed: isDeveloperId };
  } catch (error) {
    const msg = `${error.message ?? ''}\n${error.stderr ?? ''}`;
    const looksLikeTsaFailure = /timestamp|clock|connect|secure timestamp/i.test(msg);
    if (isDeveloperId && allowNoTimestamp && looksLikeTsaFailure) {
      console.warn(
        `[package-desktop-nsh] Apple TSA unreachable while signing ${path.basename(targetPath)}; `
        + 'falling back to --timestamp=none because --local-uat-allow-no-timestamp was explicitly set.',
      );
      runner('/usr/bin/codesign', buildArgs('--timestamp=none'), { stdio: 'pipe' });
      return { timestampUsed: false };
    }
    throw error;
  }
}

function copyLicenseNotices(repoRoot, destDir) {
  for (const file of ['LICENSE', 'NOTICE']) {
    copyFileSync(path.join(repoRoot, file), path.join(destDir, file));
  }
  for (const file of ['LUCIDE-LICENSE', 'THIRD_PARTY_NOTICES.md']) {
    copyFileSync(path.join(repoRoot, 'apps/desktop-nsh/assets', file), path.join(destDir, file));
  }
}

export function copyCapabilitiesResources(repoRoot, destDir) {
  const srcDir = path.join(repoRoot, 'capabilities');
  if (!existsSync(srcDir)) {
    throw new Error(`Capabilities directory missing: ${srcDir}`);
  }
  mkdirSync(destDir, { recursive: true });
  let count = 0;
  function walk(currentSrc, currentDest) {
    mkdirSync(currentDest, { recursive: true });
    for (const entry of readdirSync(currentSrc, { withFileTypes: true })) {
      const s = path.join(currentSrc, entry.name);
      const d = path.join(currentDest, entry.name);
      if (entry.isDirectory()) {
        walk(s, d);
      } else if (entry.isFile() && entry.name.endsWith('.json')) {
        copyFileSync(s, d);
        count += 1;
      }
    }
  }
  walk(srcDir, destDir);
  if (count === 0) {
    throw new Error(`No capability JSON manifests found in ${srcDir}`);
  }
  return count;
}

export function ensureMarketplaceCatalog(repoRoot, runner = defaultRun) {
  const distDir = path.join(repoRoot, 'marketplace/dist');
  const catalogPath = path.join(distDir, 'catalog.json');
  if (!existsSync(catalogPath)) {
    const builder = path.join(repoRoot, 'marketplace/build-catalog.mjs');
    if (!existsSync(builder)) {
      throw new Error(`Marketplace catalog missing and builder not found: ${builder}`);
    }
    runner(process.execPath, [builder], { cwd: repoRoot, stdio: 'inherit' });
  }
  if (!existsSync(catalogPath)) {
    throw new Error(`Marketplace catalog build failed to produce ${catalogPath}`);
  }
  return distDir;
}

export function copyMarketplaceResources(repoRoot, destDir, { marketplaceDir, runner = defaultRun } = {}) {
  const distDir = marketplaceDir ? path.resolve(marketplaceDir) : ensureMarketplaceCatalog(repoRoot, runner);
  const catalogPath = path.join(distDir, 'catalog.json');
  if (!existsSync(catalogPath)) {
    throw new Error(`Marketplace catalog missing: ${catalogPath}`);
  }
  mkdirSync(destDir, { recursive: true });
  copyFileSync(catalogPath, path.join(destDir, 'catalog.json'));
  const artifactsSrc = path.join(distDir, 'artifacts');
  if (existsSync(artifactsSrc)) {
    cpSync(artifactsSrc, path.join(destDir, 'artifacts'), { recursive: true });
  }
}

function buildReleaseBinaries(repoRoot, runner, target) {
  // cargo rustc passes these arguments only to the selected final executable.
  const macos = target === 'macos';
  const linkArgs = macos ? ['--', '-C', 'link-arg=-Wl,-exported_symbol,_main'] : [];
  for (const selection of [
    ['--manifest-path', 'apps/desktop-nsh/Cargo.toml', '--bin', 'peer-desktop-nsh'],
    ['-p', 'peer-cli', '--bin', 'peer-native'],
    ['-p', 'peer-credential-helper', '--bin', 'peer-credential-helper'],
  ]) {
    runner('cargo', [macos ? 'rustc' : 'build', '--locked', '--release', ...selection, ...linkArgs],
      { cwd: repoRoot, stdio: 'inherit', env: { ...process.env, CARGO_TARGET_DIR: path.join(repoRoot, 'target') } });
  }
}

function defaultBinaryPaths(repoRoot, target) {
  const exe = target === 'windows' ? '.exe' : '';
  return {
    nshBin: path.join(repoRoot, 'target/release', `peer-desktop-nsh${exe}`),
    coreBin: path.join(repoRoot, 'target/release', `peer-native${exe}`),
    helperBin: path.join(repoRoot, 'target/release', `peer-credential-helper${exe}`),
  };
}

function assertFileExists(filePath, label) {
  if (!existsSync(filePath) || !statSync(filePath).isFile()) {
    throw new Error(`${label} binary not found: ${filePath}`);
  }
}

export function verifyMacBundle({
  appPath,
  version,
  arch = 'arm64',
  isDeveloperId = true,
  repoRoot = REPOSITORY_ROOT,
  skipPrivateApiCheck = false,
  skipHelperVersionCheck = false,
  runner = defaultRun,
}) {
  const hostBin = path.join(appPath, 'Contents/MacOS', PRODUCT_NAME);
  const coreBin = path.join(appPath, 'Contents/Resources/bin/peer-native');
  const helperBin = path.join(appPath, 'Contents/Resources/bin/peer-credential-helper');

  // 1. Deep strict codesign verification
  runner('/usr/bin/codesign', ['--verify', '--deep', '--strict', '--verbose=2', appPath], { stdio: 'pipe' });

  // 2. Entitlements zero-JIT / zero-exemption audit
  const entOut = runner('/usr/bin/codesign', ['-d', '--entitlements', ':-', appPath], { stdio: 'pipe' });
  const entCombined = `${entOut.stdout}\n${entOut.stderr}`;
  const xmlStart = entCombined.indexOf('<?xml');
  const entXml = xmlStart >= 0 ? entCombined.slice(xmlStart) : entCombined;
  validateEntitlementsPlist(entXml);

  // 3. Architecture check on all three Mach-O binaries
  const expectedArch = arch === 'x64' ? 'x86_64' : arch;
  for (const [label, bin] of [
    ['host', hostBin],
    ['peer-native', coreBin],
    ['peer-credential-helper', helperBin],
  ]) {
    const actualArch = runner('/usr/bin/lipo', ['-archs', bin], { stdio: 'pipe' }).stdout.trim();
    if (actualArch !== expectedArch) {
      throw new Error(`Mach-O arch mismatch for ${label}: expected ${expectedArch}, got ${actualArch}`);
    }
  }

  // 4. Developer ID TeamIdentifier & per-binary Identifier checks (P01 + prepare-macos-cli-helper.mjs)
  const identities = {};
  if (isDeveloperId) {
    for (const [label, bin, expectedId] of [
      ['host', hostBin, BUNDLE_ID],
      ['peer-native', coreBin, 'peer-native'],
      ['peer-credential-helper', helperBin, 'peer-credential-helper'],
    ]) {
      const dvv = runner('/usr/bin/codesign', ['--display', '--verbose=4', bin], { stdio: 'pipe' });
      const text = `${dvv.stdout}\n${dvv.stderr}`;
      if (!/^Authority=Developer ID Application:/m.test(text)) {
        throw new Error(`${label} missing Developer ID Application authority`);
      }
      if (!new RegExp(`^Identifier=${escapeRegex(expectedId)}\\r?$`, 'm').test(text)) {
        throw new Error(`${label} Identifier mismatch (expected ${expectedId})`);
      }
      if (!new RegExp(`^TeamIdentifier=${MACOS_TEAM_ID}\\r?$`, 'm').test(text)) {
        throw new Error(`${label} TeamIdentifier mismatch (expected ${MACOS_TEAM_ID})`);
      }
      const cdhash = /^CDHash=([0-9a-f]{40})\r?$/m.exec(text)?.[1] ?? null;
      identities[label] = { identifier: expectedId, teamIdentifier: MACOS_TEAM_ID, cdhash };
    }
  }

  // 5. Embedded helper version marker check (`p01_bundle.rs` / `sibling.rs`)
  if (!skipHelperVersionCheck) {
    validateHelperVersionMarker(helperBin, version);
  }

  // 6. Zero private Apple API check (`apps/desktop-nsh/lab/private_api.py`)
  let privateApiStatus = 'SKIPPED';
  if (!skipPrivateApiCheck) {
    const script = path.join(repoRoot, 'apps/desktop-nsh/lab/private_api.py');
    runner('python3', [script, hostBin], { cwd: repoRoot, stdio: 'pipe' });
    privateApiStatus = 'PASS';
  }

  return {
    verified: true,
    entitlementsZeroJit: true,
    arch: expectedArch,
    isDeveloperId,
    identities,
    privateApiStatus,
  };
}

export function packageMacos({
  version,
  arch = 'arm64',
  outDir,
  repoRoot = REPOSITORY_ROOT,
  nshBin,
  coreBin,
  helperBin,
  marketplaceDir,
  skipBuild = false,
  signIdentity,
  adHoc = false,
  notarize = false,
  localUatAllowNoTimestamp = false,
  skipHelperVersionCheck = false,
  skipPrivateApiCheck = false,
  env = process.env,
  runner = defaultRun,
}) {
  const cleanVersion = assertValidVersion(version);
  if (process.platform !== 'darwin') {
    throw new Error('macOS packaging requires a darwin host');
  }
  if (!skipBuild) {
    buildReleaseBinaries(repoRoot, runner, 'macos');
  }
  const defaults = defaultBinaryPaths(repoRoot, 'macos');
  const resolvedNsh = nshBin || defaults.nshBin;
  const resolvedCore = coreBin || defaults.coreBin;
  const resolvedHelper = helperBin || defaults.helperBin;
  assertFileExists(resolvedNsh, 'peer-desktop-nsh');
  assertFileExists(resolvedCore, 'peer-native');
  assertFileExists(resolvedHelper, 'peer-credential-helper');

  const buildDir = path.join(repoRoot, 'apps/desktop-nsh/build');
  const entitlementsPath = path.join(buildDir, 'entitlements.mac.plist');
  validateEntitlementsPlist(readFileSync(entitlementsPath, 'utf8'));

  if (!skipHelperVersionCheck) {
    validateHelperVersionMarker(resolvedHelper, cleanVersion);
  }

  mkdirSync(outDir, { recursive: true });
  const appPath = path.join(outDir, `${PRODUCT_NAME}.app`);
  rmSync(appPath, { recursive: true, force: true });

  const contentsDir = path.join(appPath, 'Contents');
  const macosDir = path.join(contentsDir, 'MacOS');
  const resourcesDir = path.join(contentsDir, 'Resources');
  const binDir = path.join(resourcesDir, 'bin');
  mkdirSync(macosDir, { recursive: true });
  mkdirSync(binDir, { recursive: true });

  for (const dir of [macosDir, binDir]) {
    chmodSync(dir, 0o755);
    const meta = statSync(dir);
    if (!meta.isDirectory() || (meta.mode & 0o777) !== 0o755 || (meta.mode & 0o022) !== 0) {
      throw new Error('P01 executable directory permissions must be 0755');
    }
  }

  // Populate Peer Agent.app
  const hostDest = path.join(macosDir, PRODUCT_NAME);
  const coreDest = path.join(binDir, 'peer-native');
  const helperDest = path.join(binDir, 'peer-credential-helper');
  copyFileSync(resolvedNsh, hostDest);
  copyFileSync(resolvedCore, coreDest);
  copyFileSync(resolvedHelper, helperDest);
  chmodSync(hostDest, 0o755);
  chmodSync(coreDest, 0o755);
  chmodSync(helperDest, 0o755);

  writeFileSync(path.join(contentsDir, 'Info.plist'), renderMacInfoPlist({ version: cleanVersion }), 'utf8');
  copyFileSync(path.join(buildDir, 'icon.icns'), path.join(resourcesDir, 'icon.icns'));

  copyLicenseNotices(repoRoot, resourcesDir);
  copyCapabilitiesResources(repoRoot, path.join(resourcesDir, 'capabilities'));
  copyMarketplaceResources(repoRoot, path.join(resourcesDir, 'marketplace'), { marketplaceDir, runner });

  // Strip extended attributes before signing
  runner('/usr/bin/xattr', ['-cr', appPath], { stdio: 'pipe' });

  // Layered inner-to-outer code signing
  const signing = detectMacSigningIdentity({ signIdentity, adHoc, env, runner });
  const helperSig = signMacBinary({
    targetPath: helperDest,
    identity: signing.identity,
    identifier: 'peer-credential-helper',
    isDeveloperId: signing.isDeveloperId,
    allowNoTimestamp: localUatAllowNoTimestamp,
    runner,
  });
  const coreSig = signMacBinary({
    targetPath: coreDest,
    identity: signing.identity,
    identifier: 'peer-native',
    isDeveloperId: signing.isDeveloperId,
    allowNoTimestamp: localUatAllowNoTimestamp,
    runner,
  });
  const appSig = signMacBinary({
    targetPath: appPath,
    identity: signing.identity,
    entitlementsPath,
    isDeveloperId: signing.isDeveloperId,
    allowNoTimestamp: localUatAllowNoTimestamp,
    runner,
  });

  // Optional Apple notarization + stapling
  let notarized = false;
  if (notarize) {
    const appleId = env.APPLE_ID;
    const applePass = env.APPLE_APP_SPECIFIC_PASSWORD;
    const appleTeam = env.APPLE_TEAM_ID || MACOS_TEAM_ID;
    if (!appleId || !applePass || !appleTeam) {
      throw new Error('--notarize requires APPLE_ID, APPLE_APP_SPECIFIC_PASSWORD, and APPLE_TEAM_ID');
    }
    const tmpNotaryDir = mkdtempSync(path.join(os.tmpdir(), 'peer-nsh-notary-'));
    try {
      const notaryZip = path.join(tmpNotaryDir, 'notary-upload.zip');
      runner('/usr/bin/ditto', ['-c', '-k', '--sequesterRsrc', '--keepParent', appPath, notaryZip], { stdio: 'pipe' });
      runner(
        '/usr/bin/xcrun',
        [
          'notarytool', 'submit', notaryZip,
          '--apple-id', appleId,
          '--password', applePass,
          '--team-id', appleTeam,
          '--wait',
        ],
        { stdio: 'inherit' },
      );
      runner('/usr/bin/xcrun', ['stapler', 'staple', appPath], { stdio: 'inherit' });
      runner('/usr/bin/xcrun', ['stapler', 'validate', appPath], { stdio: 'pipe' });
      notarized = true;
    } finally {
      rmSync(tmpNotaryDir, { recursive: true, force: true });
    }
  }

  // Built-in post-sign gates
  const verification = verifyMacBundle({
    appPath,
    version: cleanVersion,
    arch,
    isDeveloperId: signing.isDeveloperId,
    repoRoot,
    skipPrivateApiCheck,
    skipHelperVersionCheck,
    runner,
  });

  // Produce space-free release archives
  const zipName = `Peer-Agent-${cleanVersion}-${arch}.zip`;
  const dmgName = `Peer-Agent-${cleanVersion}-${arch}.dmg`;
  const tarName = `Peer-Agent-${cleanVersion}-macos-${arch}.tar.gz`;
  const zipPath = path.join(outDir, zipName);
  const dmgPath = path.join(outDir, dmgName);
  const tarPath = path.join(outDir, tarName);
  rmSync(zipPath, { force: true });
  rmSync(dmgPath, { force: true });
  rmSync(tarPath, { force: true });

  // 1. Squirrel.Mac & prepare-macos-cli-helper compatible .zip
  runner('/usr/bin/ditto', ['-c', '-k', '--sequesterRsrc', '--keepParent', appPath, zipPath], { stdio: 'pipe' });

  // 2. UDZO .dmg with /Applications symlink
  const dmgStage = mkdtempSync(path.join(os.tmpdir(), 'peer-nsh-dmg-'));
  try {
    runner('/usr/bin/ditto', [appPath, path.join(dmgStage, `${PRODUCT_NAME}.app`)], { stdio: 'pipe' });
    symlinkSync('/Applications', path.join(dmgStage, 'Applications'));
    runner(
      '/usr/bin/hdiutil',
      ['create', '-volname', PRODUCT_NAME, '-srcfolder', dmgStage, '-ov', '-format', 'UDZO', dmgPath],
      { stdio: 'pipe' },
    );
  } finally {
    rmSync(dmgStage, { recursive: true, force: true });
  }

  // 3. nsh-updater directory/bundle atomic replacement .tar.gz (single top-level `Peer Agent.app/`)
  runner(
    '/usr/bin/tar',
    ['-czf', tarName, `${PRODUCT_NAME}.app`],
    { cwd: outDir, stdio: 'pipe', env: { ...env, COPYFILE_DISABLE: '1' } },
  );

  const checksums = writeSha256Sums(outDir, [zipName, dmgName, tarName]);

  return {
    target: 'macos',
    arch,
    version: cleanVersion,
    appPath,
    signing: {
      identity: signing.identity,
      isDeveloperId: signing.isDeveloperId,
      timestampUsed: helperSig.timestampUsed && coreSig.timestampUsed && appSig.timestampUsed,
      notarized,
    },
    verification,
    artifacts: {
      zip: zipPath,
      dmg: dmgPath,
      tarGz: tarPath,
      sha256Sums: checksums.path,
    },
    checksums: checksums.entries,
  };
}

function createZipFromDirectory(parentDir, dirName, outZipPath, runner = defaultRun) {
  rmSync(outZipPath, { force: true });
  if (process.platform === 'win32') {
    const src = path.join(parentDir, dirName).replaceAll("'", "''");
    const dest = outZipPath.replaceAll("'", "''");
    runner(
      'powershell',
      ['-NoLogo', '-NonInteractive', '-NoProfile', '-Command', `Compress-Archive -Path '${src}' -DestinationPath '${dest}' -Force`],
      { stdio: 'pipe' },
    );
    return;
  }
  // Pure Python stdlib zip archive preserving exact single top-level directory entry
  const py = [
    'import os, sys, zipfile',
    'parent, top, dest = sys.argv[1], sys.argv[2], sys.argv[3]',
    'root = os.path.join(parent, top)',
    'with zipfile.ZipFile(dest, "w", compression=zipfile.ZIP_DEFLATED) as zf:',
    '    for dirpath, dirnames, filenames in os.walk(root):',
    '        dirnames.sort()',
    '        filenames.sort()',
    '        for fn in filenames:',
    '            full = os.path.join(dirpath, fn)',
    '            arc = os.path.relpath(full, parent).replace(os.sep, "/")',
    '            zf.write(full, arc)',
  ].join('\n');
  runner('python3', ['-c', py, parentDir, dirName, outZipPath], { stdio: 'pipe' });
}

export function packageWindows({
  version,
  arch = 'x64',
  outDir,
  repoRoot = REPOSITORY_ROOT,
  nshBin,
  coreBin,
  helperBin,
  marketplaceDir,
  skipBuild = false,
  allowMissingMakensis = false,
  runner = defaultRun,
}) {
  const cleanVersion = assertValidVersion(version);
  if (!skipBuild) {
    buildReleaseBinaries(repoRoot, runner, 'windows');
  }
  const defaults = defaultBinaryPaths(repoRoot, 'windows');
  const resolvedNsh = nshBin || defaults.nshBin;
  const resolvedCore = coreBin || defaults.coreBin;
  const resolvedHelper = helperBin || defaults.helperBin;
  assertFileExists(resolvedNsh, 'peer-desktop-nsh');
  assertFileExists(resolvedCore, 'peer-native');
  assertFileExists(resolvedHelper, 'peer-credential-helper');

  mkdirSync(outDir, { recursive: true });
  const stageName = `Peer-Agent-${cleanVersion}-windows-${arch}`;
  const stageDir = path.join(outDir, stageName);
  rmSync(stageDir, { recursive: true, force: true });

  const resourcesDir = path.join(stageDir, 'resources');
  const binDir = path.join(resourcesDir, 'bin');
  mkdirSync(binDir, { recursive: true });

  copyFileSync(resolvedNsh, path.join(stageDir, `${PRODUCT_NAME}.exe`));
  copyFileSync(resolvedCore, path.join(binDir, 'peer-native.exe'));
  copyFileSync(resolvedHelper, path.join(binDir, 'peer-credential-helper.exe'));
  copyLicenseNotices(repoRoot, resourcesDir);
  copyCapabilitiesResources(repoRoot, path.join(resourcesDir, 'capabilities'));
  copyMarketplaceResources(repoRoot, path.join(resourcesDir, 'marketplace'), { marketplaceDir, runner });

  const zipName = `Peer-Agent-${cleanVersion}-windows-${arch}.zip`;
  const zipPath = path.join(outDir, zipName);
  createZipFromDirectory(outDir, stageName, zipPath, runner);

  const setupName = `Peer-Agent-Setup-${cleanVersion}.exe`;
  const setupPath = path.join(outDir, setupName);
  const renderedNsiPath = path.join(outDir, `windows-transition-${cleanVersion}.nsi`);
  const iconFile = path.join(repoRoot, 'apps/desktop-nsh/build/icon.ico');
  const nsiContent = renderWindowsNsisScript({
    templatePath: path.join(repoRoot, 'apps/desktop-nsh/build/windows-transition.nsi'),
    version: cleanVersion,
    stageDir,
    outFile: setupPath,
    iconFile,
  });
  writeFileSync(renderedNsiPath, nsiContent, 'utf8');

  const hashedFiles = [zipName];
  let installerBuilt = false;
  if (commandExists('makensis', runner)) {
    runner('makensis', [renderedNsiPath], { stdio: 'inherit' });
    assertFileExists(setupPath, 'NSIS setup installer');
    hashedFiles.push(setupName);
    installerBuilt = true;
  } else if (!allowMissingMakensis) {
    throw new Error('makensis not found in PATH; install NSIS or pass --allow-missing-makensis for cross-platform validation');
  }

  const checksums = writeSha256Sums(outDir, hashedFiles);
  return {
    target: 'windows',
    arch,
    version: cleanVersion,
    stageDir,
    renderedNsiPath,
    installerBuilt,
    artifacts: {
      zip: zipPath,
      setupExe: installerBuilt ? setupPath : null,
      sha256Sums: checksums.path,
    },
    checksums: checksums.entries,
  };
}

export function packageLinux({
  version,
  arch = 'x64',
  outDir,
  repoRoot = REPOSITORY_ROOT,
  nshBin,
  coreBin,
  helperBin,
  marketplaceDir,
  skipBuild = false,
  allowMissingAppimagetool = false,
  allowMissingDpkgDeb = false,
  runner = defaultRun,
}) {
  const cleanVersion = assertValidVersion(version);
  if (!skipBuild) {
    buildReleaseBinaries(repoRoot, runner, 'linux');
  }
  const defaults = defaultBinaryPaths(repoRoot, 'linux');
  const resolvedNsh = nshBin || defaults.nshBin;
  const resolvedCore = coreBin || defaults.coreBin;
  const resolvedHelper = helperBin || defaults.helperBin;
  assertFileExists(resolvedNsh, 'peer-desktop-nsh');
  assertFileExists(resolvedCore, 'peer-native');
  assertFileExists(resolvedHelper, 'peer-credential-helper');

  mkdirSync(outDir, { recursive: true });
  const appDirName = `Peer-Agent-${cleanVersion}-linux-${arch}`;
  const appDir = path.join(outDir, `${appDirName}.AppDir`);
  rmSync(appDir, { recursive: true, force: true });

  const usrBin = path.join(appDir, 'usr/bin');
  const usrLib = path.join(appDir, 'usr/lib/peer-agent');
  const usrLibBin = path.join(usrLib, 'bin');
  mkdirSync(usrBin, { recursive: true });
  mkdirSync(usrLibBin, { recursive: true });

  const nshDest = path.join(usrBin, 'peer-agent');
  const coreDest = path.join(usrLibBin, 'peer-native');
  const helperDest = path.join(usrLibBin, 'peer-credential-helper');
  copyFileSync(resolvedNsh, nshDest);
  copyFileSync(resolvedCore, coreDest);
  copyFileSync(resolvedHelper, helperDest);
  chmodSync(nshDest, 0o755);
  chmodSync(coreDest, 0o755);
  chmodSync(helperDest, 0o755);

  copyLicenseNotices(repoRoot, usrLib);
  copyCapabilitiesResources(repoRoot, path.join(usrLib, 'capabilities'));
  copyMarketplaceResources(repoRoot, path.join(usrLib, 'marketplace'), { marketplaceDir, runner });

  const iconSrc = path.join(repoRoot, 'apps/desktop-nsh/build/icon.png');
  copyFileSync(iconSrc, path.join(appDir, 'peer-agent.png'));
  writeFileSync(path.join(appDir, 'peer-agent.desktop'), renderLinuxDesktopEntry(), 'utf8');
  const appRunPath = path.join(appDir, 'AppRun');
  writeFileSync(appRunPath, renderLinuxAppRun(), 'utf8');
  chmodSync(appRunPath, 0o755);

  // 1. Portable tar.gz (single top-level directory `Peer-Agent-<ver>-linux-<arch>.AppDir/`)
  const tarName = `Peer-Agent-${cleanVersion}-linux-${arch}.tar.gz`;
  const tarPath = path.join(outDir, tarName);
  rmSync(tarPath, { force: true });
  runner('tar', ['-czf', tarName, `${appDirName}.AppDir`], { cwd: outDir, stdio: 'pipe' });

  // 2. Debian package staging + optional dpkg-deb build
  const debStage = path.join(outDir, `deb-stage-${cleanVersion}-${arch}`);
  rmSync(debStage, { recursive: true, force: true });
  const debianDir = path.join(debStage, 'DEBIAN');
  const debUsrBin = path.join(debStage, 'usr/bin');
  const debUsrLib = path.join(debStage, 'usr/lib/peer-agent');
  const debApps = path.join(debStage, 'usr/share/applications');
  const debIcons = path.join(debStage, 'usr/share/icons/hicolor/512x512/apps');
  mkdirSync(debianDir, { recursive: true });
  mkdirSync(debUsrBin, { recursive: true });
  mkdirSync(debUsrLib, { recursive: true });
  mkdirSync(debApps, { recursive: true });
  mkdirSync(debIcons, { recursive: true });

  copyFileSync(resolvedNsh, path.join(debUsrLib, 'peer-agent'));
  chmodSync(path.join(debUsrLib, 'peer-agent'), 0o755);
  cpSync(usrLibBin, path.join(debUsrLib, 'bin'), { recursive: true });
  copyLicenseNotices(repoRoot, debUsrLib);
  cpSync(path.join(usrLib, 'capabilities'), path.join(debUsrLib, 'capabilities'), { recursive: true });
  cpSync(path.join(usrLib, 'marketplace'), path.join(debUsrLib, 'marketplace'), { recursive: true });
  const debLauncher = path.join(debUsrBin, 'peer-agent');
  writeFileSync(
    debLauncher,
    '#!/bin/sh\nset -eu\nexport PEER_CORE_BINARY_PATH="${PEER_CORE_BINARY_PATH:-/usr/lib/peer-agent/bin/peer-native}"\nexec /usr/lib/peer-agent/peer-agent "$@"\n',
    'utf8',
  );
  chmodSync(debLauncher, 0o755);

  writeFileSync(path.join(debApps, 'peer-agent.desktop'), renderLinuxDesktopEntry(), 'utf8');
  copyFileSync(iconSrc, path.join(debIcons, 'peer-agent.png'));
  writeFileSync(path.join(debianDir, 'control'), renderLinuxDebControl({ version: cleanVersion, arch }), 'utf8');
  const { postinst, postrm } = renderLinuxDebMaintainerScripts();
  writeFileSync(path.join(debianDir, 'postinst'), postinst, 'utf8');
  writeFileSync(path.join(debianDir, 'postrm'), postrm, 'utf8');
  chmodSync(path.join(debianDir, 'postinst'), 0o755);
  chmodSync(path.join(debianDir, 'postrm'), 0o755);

  const hashedFiles = [tarName];
  const debName = `Peer-Agent-${cleanVersion}-${arch}.deb`;
  const debPath = path.join(outDir, debName);
  let debBuilt = false;
  if (commandExists('dpkg-deb', runner)) {
    rmSync(debPath, { force: true });
    runner('dpkg-deb', ['--build', '--root-owner-group', debStage, debPath], { stdio: 'pipe' });
    hashedFiles.push(debName);
    debBuilt = true;
  } else if (!allowMissingDpkgDeb) {
    throw new Error('dpkg-deb not found in PATH; pass --allow-missing-dpkg-deb for cross-platform validation');
  }

  // 3. Optional AppImage build
  const appImageName = `Peer-Agent-${cleanVersion}-${arch}.AppImage`;
  const appImagePath = path.join(outDir, appImageName);
  let appImageBuilt = false;
  if (commandExists('appimagetool', runner)) {
    rmSync(appImagePath, { force: true });
    runner('appimagetool', [appDir, appImagePath], {
      stdio: 'inherit',
      env: { ...process.env, ARCH: arch === 'arm64' ? 'aarch64' : 'x86_64' },
    });
    chmodSync(appImagePath, 0o755);
    hashedFiles.push(appImageName);
    appImageBuilt = true;
  } else if (!allowMissingAppimagetool) {
    throw new Error('appimagetool not found in PATH; pass --allow-missing-appimagetool for cross-platform validation');
  }

  const checksums = writeSha256Sums(outDir, hashedFiles);
  return {
    target: 'linux',
    arch,
    version: cleanVersion,
    appDir,
    debStage,
    debBuilt,
    appImageBuilt,
    artifacts: {
      tarGz: tarPath,
      deb: debBuilt ? debPath : null,
      appImage: appImageBuilt ? appImagePath : null,
      sha256Sums: checksums.path,
    },
    checksums: checksums.entries,
  };
}

export function parseArgs(argv) {
  const opts = {
    target: null,
    arch: null,
    version: null,
    outDir: null,
    nshBin: null,
    coreBin: null,
    helperBin: null,
    marketplaceDir: null,
    skipBuild: false,
    signIdentity: null,
    adHoc: false,
    notarize: false,
    localUatAllowNoTimestamp: false,
    allowMissingMakensis: false,
    allowMissingAppimagetool: false,
    allowMissingDpkgDeb: false,
    skipHelperVersionCheck: false,
    skipPrivateApiCheck: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`Missing value for ${arg}`);
      i += 1;
      return argv[i];
    };
    switch (arg) {
      case '--target': opts.target = next(); break;
      case '--arch': opts.arch = next(); break;
      case '--version': opts.version = next(); break;
      case '--out-dir': opts.outDir = path.resolve(next()); break;
      case '--nsh-bin': opts.nshBin = path.resolve(next()); break;
      case '--core-bin': opts.coreBin = path.resolve(next()); break;
      case '--helper-bin': opts.helperBin = path.resolve(next()); break;
      case '--marketplace-dir': opts.marketplaceDir = path.resolve(next()); break;
      case '--sign-identity': opts.signIdentity = next(); break;
      case '--skip-build': opts.skipBuild = true; break;
      case '--ad-hoc': opts.adHoc = true; break;
      case '--notarize': opts.notarize = true; break;
      case '--local-uat-allow-no-timestamp': opts.localUatAllowNoTimestamp = true; break;
      case '--allow-missing-makensis': opts.allowMissingMakensis = true; break;
      case '--allow-missing-appimagetool': opts.allowMissingAppimagetool = true; break;
      case '--allow-missing-dpkg-deb': opts.allowMissingDpkgDeb = true; break;
      case '--skip-helper-version-check': opts.skipHelperVersionCheck = true; break;
      case '--skip-private-api-check': opts.skipPrivateApiCheck = true; break;
      default:
        throw new Error(`Unknown argument: ${arg}`);
    }
  }
  if (!['macos', 'windows', 'linux'].includes(opts.target)) {
    throw new Error('--target must be one of: macos, windows, linux');
  }
  if (!['arm64', 'x64'].includes(opts.arch)) {
    throw new Error('--arch must be one of: arm64, x64');
  }
  const rawVersion = opts.version ?? readFileSync(path.join(REPOSITORY_ROOT, 'VERSION'), 'utf8').trim();
  opts.version = assertValidVersion(rawVersion);
  if (!opts.outDir) {
    throw new Error('--out-dir is required');
  }
  return opts;
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  try {
    const opts = parseArgs(process.argv.slice(2));
    let receipt;
    if (opts.target === 'macos') {
      receipt = packageMacos(opts);
    } else if (opts.target === 'windows') {
      receipt = packageWindows(opts);
    } else {
      receipt = packageLinux(opts);
    }
    console.log(JSON.stringify(receipt, null, 2));
  } catch (err) {
    console.error(err instanceof Error ? err.message : String(err));
    process.exit(1);
  }
}
