#!/usr/bin/env node
/**
 * Dual update manifest generator for Peer Agent v0.2.0+ (ADR 166 §7.1–§7.2, Wave 6).
 *
 * Emits BOTH update manifest families from a single verified set of release artifacts:
 *   1. Legacy `electron-updater` YAML manifests (`beta-mac.yml`/`latest-mac.yml`,
 *      `beta-linux.yml`/`latest-linux.yml`, `beta.yml`/`latest.yml`) so existing
 *      `v0.1.0-rc.55` / `v0.1.0` Electron users cross-shell upgrade seamlessly;
 *   2. Native `nsh-updater = "=0.10.1"` JSON manifest + detached Ed25519 signature
 *      (`beta.json` + `beta.json.sig` or `latest.json` + `latest.json.sig`), matching
 *      `nsh-updater-0.10.1/src/lib.rs` (`CONTEXT = b"nsh-updater-manifest\0"`,
 *      `nsh_updater::platform()` keys `macos-aarch64`, `windows-x86_64`, `windows-aarch64`,
 *      `linux-x86_64`, and optional zstd `deltas`).
 *
 * Pure Node.js built-ins only (zero npm dependencies).
 *
 * Usage:
 *   node scripts/generate-nsh-update-manifests.mjs \
 *     --version <semver> --channel <auto|beta|latest> --artifacts-dir <dir> --out-dir <dir> \
 *     [--notes <text>] [--release-date <iso>] [--base-url <url>] [--deltas-file <json>] \
 *     [--private-key-env <VAR> | --private-key-file <path> | --ephemeral-test-key]
 */

import {
  createHash,
  createPrivateKey,
  createPublicKey,
  generateKeyPairSync,
  sign as cryptoSign,
  verify as cryptoVerify,
} from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const BUNDLE_ID = 'com.peeragent.desktop';
// Exact domain separation prefix from `nsh-updater-0.10.1/src/lib.rs:53`.
export const NSH_MANIFEST_SIGN_CONTEXT = Buffer.from('nsh-updater-manifest\0', 'utf8');

// RFC 8410 ASN.1 DER prefixes for raw 32-byte Ed25519 keys.
const ED25519_PKCS8_PREFIX = Buffer.from('302e020100300506032b657004220420', 'hex');
const ED25519_SPKI_PREFIX = Buffer.from('302a300506032b6570032100', 'hex');

const SEMVER_RE = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;

const PLATFORM_ALIAS_MAP = new Map([
  ['darwin-aarch64', 'macos-aarch64'],
  ['darwin-arm64', 'macos-aarch64'],
  ['macos-arm64', 'macos-aarch64'],
  ['macos-aarch64', 'macos-aarch64'],
  ['windows-x64', 'windows-x86_64'],
  ['windows-x86_64', 'windows-x86_64'],
  ['windows-arm64', 'windows-aarch64'],
  ['windows-aarch64', 'windows-aarch64'],
  ['linux-x64', 'linux-x86_64'],
  ['linux-x86_64', 'linux-x86_64'],
  ['linux-arm64', 'linux-aarch64'],
  ['linux-aarch64', 'linux-aarch64'],
]);

export function normalizeNshPlatform(raw) {
  const key = String(raw || '').trim().toLowerCase();
  const mapped = PLATFORM_ALIAS_MAP.get(key);
  if (!mapped) {
    throw new Error(`Unsupported NSH updater platform key: ${JSON.stringify(raw)}`);
  }
  return mapped;
}

export function resolveChannel(version, channel = 'auto') {
  if (!SEMVER_RE.test(version)) {
    throw new Error(`Invalid SemVer version: ${JSON.stringify(version)}`);
  }
  if (channel === 'beta' || channel === 'latest') {
    return channel;
  }
  if (channel !== 'auto') {
    throw new Error(`Unsupported channel ${JSON.stringify(channel)}; expected auto, beta, or latest`);
  }
  return version.includes('-') ? 'beta' : 'latest';
}

export function decodeBase64Key32(b64, label) {
  if (typeof b64 !== 'string' || !b64.trim()) {
    throw new Error(`${label}: expected 32 bytes of base64`);
  }
  const bytes = Buffer.from(b64.trim(), 'base64');
  if (bytes.length !== 32) {
    throw new Error(`${label}: expected 32 bytes of base64, got ${bytes.length} bytes`);
  }
  return bytes;
}

export function ed25519PrivateKeyFromSeedB64(secretB64) {
  const seed = decodeBase64Key32(secretB64, 'secret key');
  const der = Buffer.concat([ED25519_PKCS8_PREFIX, seed]);
  return createPrivateKey({ key: der, format: 'der', type: 'pkcs8' });
}

export function ed25519PublicKeyFromRawB64(publicB64) {
  const raw = decodeBase64Key32(publicB64, 'public key');
  const der = Buffer.concat([ED25519_SPKI_PREFIX, raw]);
  return createPublicKey({ key: der, format: 'der', type: 'spki' });
}

export function deriveEd25519PublicKeyB64(secretB64) {
  const priv = ed25519PrivateKeyFromSeedB64(secretB64);
  const pubDer = createPublicKey(priv).export({ format: 'der', type: 'spki' });
  const rawPub = pubDer.subarray(pubDer.length - 32);
  return rawPub.toString('base64');
}

export function generateEphemeralEd25519Keypair() {
  const { privateKey, publicKey } = generateKeyPairSync('ed25519');
  const pkcs8 = privateKey.export({ format: 'der', type: 'pkcs8' });
  const spki = publicKey.export({ format: 'der', type: 'spki' });
  return {
    secretKeyB64: pkcs8.subarray(pkcs8.length - 32).toString('base64'),
    publicKeyB64: spki.subarray(spki.length - 32).toString('base64'),
  };
}

/**
 * Signs `manifestBytes` with the exact `nsh-updater = "=0.10.1"` domain separation
 * framing (`b"nsh-updater-manifest\0" || manifestBytes`), returning base64 `.sig` text.
 */
export function signNshManifest(secretKeyB64, manifestBytes) {
  const data = Buffer.isBuffer(manifestBytes) ? manifestBytes : Buffer.from(manifestBytes, 'utf8');
  const priv = ed25519PrivateKeyFromSeedB64(secretKeyB64);
  const framed = Buffer.concat([NSH_MANIFEST_SIGN_CONTEXT, data]);
  return cryptoSign(null, framed, priv).toString('base64');
}

/**
 * Verifies a detached `.sig` base64 signature against `manifestBytes` and raw base64 Ed25519 public key.
 */
export function verifyNshManifest(publicKeyB64, manifestBytes, signatureB64) {
  try {
    const data = Buffer.isBuffer(manifestBytes) ? manifestBytes : Buffer.from(manifestBytes, 'utf8');
    const sigText = Buffer.isBuffer(signatureB64) ? signatureB64.toString('utf8') : String(signatureB64);
    const sigBytes = Buffer.from(sigText.trim(), 'base64');
    if (sigBytes.length !== 64) {
      return false;
    }
    const pub = ed25519PublicKeyFromRawB64(publicKeyB64);
    const framed = Buffer.concat([NSH_MANIFEST_SIGN_CONTEXT, data]);
    return cryptoVerify(null, framed, pub, sigBytes);
  } catch {
    return false;
  }
}

export function hashFileSha512Base64(filePath) {
  return createHash('sha512').update(readFileSync(filePath)).digest('base64');
}

export function hashFileSha256Hex(filePath) {
  return createHash('sha256').update(readFileSync(filePath)).digest('hex');
}

function joinAssetUrl(baseUrl, filename) {
  if (!baseUrl) return filename;
  const trimmed = baseUrl.endsWith('/') ? baseUrl : `${baseUrl}/`;
  return `${trimmed}${filename}`;
}

export function renderElectronYml({ version, filename, sha512, size, releaseDate }) {
  const iso = releaseDate || new Date().toISOString();
  // Matches exact `electron-builder` YAML structure parsed by `electron-updater` 6.8.9.
  return [
    `version: ${version}`,
    'files:',
    `  - url: ${filename}`,
    `    sha512: ${sha512}`,
    `    size: ${size}`,
    `path: ${filename}`,
    `sha512: ${sha512}`,
    `releaseDate: '${iso}'`,
    '',
  ].join('\n');
}

/**
 * Generates legacy `electron-updater` YAML manifests for all present platform installers
 * inside `artifactsDir` (`beta-mac.yml`/`latest-mac.yml`, `beta-linux.yml`/`latest-linux.yml`,
 * `beta.yml`/`latest.yml`).
 */
export function generateElectronYmlManifests({
  version,
  channel = 'auto',
  artifactsDir,
  outDir,
  releaseDate = new Date().toISOString(),
}) {
  const resolvedChannel = resolveChannel(version, channel);
  mkdirSync(outDir, { recursive: true });

  const candidates = [
    {
      platform: 'macos',
      manifestFile: `${resolvedChannel}-mac.yml`,
      artifactFile: `Peer-Agent-${version}-arm64.zip`,
    },
    {
      platform: 'linux',
      manifestFile: `${resolvedChannel}-linux.yml`,
      artifactFile: `Peer-Agent-${version}-x64.AppImage`,
    },
    {
      platform: 'windows',
      manifestFile: `${resolvedChannel}.yml`,
      artifactFile: `Peer-Agent-Setup-${version}.exe`,
    },
  ];

  const generated = {};
  for (const item of candidates) {
    const artifactPath = path.join(artifactsDir, item.artifactFile);
    if (!existsSync(artifactPath)) continue;
    const size = statSync(artifactPath).size;
    const sha512 = hashFileSha512Base64(artifactPath);
    const yaml = renderElectronYml({
      version,
      filename: item.artifactFile,
      sha512,
      size,
      releaseDate,
    });
    const outPath = path.join(outDir, item.manifestFile);
    writeFileSync(outPath, yaml, 'utf8');
    generated[item.platform] = {
      manifestFile: item.manifestFile,
      manifestPath: outPath,
      artifactFile: item.artifactFile,
      sha512,
      size,
    };
  }
  return { channel: resolvedChannel, manifests: generated };
}

/**
 * Generates the native `nsh-updater = "=0.10.1"` JSON manifest (`beta.json` or `latest.json`)
 * and detached Ed25519 signature (`beta.json.sig` or `latest.json.sig`).
 */
export function generateNshManifestBundle({
  version,
  channel = 'auto',
  artifactsDir,
  outDir,
  secretKeyB64,
  notes,
  baseUrl,
  deltas = [],
  id = BUNDLE_ID,
}) {
  const resolvedChannel = resolveChannel(version, channel);
  if (!secretKeyB64) {
    throw new Error('Ed25519 private key is required to sign NSH update manifest (fail-closed)');
  }
  mkdirSync(outDir, { recursive: true });

  const platformArtifacts = [
    {
      platform: 'macos-aarch64',
      filenames: [`Peer-Agent-${version}-macos-arm64.tar.gz`, `Peer-Agent-${version}-arm64.zip`],
    },
    {
      platform: 'windows-x86_64',
      filenames: [`Peer-Agent-${version}-windows-x64.zip`],
    },
    {
      platform: 'windows-aarch64',
      filenames: [`Peer-Agent-${version}-windows-arm64.zip`],
    },
    {
      platform: 'linux-x86_64',
      filenames: [`Peer-Agent-${version}-x64.AppImage`, `Peer-Agent-${version}-linux-x64.tar.gz`],
    },
  ];

  const deltasByPlatform = new Map();
  for (const rawDelta of deltas) {
    const plat = normalizeNshPlatform(rawDelta.platform);
    let sha256 = rawDelta.sha256;
    let size = rawDelta.size;
    if (rawDelta.file) {
      const abs = path.isAbsolute(rawDelta.file) ? rawDelta.file : path.join(artifactsDir, rawDelta.file);
      if (!existsSync(abs)) {
        throw new Error(`Delta patch file not found: ${abs}`);
      }
      sha256 = sha256 || hashFileSha256Hex(abs);
      size = size ?? statSync(abs).size;
    }
    if (!rawDelta.from || !rawDelta.base || !rawDelta.url || !sha256 || typeof size !== 'number' || !rawDelta.result) {
      throw new Error(`Incomplete delta entry for ${plat}: ${JSON.stringify(rawDelta)}`);
    }
    const list = deltasByPlatform.get(plat) || [];
    list.push({
      from: rawDelta.from,
      base: rawDelta.base.toLowerCase(),
      url: rawDelta.url.includes('://') ? rawDelta.url : joinAssetUrl(baseUrl, rawDelta.url),
      sha256: sha256.toLowerCase(),
      size,
      result: rawDelta.result.toLowerCase(),
    });
    deltasByPlatform.set(plat, list);
  }

  const platforms = {};
  for (const entry of platformArtifacts) {
    const foundName = entry.filenames.find((name) => existsSync(path.join(artifactsDir, name)));
    if (!foundName) continue;
    const abs = path.join(artifactsDir, foundName);
    const asset = {
      url: joinAssetUrl(baseUrl, foundName),
      sha256: hashFileSha256Hex(abs),
      size: statSync(abs).size,
    };
    const platDeltas = deltasByPlatform.get(entry.platform);
    if (platDeltas && platDeltas.length > 0) {
      asset.deltas = platDeltas;
    }
    platforms[entry.platform] = asset;
  }

  if (Object.keys(platforms).length === 0) {
    throw new Error(`No supported NSH platform archives found in ${artifactsDir} for version ${version}`);
  }

  const manifestObj = {
    id,
    version,
    ...(notes ? { notes } : {}),
    platforms,
  };

  const manifestFilename = `${resolvedChannel}.json`;
  const sigFilename = `${manifestFilename}.sig`;
  const manifestPath = path.join(outDir, manifestFilename);
  const sigPath = path.join(outDir, sigFilename);

  const manifestText = `${JSON.stringify(manifestObj, null, 2)}\n`;
  const manifestBytes = Buffer.from(manifestText, 'utf8');
  const signatureB64 = signNshManifest(secretKeyB64, manifestBytes);
  const publicKeyB64 = deriveEd25519PublicKeyB64(secretKeyB64);

  if (!verifyNshManifest(publicKeyB64, manifestBytes, signatureB64)) {
    throw new Error('Internal self-check failed: freshly signed manifest did not verify');
  }

  writeFileSync(manifestPath, manifestBytes);
  writeFileSync(sigPath, `${signatureB64}\n`, 'utf8');

  return {
    channel: resolvedChannel,
    manifestFile: manifestFilename,
    manifestPath,
    signatureFile: sigFilename,
    signaturePath: sigPath,
    publicKeyB64,
    manifest: manifestObj,
  };
}

export function generateDualUpdateManifests(options) {
  const legacy = generateElectronYmlManifests(options);
  const nsh = generateNshManifestBundle(options);
  return {
    version: options.version,
    channel: nsh.channel,
    legacyElectronManifests: legacy.manifests,
    nshManifest: {
      manifestFile: nsh.manifestFile,
      manifestPath: nsh.manifestPath,
      signatureFile: nsh.signatureFile,
      signaturePath: nsh.signaturePath,
      publicKeyB64: nsh.publicKeyB64,
      platforms: Object.keys(nsh.manifest.platforms),
    },
  };
}

function parseArgs(argv) {
  const opts = {
    version: null,
    channel: 'auto',
    artifactsDir: null,
    outDir: null,
    notes: null,
    releaseDate: new Date().toISOString(),
    baseUrl: null,
    deltasFile: null,
    privateKeyEnv: null,
    privateKeyFile: null,
    ephemeralTestKey: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`Missing value for ${arg}`);
      i += 1;
      return argv[i];
    };
    switch (arg) {
      case '--version': opts.version = next(); break;
      case '--channel': opts.channel = next(); break;
      case '--artifacts-dir': opts.artifactsDir = path.resolve(next()); break;
      case '--out-dir': opts.outDir = path.resolve(next()); break;
      case '--notes': opts.notes = next(); break;
      case '--release-date': opts.releaseDate = next(); break;
      case '--base-url': opts.baseUrl = next(); break;
      case '--deltas-file': opts.deltasFile = path.resolve(next()); break;
      case '--private-key-env': opts.privateKeyEnv = next(); break;
      case '--private-key-file': opts.privateKeyFile = path.resolve(next()); break;
      case '--ephemeral-test-key': opts.ephemeralTestKey = true; break;
      default:
        throw new Error(`Unknown argument: ${arg}`);
    }
  }
  if (!opts.version) throw new Error('--version is required');
  if (!opts.artifactsDir) throw new Error('--artifacts-dir is required');
  if (!opts.outDir) throw new Error('--out-dir is required');
  return opts;
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  try {
    const opts = parseArgs(process.argv.slice(2));
    let secretKeyB64 = null;
    if (opts.privateKeyFile) {
      secretKeyB64 = readFileSync(opts.privateKeyFile, 'utf8').trim();
    } else if (opts.privateKeyEnv) {
      secretKeyB64 = (process.env[opts.privateKeyEnv] || '').trim();
      if (!secretKeyB64) {
        throw new Error(`Environment variable ${opts.privateKeyEnv} is empty or unset`);
      }
    } else if (process.env.PEER_NSH_UPDATER_PRIVATE_KEY) {
      secretKeyB64 = process.env.PEER_NSH_UPDATER_PRIVATE_KEY.trim();
    } else if (opts.ephemeralTestKey) {
      secretKeyB64 = generateEphemeralEd25519Keypair().secretKeyB64;
    } else {
      throw new Error(
        'Missing Ed25519 signing key: pass --private-key-env <VAR>, --private-key-file <path>, '
        + 'set PEER_NSH_UPDATER_PRIVATE_KEY, or pass --ephemeral-test-key for local loopback tests.',
      );
    }

    const deltas = opts.deltasFile ? JSON.parse(readFileSync(opts.deltasFile, 'utf8')) : [];
    const receipt = generateDualUpdateManifests({
      version: opts.version,
      channel: opts.channel,
      artifactsDir: opts.artifactsDir,
      outDir: opts.outDir,
      secretKeyB64,
      notes: opts.notes,
      releaseDate: opts.releaseDate,
      baseUrl: opts.baseUrl,
      deltas,
    });
    // Never output private keys! Only public key & manifest metadata are printed.
    console.log(JSON.stringify(receipt, null, 2));
  } catch (err) {
    console.error(err instanceof Error ? err.message : String(err));
    process.exit(1);
  }
}
