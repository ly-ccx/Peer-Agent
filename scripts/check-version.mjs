import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { mobileVersionFields } from './mobile-version.mjs';
import { shellHelpVersions } from './native-cli/shell-help-versions.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const expected = readFileSync(join(root, 'VERSION'), 'utf8').trim();

const packageJsonFiles = [
  'package.json',
  'apps/gateway/package.json',
  'packages/i18n/package.json',
  'packages/npm-cli/package.json',
  // Open Runtime libraries — public packages and private host adapter share product VERSION.
  'packages/protocol/package.json',
  'packages/runtime-manifest/package.json',
  'packages/interactive-content/package.json',
];

const workspaceCargoPackages = [
  ['peer-credential-helper', 'crates/peer-credential-helper/Cargo.toml'],
  ['peer-browser', 'crates/peer-browser/Cargo.toml'],
  ['peer-computer-use', 'crates/peer-computer-use/Cargo.toml'],
  ['peer-protocol', 'crates/peer-protocol/Cargo.toml'],
  ['peer-store', 'crates/peer-store/Cargo.toml'],
  ['peer-runtime', 'crates/peer-runtime/Cargo.toml'],
  ['peer-sandbox', 'crates/peer-sandbox/Cargo.toml'],
  ['peer-project-agent', 'crates/peer-project-agent/Cargo.toml'],
  ['peer-core-rpc', 'crates/peer-core-rpc/Cargo.toml'],
  ['peer-tui', 'crates/peer-tui/Cargo.toml'],
  ['peer-client-core', 'crates/peer-client-core/Cargo.toml'],
  ['peer-mobile-ffi', 'crates/peer-mobile-ffi/Cargo.toml'],
  ['peer-relay', 'crates/peer-relay/Cargo.toml'],
  ['peer-cli', 'crates/peer-cli/Cargo.toml'],
];

const nshCargoPackages = [
  ['peer-desktop-nsh', 'apps/desktop-nsh/Cargo.toml'],
];

const errors = [];

const isPrerelease = /-(?:alpha|beta|rc)\.\d+$/.test(expected);
const readmeMarkers = [
  {
    file: 'README.md',
    pattern: isPrerelease
      ? /beta channel \*\*`([^`]+)`\*\*/g
      : /Current stable release: \*\*`([^`]+)`\*\* \(npm `latest`\)/g,
    label: isPrerelease ? 'beta channel' : 'stable release',
  },
  {
    file: 'README.zh-CN.md',
    pattern: isPrerelease
      ? /beta 通道 \*\*`([^`]+)`\*\*/g
      : /当前正式版：\*\*`([^`]+)`\*\*（npm `latest`）/g,
    label: isPrerelease ? 'beta 通道' : '正式版',
  },
];

for (const { file, pattern, label } of readmeMarkers) {
  const readme = readFileSync(join(root, file), 'utf8');
  const matches = [...readme.matchAll(pattern)];
  if (matches.length !== 1) {
    errors.push(`${file}: expected exactly one ${label} marker, found ${matches.length}`);
  } else if (matches[0][1] !== expected) {
    errors.push(`${file}: expected ${label} ${expected}, got ${matches[0][1]}`);
  }
}

for (const file of packageJsonFiles) {
  const json = JSON.parse(readFileSync(join(root, file), 'utf8'));
  if (json.version !== expected) {
    errors.push(`${file}: expected ${expected}, found ${json.version}`);
  }
}

const cargoLock = readFileSync(join(root, 'Cargo.lock'), 'utf8');
for (const [packageName, manifestPath] of workspaceCargoPackages) {
  const cargoToml = readFileSync(join(root, manifestPath), 'utf8');
  if (!new RegExp(`^version = "${expected}"$`, 'm').test(cargoToml)) {
    errors.push(`${manifestPath}: expected version = "${expected}"`);
  }
  if (!new RegExp(`name = "${packageName}"\\nversion = "${expected}"`, 'm').test(cargoLock)) {
    errors.push(`Cargo.lock: expected ${packageName} ${expected}`);
  }
}

const nshCargoLock = readFileSync(join(root, 'apps/desktop-nsh/Cargo.lock'), 'utf8');
for (const [packageName, manifestPath] of nshCargoPackages) {
  const cargoToml = readFileSync(join(root, manifestPath), 'utf8');
  if (!new RegExp(`^version = "${expected}"$`, 'm').test(cargoToml)) {
    errors.push(`${manifestPath}: expected version = "${expected}"`);
  }
  if (!new RegExp(`name = "${packageName}"\\nversion = "${expected}"`, 'm').test(nshCargoLock)) {
    errors.push(`apps/desktop-nsh/Cargo.lock: expected ${packageName} ${expected}`);
  }
}
for (const [packageName] of workspaceCargoPackages) {
  if (
    new RegExp(`name = "${packageName}"\\nversion = "`, 'm').test(nshCargoLock)
    && !new RegExp(`name = "${packageName}"\\nversion = "${expected}"`, 'm').test(nshCargoLock)
  ) {
    errors.push(`apps/desktop-nsh/Cargo.lock: expected ${packageName} ${expected}`);
  }
}

for (const { file, key, pattern, expected: value, max } of mobileVersionFields(expected)) {
  const content = readFileSync(join(root, file), 'utf8');
  const matches = [...content.matchAll(pattern)];
  if (matches.length !== 1) {
    errors.push(`${file}: expected exactly one valid ${key}`);
  } else if ((value && matches[0][2] !== value) || (max && Number(matches[0][2]) > max)) {
    errors.push(`${file}: expected ${key} ${value ?? `at most ${max}`}, got ${matches[0][2]}`);
  }
}

for (const { file, key, header } of shellHelpVersions) {
  const fixture = readFileSync(join(root, file), 'utf8');
  const matches = [...fixture.matchAll(header)];
  if (matches.length !== 1) {
    errors.push(`${file}: expected exactly one peer version header for ${key}`);
  } else if (matches[0][2] !== expected) {
    errors.push(`${file}: expected peer version ${expected} in ${key}, found ${matches[0][2]}`);
  }
}

if (errors.length > 0) {
  console.error('Version check failed:');
  for (const error of errors) {
    console.error(`- ${error}`);
  }
  process.exit(1);
}

console.log(`Version check passed: ${expected}`);
