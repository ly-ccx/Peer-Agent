import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  BUNDLE_ID,
  deriveEd25519PublicKeyB64,
  generateDualUpdateManifests,
  generateEphemeralEd25519Keypair,
  hashFileSha256Hex,
  hashFileSha512Base64,
  normalizeNshPlatform,
  resolveChannel,
  signNshManifest,
  verifyNshManifest,
} from './generate-nsh-update-manifests.mjs';

// RFC 8032 Section 7.1 test vector (identical to apps/desktop-nsh/tests/wave5_verification.rs)
const RFC8032_SECRET_B64 = 'nWGxne/9WmC6hEr0kuwsxERJxWl7MmkZcDusAxyuf2A=';
const RFC8032_PUBLIC_B64 = '11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=';

function parseSimpleElectronYaml(yaml) {
  const version = /^version:\s*(.+)$/m.exec(yaml)?.[1]?.trim();
  const pathVal = /^path:\s*(.+)$/m.exec(yaml)?.[1]?.trim();
  const sha512 = /^sha512:\s*(.+)$/m.exec(yaml)?.[1]?.trim();
  const releaseDate = /^releaseDate:\s*['"]?([^'"]+)['"]?$/m.exec(yaml)?.[1]?.trim();
  const fileUrl = /^\s*-\s*url:\s*(.+)$/m.exec(yaml)?.[1]?.trim();
  const fileSha512 = /^\s*sha512:\s*(.+)$/m.exec(yaml)?.[1]?.trim();
  const fileSize = Number(/^\s*size:\s*(\d+)$/m.exec(yaml)?.[1]);
  return {
    version,
    path: pathVal,
    sha512,
    releaseDate,
    files: [{ url: fileUrl, sha512: fileSha512, size: fileSize }],
  };
}

test('RFC 8032 Ed25519 key derivation, signing, and fail-closed tamper detection match nsh-updater 0.10.1', () => {
  assert.equal(deriveEd25519PublicKeyB64(RFC8032_SECRET_B64), RFC8032_PUBLIC_B64);

  const payload = Buffer.from('{"id":"com.peeragent.desktop","version":"0.2.0-rc.1","platforms":{}}\n', 'utf8');
  const sig = signNshManifest(RFC8032_SECRET_B64, payload);
  assert.equal(Buffer.from(sig, 'base64').length, 64);
  assert.equal(verifyNshManifest(RFC8032_PUBLIC_B64, payload, sig), true);

  // Tamper 1 byte in manifest -> MUST fail closed
  const tamperedPayload = Buffer.from(payload);
  tamperedPayload[tamperedPayload.length - 3] ^= 0x01;
  assert.equal(verifyNshManifest(RFC8032_PUBLIC_B64, tamperedPayload, sig), false);

  // Tamper 1 byte in signature -> MUST fail closed
  const rawSig = Buffer.from(sig, 'base64');
  rawSig[0] ^= 0x80;
  assert.equal(verifyNshManifest(RFC8032_PUBLIC_B64, payload, rawSig.toString('base64')), false);

  // Wrong public key -> MUST fail closed
  const other = generateEphemeralEd25519Keypair();
  assert.equal(verifyNshManifest(other.publicKeyB64, payload, sig), false);
});

test('dual manifest generator produces beta-*.yml (legacy electron-updater) AND signed beta.json + beta.json.sig (nsh-updater)', () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'peer-dual-manifests-'));
  try {
    const artifactsDir = path.join(dir, 'artifacts');
    const outDir = path.join(dir, 'manifests');
    const version = '0.2.0-rc.1';

    // Stage all 3-platform artifacts
    writeFileSync(path.join(dir, 'placeholder'), '');
    const macZip = path.join(artifactsDir, `Peer-Agent-${version}-arm64.zip`);
    const macTar = path.join(artifactsDir, `Peer-Agent-${version}-macos-arm64.tar.gz`);
    const winZip = path.join(artifactsDir, `Peer-Agent-${version}-windows-x64.zip`);
    const winExe = path.join(artifactsDir, `Peer-Agent-Setup-${version}.exe`);
    const linuxAppImage = path.join(artifactsDir, `Peer-Agent-${version}-x64.AppImage`);
    const deltaPatch = path.join(artifactsDir, `Peer-Agent-${version}-from-0.1.0-rc.55-macos-arm64.zst`);

    const makeFile = (p, body) => {
      const parent = path.dirname(p);
      if (!existsSync(parent)) {
        // node:fs mkdirSync via dynamic import avoided; create artifactsDir upfront below
      }
      writeFileSync(p, body);
    };
    const fs = createRequire(import.meta.url)('node:fs');
    fs.mkdirSync(artifactsDir, { recursive: true });
    makeFile(macZip, Buffer.from('PK-MACOS-ARM64-ZIP-PAYLOAD'));
    makeFile(macTar, Buffer.from('GZIP-MACOS-ARM64-TARGZ-PAYLOAD'));
    makeFile(winZip, Buffer.from('PK-WINDOWS-X64-ZIP-PAYLOAD'));
    makeFile(winExe, Buffer.from('MZ-WINDOWS-NSIS-TRANSITION-SETUP'));
    makeFile(linuxAppImage, Buffer.from('ELF-LINUX-X64-APPIMAGE-PAYLOAD'));
    makeFile(deltaPatch, Buffer.from('ZSTD-DELTA-PAYLOAD'));

    const kp = generateEphemeralEd25519Keypair();
    const receipt = generateDualUpdateManifests({
      version,
      channel: 'auto',
      artifactsDir,
      outDir,
      secretKeyB64: kp.secretKeyB64,
      notes: 'Peer Agent v0.2.0-rc.1 pure-Rust NSH desktop',
      releaseDate: '2026-12-20T08:00:00.000Z',
      deltas: [
        {
          platform: 'darwin-aarch64',
          from: '0.1.0-rc.55',
          base: 'a'.repeat(64),
          url: path.basename(deltaPatch),
          file: path.basename(deltaPatch),
          result: 'b'.repeat(64),
        },
      ],
    });

    assert.equal(receipt.channel, 'beta');
    assert.equal(receipt.nshManifest.publicKeyB64, kp.publicKeyB64);

    // 1. Legacy electron-updater YAML manifests
    for (const [manifestName, artifactPath] of [
      ['beta-mac.yml', macZip],
      ['beta-linux.yml', linuxAppImage],
      ['beta.yml', winExe],
    ]) {
      const ymlPath = path.join(outDir, manifestName);
      assert.equal(existsSync(ymlPath), true, `${manifestName} must exist`);
      const rawYml = readFileSync(ymlPath, 'utf8');
      const parsed = parseSimpleElectronYaml(rawYml);
      assert.equal(parsed.version, version);
      assert.equal(parsed.path, path.basename(artifactPath));
      assert.equal(parsed.sha512, hashFileSha512Base64(artifactPath));
      assert.equal(parsed.files[0].url, path.basename(artifactPath));
      assert.equal(parsed.files[0].sha512, hashFileSha512Base64(artifactPath));
      assert.equal(parsed.files[0].size, readFileSync(artifactPath).length);

      // If electron-updater is installed in apps/desktop/node_modules, verify with real SDK parseUpdateInfo!
      const desktopPkgUrl = new URL('../apps/desktop/package.json', import.meta.url);
      let parseUpdateInfo = null;
      try {
        const desktopReq = createRequire(desktopPkgUrl);
        ({ parseUpdateInfo } = desktopReq('electron-updater/out/providers/Provider.js'));
      } catch {
        // Zero-node_modules CI runner (e.g. nsh-desktop-ci.yml) — structural check above still runs.
      }
      if (parseUpdateInfo) {
        const sdkInfo = parseUpdateInfo(rawYml, manifestName, `https://example.invalid/${manifestName}`);
        assert.equal(sdkInfo.version, version);
        assert.equal(sdkInfo.path, path.basename(artifactPath));
        assert.equal(sdkInfo.sha512, hashFileSha512Base64(artifactPath));
        assert.equal(sdkInfo.files[0].url, path.basename(artifactPath));
        assert.equal(sdkInfo.files[0].size, readFileSync(artifactPath).length);
      }
    }

    // 2. Native nsh-updater JSON manifest + detached Ed25519 signature
    const jsonBytes = readFileSync(path.join(outDir, 'beta.json'));
    const sigText = readFileSync(path.join(outDir, 'beta.json.sig'), 'utf8');
    assert.equal(verifyNshManifest(kp.publicKeyB64, jsonBytes, sigText), true);

    // Tampering 1 byte of beta.json fails verification!
    const badJsonBytes = Buffer.from(jsonBytes);
    badJsonBytes[10] ^= 0x01;
    assert.equal(verifyNshManifest(kp.publicKeyB64, badJsonBytes, sigText), false);

    const manifest = JSON.parse(jsonBytes.toString('utf8'));
    assert.equal(manifest.id, BUNDLE_ID);
    assert.equal(manifest.version, version);
    assert.equal(manifest.platforms['macos-aarch64'].url, path.basename(macTar));
    assert.equal(manifest.platforms['macos-aarch64'].sha256, hashFileSha256Hex(macTar));
    assert.equal(manifest.platforms['macos-aarch64'].deltas.length, 1);
    assert.equal(manifest.platforms['macos-aarch64'].deltas[0].from, '0.1.0-rc.55');
    assert.equal(
      manifest.platforms['macos-aarch64'].deltas[0].sha256,
      createHash('sha256').update(readFileSync(deltaPatch)).digest('hex'),
    );
    assert.equal(manifest.platforms['windows-x86_64'].url, path.basename(winZip));
    assert.equal(manifest.platforms['linux-x86_64'].url, path.basename(linuxAppImage));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('stable channel auto-resolves to latest.json / latest-*.yml and normalizes platform aliases', () => {
  assert.equal(resolveChannel('0.2.0', 'auto'), 'latest');
  assert.equal(resolveChannel('0.2.0-rc.1', 'auto'), 'beta');
  assert.equal(normalizeNshPlatform('darwin-aarch64'), 'macos-aarch64');
  assert.equal(normalizeNshPlatform('macos-aarch64'), 'macos-aarch64');
  assert.equal(normalizeNshPlatform('windows-x64'), 'windows-x86_64');
  assert.equal(normalizeNshPlatform('linux-x64'), 'linux-x86_64');
  assert.throws(() => normalizeNshPlatform('solaris-sparc'), /Unsupported NSH updater platform/);
});
