import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');

test('release.yml uses pure-Rust package-desktop-nsh.mjs across macOS, Windows, and Linux with zero Electron', () => {
  const yml = readFileSync(join(root, '.github/workflows/release.yml'), 'utf8');
  assert.doesNotMatch(yml, /electron-builder|dist-electron|@peer-agent\/desktop|apps\/desktop\//);
  assert.match(yml, /build-desktop:/);
  assert.match(yml, /scripts\/package-desktop-nsh\.mjs/);
  assert.match(yml, /os:\s*macos-15[\s\S]*target:\s*macos[\s\S]*arch:\s*arm64/);
  assert.match(yml, /os:\s*windows-latest[\s\S]*target:\s*windows[\s\S]*arch:\s*x64/);
  assert.match(yml, /os:\s*ubuntu-24\.04[\s\S]*target:\s*linux[\s\S]*arch:\s*x64/);
  assert.match(yml, /libgtk-4-dev/);
  assert.match(yml, /libpango1\.0-dev/);
  assert.match(yml, /libwebkitgtk-6\.0-dev/);
  assert.match(yml, /libdbus-1-dev/);
  assert.match(yml, /appimagetool/);
  assert.match(yml, /makensis/);
  assert.match(yml, /Peer-Agent-\$\{VERSION\}-arm64\.dmg/);
  assert.match(yml, /Peer-Agent-\$\{VERSION\}-arm64\.zip/);
  assert.match(yml, /Peer-Agent-\$\{VERSION\}-macos-arm64\.tar\.gz/);
  assert.match(yml, /Peer-Agent-Setup-\$\{VERSION\}\.exe/);
  assert.match(yml, /Peer-Agent-\$\{VERSION\}-windows-x64\.zip/);
  assert.match(yml, /Peer-Agent-\$\{VERSION\}-x64\.AppImage/);
  assert.match(yml, /Peer-Agent-\$\{VERSION\}-x64\.deb/);
  assert.match(yml, /Peer-Agent-\$\{VERSION\}-linux-x64\.tar\.gz/);
  assert.match(yml, /SHA256SUMS-macos\.txt/);
  assert.match(yml, /SHA256SUMS-windows\.txt/);
  assert.match(yml, /SHA256SUMS-linux\.txt/);
});

test('release.yml enforces macOS Developer ID, notarization, zero-JIT entitlements, private API audit, and dual Ed25519 manifests', () => {
  const yml = readFileSync(join(root, '.github/workflows/release.yml'), 'utf8');
  assert.match(yml, /codesign --verify --deep --strict/);
  assert.match(yml, /xcrun stapler validate/);
  assert.match(yml, /validateEntitlementsPlist/);
  assert.match(yml, /apps\/desktop-nsh\/lab\/private_api\.py/);
  assert.match(yml, /PEER_NSH_UPDATER_PUBLIC_KEY/);
  assert.match(yml, /NSH_UPDATER_PRIVATE_KEY/);
  assert.match(yml, /apps\/desktop-nsh\/build\/updater-public-key\.txt/);
  assert.match(yml, /"\$PUB_KEY" != "\$PINNED_PUB_KEY"/);
  assert.match(yml, /scripts\/generate-nsh-update-manifests\.mjs/);
  assert.match(yml, /\$\{CHANNEL\}-mac\.yml/);
  assert.match(yml, /\$\{CHANNEL\}-linux\.yml/);
  assert.match(yml, /\$\{CHANNEL\}\.yml/);
  assert.match(yml, /\$\{CHANNEL\}\.json/);
  assert.match(yml, /\$\{CHANNEL\}\.json\.sig/);
  assert.match(yml, /prepare-macos-cli-helper\.mjs/);
});

test('root package.json exposes pure-Rust dist:mac, dist:win, and dist:linux and apps/desktop stays deleted', () => {
  assert.equal(existsSync(join(root, 'apps/desktop')), false);
  const rootPkg = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
  assert.match(rootPkg.scripts['dist:mac'], /scripts\/package-desktop-nsh\.mjs --target macos --arch arm64/);
  assert.match(rootPkg.scripts['dist:win'], /scripts\/package-desktop-nsh\.mjs --target windows --arch x64/);
  assert.match(rootPkg.scripts['dist:linux'], /scripts\/package-desktop-nsh\.mjs --target linux --arch x64/);
  assert.match(rootPkg.scripts.dev, /apps\/desktop-nsh\/Cargo\.toml/);
});

test('README install section documents pure-Rust Linux Desktop AppImage/.deb and dist:linux', () => {
  const en = readFileSync(join(root, 'README.md'), 'utf8');
  const zh = readFileSync(join(root, 'README.zh-CN.md'), 'utf8');
  for (const text of [en, zh]) {
    assert.match(text, /Peer-Agent-<ver>-x64\.AppImage/);
    assert.match(text, /pnpm dist:linux/);
    assert.match(text, /latest-linux\.yml|latest\.json/);
  }
});
