import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  BUNDLE_ID,
  FORBIDDEN_MACOS_ENTITLEMENTS,
  REPOSITORY_ROOT,
  computeFileSha256,
  detectMacSigningIdentity,
  packageLinux,
  packageMacos,
  packageWindows,
  renderLinuxAppRun,
  renderLinuxDebControl,
  renderLinuxDesktopEntry,
  renderMacInfoPlist,
  renderWindowsNsisScript,
  toDebianVersion,
  validateEntitlementsPlist,
  validateHelperVersionMarker,
  verifySha256Sums,
  writeSha256Sums,
} from './package-desktop-nsh.mjs';

function assertLicenseNotices(dir) {
  for (const source of ['LICENSE', 'NOTICE', 'apps/desktop-nsh/assets/LUCIDE-LICENSE', 'apps/desktop-nsh/assets/THIRD_PARTY_NOTICES.md']) {
    assert.deepEqual(
      readFileSync(path.join(dir, path.basename(source))),
      readFileSync(path.join(REPOSITORY_ROOT, source)),
    );
  }
}

test('macOS Info.plist carries exact CFBundleIdentifier, LSMinimumSystemVersion=14.0, peer:// scheme, and version', () => {
  const xml = renderMacInfoPlist({ version: '0.2.0-rc.1' });
  assert.match(xml, new RegExp(`<key>CFBundleIdentifier</key>\\s*<string>${BUNDLE_ID}</string>`));
  assert.match(xml, /<key>CFBundleExecutable<\/key>\s*<string>Peer Agent<\/string>/);
  assert.match(xml, /<key>CFBundleShortVersionString<\/key>\s*<string>0\.2\.0-rc\.1<\/string>/);
  assert.match(xml, /<key>CFBundleVersion<\/key>\s*<string>0\.2\.0-rc\.1<\/string>/);
  assert.match(xml, /<key>LSMinimumSystemVersion<\/key>\s*<string>14\.0<\/string>/);
  assert.match(xml, /<key>CFBundleURLName<\/key>\s*<string>com\.peeragent\.desktop\.deeplink<\/string>/);
  assert.match(xml, /<key>CFBundleURLSchemes<\/key>\s*<array>\s*<string>peer<\/string>\s*<\/array>/);
  assert.match(xml, /<key>NSHighResolutionCapable<\/key>\s*<true\/>/);
});

test('entitlements gate passes pure-Rust NSH plist and fails closed on any JIT/memory/DYLD exemption', () => {
  const prodPlistPath = path.join(REPOSITORY_ROOT, 'apps/desktop-nsh/build/entitlements.mac.plist');
  const prodXml = readFileSync(prodPlistPath, 'utf8');
  assert.equal(validateEntitlementsPlist(prodXml).ok, true);

  for (const forbidden of FORBIDDEN_MACOS_ENTITLEMENTS) {
    const dirtyXml = prodXml.replace('</dict>', `  <key>${forbidden}</key>\n  <true/>\n</dict>`);
    assert.throws(
      () => validateEntitlementsPlist(dirtyXml),
      new RegExp(forbidden.replaceAll('.', '\\.')),
      `dirty plist containing ${forbidden} MUST fail closed`,
    );
  }

  // Synthetic legacy JIT plist must also be rejected fail-closed.
  const legacyJitPlist = `<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>com.apple.security.cs.allow-jit</key><true/>
  <key>com.apple.security.cs.allow-unsigned-executable-memory</key><true/>
</dict></plist>`;
  assert.throws(() => validateEntitlementsPlist(legacyJitPlist), /allow-jit/);
});

test('signing identity resolution never silently downgrades to ad-hoc when Developer ID is missing', () => {
  assert.throws(
    () => detectMacSigningIdentity({
      adHoc: false,
      env: {},
      runner: () => ({ stdout: '     0 valid identities found\n', stderr: '' }),
    }),
    /never silently downgraded/i,
  );
  assert.throws(
    () => detectMacSigningIdentity({
      adHoc: true,
      env: { CSC_LINK: 'base64-cert' },
      runner: () => ({ stdout: '', stderr: '' }),
    }),
    /fail-closed/i,
  );
  const detected = detectMacSigningIdentity({
    env: {},
    runner: () => ({
      stdout: '  1) ABCDEF "Developer ID Application: Xu Chu (82672N97RP)"\n',
      stderr: '',
    }),
  });
  assert.equal(detected.identity, 'Developer ID Application: Xu Chu (82672N97RP)');
  assert.equal(detected.isDeveloperId, true);
});

test('macOS stages only the bundle icon and restricts exports on final binaries', {
  skip: process.platform !== 'darwin',
}, (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'peer-nsh-mac-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const fixture = path.join(dir, 'binary');
  writeFileSync(fixture, 'peer-helper-version:0.2.0-rc.1!');
  writeFileSync(path.join(dir, 'catalog.json'), '{}');
  const builds = [];
  const staged = new Error('stop before signing');
  assert.throws(() => packageMacos({
    version: '0.2.0-rc.1',
    outDir: dir,
    marketplaceDir: dir,
    nshBin: fixture,
    coreBin: fixture,
    helperBin: fixture,
    runner(command, args) {
      if (command === '/usr/bin/xattr') throw staged;
      assert.equal(command, 'cargo');
      builds.push(args);
    },
  }), (error) => error === staged);

  const resources = path.join(dir, 'Peer Agent.app/Contents/Resources');
  assertLicenseNotices(resources);
  assert.ok(existsSync(path.join(resources, 'icon.icns')));
  assert.ok(!existsSync(path.join(resources, 'app-icons')));
  assert.ok(existsSync(path.join(resources, 'bin', 'peer-native')));
  assert.ok(!existsSync(path.join(resources, 'bin', 'peer')), 'The attempt alias must stay outside the signed bundle');
  assert.deepEqual(builds.map(args => args[args.indexOf('--bin') + 1]),
    ['peer-desktop-nsh', 'peer-native', 'peer-credential-helper']);
  for (const args of builds) {
    assert.equal(args[0], 'rustc');
    assert.deepEqual(args.slice(-3), ['--', '-C', 'link-arg=-Wl,-exported_symbol,_main']);
  }
});

test('helper embedded version marker validator enforces exact version match fail-closed', () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'peer-nsh-helper-marker-'));
  try {
    const helper = path.join(dir, 'peer-credential-helper');
    writeFileSync(helper, Buffer.concat([Buffer.from('ELF'), Buffer.from('peer-helper-version:0.2.0-rc.1!')]));
    assert.equal(validateHelperVersionMarker(helper, '0.2.0-rc.1'), true);
    assert.throws(() => validateHelperVersionMarker(helper, '0.2.0-rc.2'), /peer-helper-version:0\.2\.0-rc\.2!/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('Windows transition NSIS template & cross-platform packaging cover /S, --updated, legacy cleanup, and peer://', () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'peer-nsh-win-pkg-'));
  try {
    const fakeNsh = path.join(dir, 'peer-desktop-nsh.exe');
    const fakeCore = path.join(dir, 'peer-native.exe');
    const fakeHelper = path.join(dir, 'peer-credential-helper.exe');
    const marketDir = path.join(dir, 'marketplace-dist');
    mkdirSync(path.join(marketDir, 'artifacts'), { recursive: true });
    writeFileSync(path.join(marketDir, 'catalog.json'), '{"schemaVersion":1,"skills":[]}\n');
    writeFileSync(path.join(marketDir, 'artifacts/sample.zip'), 'PK\x03\x04');
    writeFileSync(fakeNsh, 'MZ-NSH');
    writeFileSync(fakeCore, 'MZ-CORE');
    writeFileSync(fakeHelper, 'MZ-HELPER');

    const outDir = path.join(dir, 'out');
    const receipt = packageWindows({
      version: '0.2.0-rc.1',
      arch: 'x64',
      outDir,
      nshBin: fakeNsh,
      coreBin: fakeCore,
      helperBin: fakeHelper,
      marketplaceDir: marketDir,
      skipBuild: true,
      allowMissingMakensis: true,
    });

    assert.equal(existsSync(path.join(receipt.stageDir, 'Peer Agent.exe')), true);
    assert.equal(existsSync(path.join(receipt.stageDir, 'resources/bin/peer-native.exe')), true);
    assert.equal(existsSync(path.join(receipt.stageDir, 'resources/bin/peer-credential-helper.exe')), true);
    assert.equal(existsSync(path.join(receipt.stageDir, 'resources/marketplace/catalog.json')), true);
    assertLicenseNotices(path.join(receipt.stageDir, 'resources'));
    assert.equal(existsSync(receipt.artifacts.zip), true);

    const nsi = readFileSync(receipt.renderedNsiPath, 'utf8');
    assert.match(nsi, /!define APP_VERSION "0\.2\.0-rc\.1"/);
    assert.match(nsi, /--updated/);
    assert.doesNotMatch(nsi, /taskkill/i);
    assert.match(nsi, /CloseMainWindow/);
    assert.match(nsi, /IfErrors rollback/);
    assert.match(nsi, /WriteUninstaller .*unins000\.exe/);
    assert.match(nsi, /"UninstallString".*unins000\.exe/);
    assert.match(nsi, /IfSilent/);
    assert.match(nsi, /\$LOCALAPPDATA\\Programs\\\$\{APP_NAME\}/);
    assert.match(nsi, /resources\\app\.asar/);
    assert.match(nsi, /v8_context_snapshot\.bin/);
    assert.match(nsi, /RMDir \/r "\$INSTDIR\\locales"/);
    assert.match(nsi, /Software\\Classes\\peer/);
    assert.equal(/\.peer-agent/i.test(nsi.replace(/^;.*$/gm, '')), false, 'NSIS installer must never touch user data dir');

    const verified = verifySha256Sums(outDir);
    assert.equal(verified.some((entry) => entry.filename === 'Peer-Agent-0.2.0-rc.1-windows-x64.zip'), true);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('Linux AppDir, .desktop, DEBIAN/control GTK4 dependencies, and tar.gz package cleanly cross-platform', () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'peer-nsh-linux-pkg-'));
  try {
    const fakeNsh = path.join(dir, 'peer-desktop-nsh');
    const fakeCore = path.join(dir, 'peer-native');
    const fakeHelper = path.join(dir, 'peer-credential-helper');
    const marketDir = path.join(dir, 'marketplace-dist');
    mkdirSync(path.join(marketDir, 'artifacts'), { recursive: true });
    writeFileSync(path.join(marketDir, 'catalog.json'), '{"schemaVersion":1,"skills":[]}\n');
    writeFileSync(path.join(marketDir, 'artifacts/sample.zip'), 'PK\x03\x04');
    writeFileSync(fakeNsh, '#!/bin/sh\necho nsh\n');
    writeFileSync(fakeCore, '#!/bin/sh\necho core\n');
    writeFileSync(fakeHelper, '#!/bin/sh\necho helper\n');

    const outDir = path.join(dir, 'out');
    const receipt = packageLinux({
      version: '0.2.0-rc.1',
      arch: 'x64',
      outDir,
      nshBin: fakeNsh,
      coreBin: fakeCore,
      helperBin: fakeHelper,
      marketplaceDir: marketDir,
      skipBuild: true,
      allowMissingAppimagetool: true,
      allowMissingDpkgDeb: true,
    });

    assert.equal(existsSync(path.join(receipt.appDir, 'usr/bin/peer-agent')), true);
    assert.equal(existsSync(path.join(receipt.appDir, 'usr/lib/peer-agent/bin/peer-native')), true);
    assert.equal(existsSync(path.join(receipt.appDir, 'usr/lib/peer-agent/bin/peer-credential-helper')), true);
    assert.equal(existsSync(path.join(receipt.appDir, 'usr/lib/peer-agent/marketplace/catalog.json')), true);
    assertLicenseNotices(path.join(receipt.appDir, 'usr/lib/peer-agent'));
    assertLicenseNotices(path.join(receipt.debStage, 'usr/lib/peer-agent'));
    assert.equal(existsSync(path.join(receipt.appDir, 'peer-agent.png')), true);
    assert.equal(existsSync(path.join(receipt.appDir, 'AppRun')), true);
    if (process.platform !== 'win32') {
      assert.notEqual(statSync(path.join(receipt.appDir, 'AppRun')).mode & 0o111, 0);
    }

    const desktop = readFileSync(path.join(receipt.appDir, 'peer-agent.desktop'), 'utf8');
    assert.equal(desktop, renderLinuxDesktopEntry());
    assert.match(desktop, /^Name=Peer Agent$/m);
    assert.match(desktop, /^Exec=peer-agent %U$/m);
    assert.match(desktop, /^StartupWMClass=com\.peeragent\.desktop$/m);
    assert.match(desktop, /^MimeType=x-scheme-handler\/peer;$/m);

    const control = readFileSync(path.join(receipt.debStage, 'DEBIAN/control'), 'utf8');
    assert.equal(control, renderLinuxDebControl({ version: '0.2.0-rc.1', arch: 'x64' }));
    assert.equal(toDebianVersion('0.2.0-rc.1'), '0.2.0~rc.1');
    assert.match(control, /^Version: 0\.2\.0~rc\.1$/m);
    assert.match(control, /libgtk-4-1 \(>= 4\.14\),/);
    assert.match(control, /libpango-1\.0-0/);
    assert.match(control, /libdbus-1-3/);
    assert.match(control, /Recommends: libwebkitgtk-6\.0-4/);
    assert.equal(existsSync(path.join(receipt.debStage, 'DEBIAN/postinst')), true);
    assert.equal(existsSync(path.join(receipt.debStage, 'DEBIAN/postrm')), true);
    assert.equal(existsSync(receipt.artifacts.tarGz), true);

    const verified = verifySha256Sums(outDir);
    assert.equal(verified.some((entry) => entry.filename === 'Peer-Agent-0.2.0-rc.1-linux-x64.tar.gz'), true);
    assert.match(renderLinuxAppRun(), /usr\/bin\/peer-agent/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('SHA256SUMS.txt generation is deterministic and tamper-evident', () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'peer-nsh-sha256-'));
  try {
    writeFileSync(path.join(dir, 'b.zip'), 'payload-b');
    writeFileSync(path.join(dir, 'a.dmg'), 'payload-a');
    const first = writeSha256Sums(dir, ['b.zip', 'a.dmg', 'a.dmg']);
    const text1 = readFileSync(first.path, 'utf8');
    const second = writeSha256Sums(dir, ['a.dmg', 'b.zip']);
    const text2 = readFileSync(second.path, 'utf8');
    assert.equal(text1, text2, 'SHA256SUMS.txt must be byte-deterministic regardless of input order');
    assert.equal(first.entries[0].name, 'a.dmg');
    assert.equal(first.entries[0].sha256, computeFileSha256(path.join(dir, 'a.dmg')));
    assert.equal(verifySha256Sums(dir).length, 2);

    // Tamper 1 byte -> fail-closed
    writeFileSync(path.join(dir, 'a.dmg'), 'payload-X');
    assert.throws(() => verifySha256Sums(dir), /SHA-256 mismatch/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('NSH self-contained desktop icons in apps/desktop-nsh/build are present with valid binary headers', () => {
  const expectedHeaders = [
    ['icon.icns', Buffer.from('icns')],
    ['icon.ico', Buffer.from([0x00, 0x00, 0x01, 0x00])],
    ['icon.png', Buffer.from([0x89, 0x50, 0x4e, 0x47])],
  ];
  for (const [name, magic] of expectedHeaders) {
    const filePath = path.join(REPOSITORY_ROOT, 'apps/desktop-nsh/build', name);
    assert.equal(existsSync(filePath), true, `${name} must exist in apps/desktop-nsh/build`);
    const bytes = readFileSync(filePath);
    assert.ok(bytes.length > 1024, `${name} must be non-trivial`);
    assert.deepEqual(bytes.subarray(0, magic.length), magic, `${name} magic bytes mismatch`);
    assert.match(computeFileSha256(filePath), /^[0-9a-f]{64}$/);
  }
});

test('renderWindowsNsisScript injects version and output file cleanly', () => {
  const rendered = renderWindowsNsisScript({
    version: '0.2.0',
    stageDir: 'C:\\stage',
    outFile: 'C:\\out\\Peer-Agent-Setup-0.2.0.exe',
  });
  assert.match(rendered, /!define APP_VERSION "0\.2\.0"/);
  assert.match(rendered, /!define OUT_FILE "C:\\out\\Peer-Agent-Setup-0\.2\.0\.exe"/);
});
