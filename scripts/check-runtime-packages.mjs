import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const mode = process.argv[2] ?? '--smoke';
const expectedVersion = readFileSync(join(root, 'VERSION'), 'utf8').trim();
const packages = [
  { dir: 'packages/protocol', name: '@peer-agent/protocol' },
];

// Host adapters stay private and must not publish as open runtime.
const privatePackages = [
  { dir: 'packages/interactive-content', name: '@peer-agent/interactive-content' },
];

if (!['--contents', '--smoke'].includes(mode)) {
  console.error('Usage: node scripts/check-runtime-packages.mjs [--contents|--smoke]');
  process.exit(2);
}

function run(command, args, options = {}) {
  return execFileSync(command, args, {
    cwd: options.cwd ?? root,
    encoding: 'utf8',
    stdio: options.capture ? 'pipe' : 'inherit',
    env: { ...process.env, ...options.env },
  });
}

function tarEntries(tarball) {
  return run('tar', ['-tzf', tarball], { capture: true })
    .trim()
    .split('\n')
    .filter(Boolean)
    .sort();
}

function readTarJson(tarball, path) {
  return JSON.parse(run('tar', ['-xOf', tarball, path], { capture: true }));
}

function tarballName(packageName, version) {
  return `${packageName.replace('@peer-agent/', 'peer-agent-')}-${version}.tgz`;
}

function assertProjectNotices() {
  const packageDirs = ['packages/protocol', 'packages/npm-cli', 'packages/interactive-content'];
  for (const file of ['LICENSE', 'NOTICE']) {
    const original = readFileSync(join(root, file));
    const copies = [
      ...packageDirs.map(dir => `${dir}/${file}`),
      `docs/${file}.txt`,
      `apps/mobile-android/ffi/src/main/assets/peer/${file}.txt`,
      `apps/mobile-ios/App/${file}.txt`,
    ];
    if (file === 'NOTICE') copies.push('crates/peer-credential-helper/NOTICE');
    for (const copy of copies) {
      assert.deepEqual(readFileSync(join(root, copy)), original, `${copy} differs from root ${file}`);
    }
  }
  for (const dir of packageDirs) {
    const manifest = JSON.parse(readFileSync(join(root, dir, 'package.json'), 'utf8'));
    assert.equal(manifest.license, 'SEE LICENSE IN LICENSE', dir);
    for (const file of ['LICENSE', 'NOTICE']) {
      assert(manifest.files.includes(file), `${dir}: missing ${file} in files`);
    }
  }
}

function assertPackageManifest(manifest, expectedName) {
  assert.equal(manifest.name, expectedName);
  assert.equal(manifest.version, expectedVersion);
  assert.equal(manifest.private, undefined);
  assert.equal(manifest.license, 'SEE LICENSE IN LICENSE');
  assert.equal(manifest.sideEffects, false);
  assert.equal(manifest.engines?.node, '>=20');
  assert.equal(manifest.publishConfig?.access, 'public');
  assert.equal(manifest.main, './dist/index.js');
  assert.equal(manifest.types, './dist/index.d.ts');
  assert.deepEqual(manifest.exports?.['.'], {
    types: './dist/index.d.ts',
    default: './dist/index.js',
  });
}

function assertTarballContents(tarball, packageName) {
  const entries = tarEntries(tarball);
  for (const file of ['LICENSE', 'NOTICE']) {
    assert(entries.includes(`package/${file}`), `${packageName}: missing ${file}`);
    const content = run('tar', ['-xOf', tarball, `package/${file}`], { capture: true });
    assert.equal(content, readFileSync(join(root, file), 'utf8'), `${packageName}: stale ${file}`);
  }
  assert(entries.includes('package/README.md'), `${packageName}: missing README.md`);
  assert(entries.includes('package/dist/index.js'), `${packageName}: missing dist/index.js`);
  assert(entries.includes('package/dist/index.d.ts'), `${packageName}: missing dist/index.d.ts`);
  assert(entries.includes('package/package.json'), `${packageName}: missing package.json`);

  for (const entry of entries) {
    assert(
      entry === 'package/LICENSE'
        || entry === 'package/NOTICE'
        || entry === 'package/README.md'
        || entry === 'package/package.json'
        || entry.startsWith('package/dist/'),
      `${packageName}: unexpected tarball entry ${entry}`,
    );
    assert(!entry.includes('/src/'), `${packageName}: source leaked into tarball`);
    assert(!entry.endsWith('.test.js') && !entry.endsWith('.test.ts'), `${packageName}: test leaked into tarball`);
    assert(!entry.includes('apps/desktop'), `${packageName}: Desktop file leaked into tarball`);
    assert(!entry.includes('tsconfig'), `${packageName}: tsconfig leaked into tarball`);
  }
}

function assertPrivateManifest(manifest, expectedName) {
  assert.equal(manifest.name, expectedName);
  assert.equal(manifest.private, true);
}

/** Accept monorepo workspace protocol or stamped registry range. */
function assertOpenRuntimeDep(actual, expectedVersion, label) {
  const allowed = new Set([
    'workspace:^',
    'workspace:*',
    `^${expectedVersion}`,
    expectedVersion,
  ]);
  assert.ok(
    allowed.has(actual),
    `${label}: expected one of ${[...allowed].join(' | ')}, got ${JSON.stringify(actual)}`,
  );
}


const tempRoot = mkdtempSync(join(tmpdir(), 'peer-runtime-pack-'));
const packDir = join(tempRoot, 'packs');
const consumerDir = join(tempRoot, 'consumer');
mkdirSync(packDir, { recursive: true });
mkdirSync(consumerDir, { recursive: true });

try {
  assertProjectNotices();
  for (const pkg of privatePackages) {
    const manifest = JSON.parse(readFileSync(join(root, pkg.dir, 'package.json'), 'utf8'));
    assertPrivateManifest(manifest, pkg.name);
  }

  for (const pkg of packages) {
    run('pnpm', ['--filter', pkg.name, 'build']);
  }

  const tarballs = new Map();
  for (const pkg of packages) {
    const tarball = join(packDir, tarballName(pkg.name, expectedVersion));
    run('pnpm', ['pack', '--out', tarball], {
      cwd: join(root, pkg.dir),
      capture: true,
    });
    assert.equal(basename(tarball).endsWith('.tgz'), true);
    tarballs.set(pkg.name, tarball);

    const manifest = readTarJson(tarball, 'package/package.json');
    assertPackageManifest(manifest, pkg.name);
    assertTarballContents(tarball, pkg.name);
  }

  if (mode === '--smoke') {
    writeFileSync(
      join(consumerDir, 'package.json'),
      JSON.stringify(
        {
          name: 'peer-runtime-external-host',
          private: true,
          type: 'module',
          dependencies: {
            '@peer-agent/protocol': `file:${tarballs.get('@peer-agent/protocol')}`,
          },
        },
        null,
        2,
      ),
    );

    // pnpm pack keeps workspace: protocol; rewrite to file: deps for external consumer smoke.
    for (const pkg of packages) {
      const tarball = tarballs.get(pkg.name);
      const extracted = join(tempRoot, 'rewrite', pkg.name.replace('@', '').replace('/', '-'));
      mkdirSync(extracted, { recursive: true });
      run('tar', ['-xzf', tarball, '-C', extracted], { capture: true });
      const manifestPath = join(extracted, 'package', 'package.json');
      const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'));
      if (manifest.dependencies) {
        for (const dep of Object.keys(manifest.dependencies)) {
          if (dep.startsWith('@peer-agent/') && tarballs.has(dep)) {
            manifest.dependencies[dep] = `file:${tarballs.get(dep)}`;
          }
        }
        writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));
        const rewritten = join(packDir, `rewritten-${basename(tarball)}`);
        run('tar', ['-czf', rewritten, '-C', extracted, 'package'], { capture: true });
        tarballs.set(pkg.name, rewritten);
      }
    }

    writeFileSync(
      join(consumerDir, 'package.json'),
      JSON.stringify(
        {
          name: 'peer-runtime-external-host',
          private: true,
          type: 'module',
          dependencies: {
            '@peer-agent/protocol': `file:${tarballs.get('@peer-agent/protocol')}`,
          },
        },
        null,
        2,
      ),
    );

    run('npm', ['install', '--omit=dev'], { cwd: consumerDir });

    writeFileSync(
      join(consumerDir, 'smoke.mjs'),
      `import assert from 'node:assert/strict';
import { RUNTIME_EVENT_PROTOCOL_VERSION } from '@peer-agent/protocol';

assert.equal(typeof RUNTIME_EVENT_PROTOCOL_VERSION, 'number');

console.log('external host smoke ok');
`,
    );

    run('node', ['smoke.mjs'], { cwd: consumerDir });

    const installedProtocol = JSON.parse(
      readFileSync(join(consumerDir, 'node_modules/@peer-agent/protocol/package.json'), 'utf8'),
    );
    assert.equal(installedProtocol.version, expectedVersion);
    assert.equal(installedProtocol.private, undefined);

    console.log(`Runtime package smoke test passed (${expectedVersion}).`);
  } else {
    console.log(`Runtime package contents check passed (${expectedVersion}).`);
  }
} finally {
  rmSync(tempRoot, { recursive: true, force: true });
}
