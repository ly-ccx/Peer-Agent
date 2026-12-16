const { existsSync, readdirSync, statSync } = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { regular, verify } = require('../electron/main/signed-bundle.cjs');
const { extractFile, listPackage } = require('@electron/asar');

const WORKSPACE_SCOPE = '@peer-agent/';
const PACKAGED_DOCK_ICONS = [
  'icon-macos-dock.png',
  'icon-macos-dock-dark.png',
];
const repoRoot = path.resolve(__dirname, '../../..');
const defaultOutputDirectory = path.join(repoRoot, 'dist-electron');

function collectArchives(targetPath) {
  if (!statSync(targetPath).isDirectory()) {
    return path.basename(targetPath) === 'app.asar' ? [targetPath] : [];
  }

  return readdirSync(targetPath, { withFileTypes: true }).flatMap((entry) => {
    const childPath = path.join(targetPath, entry.name);
    if (entry.isDirectory()) return collectArchives(childPath);
    return entry.name === 'app.asar' ? [childPath] : [];
  });
}

function readArchiveFile(archivePath, filePath) {
  return extractFile(archivePath, path.normalize(filePath));
}

function readArchiveJson(archivePath, filePath) {
  return JSON.parse(readArchiveFile(archivePath, filePath).toString('utf8'));
}

function runtimeExportTarget(packageJson) {
  const rootExport = packageJson.exports?.['.'] ?? packageJson.exports;
  if (typeof rootExport === 'string') return rootExport;
  if (rootExport && typeof rootExport === 'object') {
    for (const condition of ['node', 'default', 'import', 'require']) {
      if (typeof rootExport[condition] === 'string') return rootExport[condition];
    }
  }
  return packageJson.main;
}

const { assertBrowserRuntime } = require('./check-browser-runtime.cjs');

function mainProcessWorkspaceImports(archivePath) {
  const imports = new Set();
  const importPattern = /(?:from\s*|import\s*\()\s*['"](@peer-agent\/[^/'"]+)/g;

  for (const nativeEntry of listPackage(archivePath)) {
    const archiveEntry = nativeEntry.replaceAll('\\', '/');
    if (/(?:^|\/)node_modules\/playwright(?:-core)?(?:\/|$)/.test(archiveEntry)
      || archiveEntry.endsWith('/external-browser-adapter.mjs')) {
      throw new Error(`Retired browser runtime included in ${archivePath}: ${archiveEntry}`);
    }
    if (!archiveEntry.startsWith('/electron/') || !archiveEntry.endsWith('.mjs')) continue;
    if (archiveEntry.includes('.test.')) continue;

    const source = readArchiveFile(archivePath, archiveEntry.slice(1)).toString('utf8');
    assertBrowserRuntime(source, archiveEntry);
    for (const match of source.matchAll(importPattern)) imports.add(match[1]);
  }

  return [...imports].sort();
}

function assertArchiveRuntime(archivePath) {
  const workspaceDependencies = mainProcessWorkspaceImports(archivePath);

  for (const packageName of workspaceDependencies) {
    const packageDirectory = `node_modules/${packageName}`;
    const packageJson = readArchiveJson(archivePath, `${packageDirectory}/package.json`);
    const target = runtimeExportTarget(packageJson);
    if (!target) continue;

    const targetPath = path.posix.join(packageDirectory, target);
    try {
      readArchiveFile(archivePath, targetPath);
    } catch (error) {
      throw new Error(
        `${archivePath}: runtime entry for ${packageName} is missing: ${targetPath}`,
        { cause: error },
      );
    }
  }

  console.log(`[packaged-runtime] verified ${workspaceDependencies.length} main-process workspace imports in ${archivePath}`);
}

function assertInteractiveContentExports(archivePath) {
  const directory = 'node_modules/@peer-agent/interactive-content';
  const { exports } = readArchiveJson(archivePath, `${directory}/package.json`);
  for (const [name, declaration] of Object.entries(exports)) {
    const target = runtimeExportTarget({ exports: declaration });
    if (!target) throw new Error(`Missing runtime target for @peer-agent/interactive-content export ${name}`);
    const targetPath = path.posix.join(directory, target);
    try {
      readArchiveFile(archivePath, targetPath);
    } catch (error) {
      throw new Error(`${archivePath}: interactive-content export ${name} is missing: ${targetPath}`, { cause: error });
    }
  }
  console.log(`[packaged-runtime] verified ${Object.keys(exports).length} interactive-content exports in ${archivePath}`);
}

function assertPackagedDockIcons(archivePath) {
  const iconDirectory = path.join(path.dirname(archivePath), 'app-icons');
  for (const iconName of PACKAGED_DOCK_ICONS) {
    const iconPath = path.join(iconDirectory, iconName);
    if (!existsSync(iconPath)) {
      throw new Error(`${archivePath}: packaged Dock icon is missing: ${iconPath}`);
    }
  }

  console.log(`[packaged-runtime] verified ${PACKAGED_DOCK_ICONS.length} theme-aware Dock icons in ${iconDirectory}`);
}

function assertPackagedNativeBinaries(archivePath) {
  const binDirectory = path.join(path.dirname(archivePath), 'bin');
  for (const baseName of ['peer-credential-helper', 'peer-native']) {
    const file = path.join(binDirectory, baseName);
    regular(process.platform === 'win32' ? file + '.exe' : file);
  }
  const contents = path.resolve(binDirectory, '../..');
  const app = path.dirname(contents);
  if (process.platform === 'darwin' && app.endsWith('.app')) {
    const result = spawnSync('/usr/bin/codesign', ['-dv', '--verbose=4', app], { encoding: 'utf8' });
    if (result.status === 0) {
      const details = result.stdout + result.stderr;
      if (/^Signature=adhoc$/m.test(details)) {
        const valid = spawnSync('/usr/bin/codesign', ['--verify', '--strict', app]);
        if (valid.status !== 0) throw Error('Invalid ad-hoc package');
      } else verify(path.join(contents, 'MacOS', 'Peer Agent'));
    }
    else if (!result.stderr?.includes('not signed at all')) throw Error('Cannot establish package signature');
  }

  console.log(`[packaged-runtime] verified native binaries in ${binDirectory}`);
}

const targets = process.argv.slice(2);
const roots = targets.length > 0 ? targets.map((target) => path.resolve(target)) : [defaultOutputDirectory];
const archives = roots.flatMap(collectArchives);

if (archives.length === 0) {
  throw new Error(`No app.asar archives found under: ${roots.join(', ')}`);
}

for (const archivePath of archives) {
  assertArchiveRuntime(archivePath);
  assertInteractiveContentExports(archivePath);
  assertPackagedDockIcons(archivePath);
  assertPackagedNativeBinaries(archivePath);
}
