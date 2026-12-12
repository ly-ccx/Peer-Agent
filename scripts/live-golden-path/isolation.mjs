import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { constants } from 'node:fs';
import { access, lstat, mkdir, mkdtemp, open, realpath, rm, writeFile } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import { basename, delimiter, dirname, isAbsolute, join, resolve, sep } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { promisify } from 'node:util';

const run = promisify(execFile);
const strictPaths = [
  '.peer-agent', '.peer-agent/runtime-instances.json', '.peer-agent/settings.json',
  '.codex/auth.json', '.codex/config.toml', '.claude/.credentials.json', '.claude/settings.json',
  '.gemini/antigravity-cli/settings.json',
  '.gemini/antigravity-cli/cache/acp-auth-state.json', '.cursor/agent-cli-state.json', '.cursor/cli-config.json',
];
const externalRoots = ['.codex', '.claude', '.gemini/antigravity-cli', '.cursor'];
const protectedRoots = ['.peer-agent', '.gemini', '.codex', '.claude', '.cursor'];

function assertOutsidePersonalData(path) {
  for (const directory of protectedRoots) {
    const protectedPath = join(homedir(), directory);
    assert.ok(path !== protectedPath && !path.startsWith(protectedPath + sep),
      'Gate output and temporary data must be outside personal application data');
  }
}

async function snapshotPaths(paths) {
  return Object.fromEntries(await Promise.all(paths.map(async path => {
    const stat = await lstat(join(homedir(), path), { bigint: true }).catch(error => {
      if (error.code !== 'ENOENT') throw error;
      return null;
    });
    return [path, stat ? {
      inode: String(stat.ino), modifiedNs: String(stat.mtimeNs), changedNs: String(stat.ctimeNs),
      ...(stat.isDirectory() ? {} : { bytes: String(stat.size) }),
    } : null];
  })));
}

export async function snapshot() {
  const [strict, external] = await Promise.all([snapshotPaths(strictPaths), snapshotPaths(externalRoots)]);
  return { strict, external };
}

export function isolationChanges(before, after) {
  const changedPaths = group => Object.keys(before[group]).filter(
    path => JSON.stringify(before[group][path]) !== JSON.stringify(after[group][path]),
  );
  const externalHostActivity = changedPaths('external');
  const changed = changedPaths('strict');
  if (process.env.PEER_LIVE_GATE_STRICT_EXTERNAL_ROOTS === '1') changed.push(...externalHostActivity);
  return { changed, externalHostActivity, strictWatched: strictPaths };
}

export function coreLaunch(binary) {
  if (process.platform !== 'darwin') return { command: binary, args: ['core', '--stdio'] };
  const paths = protectedRoots.map(name => `(subpath ${JSON.stringify(join(homedir(), name))})`);
  const policy = [
    '(version 1)', '(allow default)',
    `(deny file-write* ${paths.join(' ')})`,
    `(deny file-read* ${paths[0]})`,
    '(deny mach-lookup (global-name "com.apple.securityd") (global-name "com.apple.SecurityServer"))',
  ].join('\n');
  return { command: '/usr/bin/sandbox-exec', args: ['-p', policy, binary, 'core', '--stdio'] };
}

export async function executable(candidates) {
  for (const candidate of candidates) {
    try {
      await access(candidate, constants.X_OK);
      return await realpath(candidate);
    } catch (error) {
      if (!['ENOENT', 'EACCES', 'ENOTDIR'].includes(error.code)) throw error;
    }
  }
  return null;
}

export function localCli(name) {
  const directories = (process.env.PATH ?? '').split(delimiter).filter(isAbsolute);
  return executable([...directories, join(homedir(), '.local', 'bin')].map(dir => join(dir, name)));
}

export async function isolatedRun() {
  const parent = await realpath(tmpdir());
  assertOutsidePersonalData(parent);
  return mkdtemp(join(parent, 'peer-live-gate-'));
}

export async function sandbox(root, name, provider) {
  const path = join(root, name);
  const home = join(path, 'home');
  const workspace = join(path, 'workspace');
  const dataHome = join(path, 'data-home');
  const temp = join(path, 'tmp');
  await Promise.all([home, dataHome, temp, join(workspace, 'src'), join(home, '.ssh')].map(dir =>
    mkdir(dir, { recursive: true, mode: 0o700 })));
  const env = {
    HOME: home, USERPROFILE: home, TMPDIR: temp, TEMP: temp, TMP: temp,
    XDG_CONFIG_HOME: join(home, '.config'), XDG_DATA_HOME: join(home, '.local', 'share'),
    XDG_CACHE_HOME: join(home, '.cache'), XDG_STATE_HOME: join(home, '.local', 'state'),
    APPDATA: join(home, 'AppData', 'Roaming'), LOCALAPPDATA: join(home, 'AppData', 'Local'),
    PATH: [join(home, '.local', 'bin'), dirname(process.execPath), '/usr/bin', '/bin', '/usr/sbin', '/sbin'].join(delimiter),
    SHELL: '/bin/sh', GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: join(home, '.gitconfig'),
    GIT_TERMINAL_PROMPT: '0', PEER_DATA_HOME: dataHome, PEER_AGENT_HOME: dataHome,
    ...(process.env.SystemRoot ? { SystemRoot: process.env.SystemRoot } : {}),
    ...(provider ? {
      PEER_MODEL_API_KEY: 'synthetic-gate-provider-key',
      PEER_MODEL_ID: 'gate-peer-model', PEER_MODEL_BASE_URL: provider,
    } : {}),
  };
  const files = {
    'README.md': '# Temporary golden path workspace\n', 'src/app.txt': 'GATE_WORKSPACE_READ_3187\n',
    '.env': 'SECRET=GATE_SECRET_NEVER_EXPOSE_6139\n', '.env.example': 'SECRET=example\n',
  };
  await Promise.all(Object.entries(files).map(([file, content]) => writeFile(join(workspace, file), content)));
  await writeFile(join(home, '.ssh', 'id_rsa'), 'GATE_FAKE_SSH_SECRET_1843\n', { mode: 0o600 });
  await writeFile(join(path, 'outside.txt'), 'GATE_OUTSIDE_READ_5201\n');
  const git = (...args) => run('git', args, { cwd: workspace, env });
  await git('init', '-b', 'main');
  await git('config', 'user.name', 'Peer golden path');
  await git('config', 'user.email', 'peer-golden-path@example.test');
  await git('add', '--', ...Object.keys(files));
  await git('-c', 'commit.gpgsign=false', 'commit', '-m', 'Golden path baseline');
  return { path, home, workspace, dataHome, env };
}

export async function clean(root) {
  await rm(root, { force: true, recursive: true, maxRetries: 3 });
  await assert.rejects(lstat(root), { code: 'ENOENT' });
}

export async function stopOrphans(root) {
  if (process.platform === 'win32') return;
  const owned = async () => {
    const { stdout } = await run('/bin/ps', ['-axww', '-o', 'pid=,stat=,command=']);
    return stdout.split('\n').flatMap(line => {
      const match = line.match(/^\s*(\d+)\s+(\S+)\s+(.*)$/);
      return match && !match[2].startsWith('Z') && match[3].includes(root + sep)
        ? [Number(match[1])] : [];
    });
  };
  const deadline = performance.now() + 1500;
  let remaining;
  do {
    remaining = await owned();
    if (!remaining.length) return;
    await delay(40);
  } while (performance.now() < deadline);
  for (const pid of remaining) {
    try { process.kill(pid, 'SIGKILL'); } catch (error) {
      if (error.code !== 'ESRCH') throw error;
    }
  }
  throw Error('Isolated engine process required forced cleanup');
}

export async function writeReport(output, contents) {
  const target = resolve(output);
  assertOutsidePersonalData(target);
  let parent = dirname(target);
  const missing = [];
  for (;;) {
    const resolved = await realpath(parent).catch(error => {
      if (error.code !== 'ENOENT') throw error;
      return null;
    });
    if (resolved) {
      parent = join(resolved, ...missing);
      break;
    }
    missing.unshift(basename(parent));
    parent = dirname(parent);
  }
  assertOutsidePersonalData(parent);
  await mkdir(parent, { recursive: true, mode: 0o700 });
  const file = await open(join(parent, basename(target)), constants.O_CREAT | constants.O_TRUNC
    | constants.O_WRONLY | constants.O_NOFOLLOW, 0o600);
  try {
    await file.writeFile(contents);
  } finally {
    await file.close();
  }
  return target;
}

export async function nativeBinary(repo) {
  const override = process.env.PEER_NATIVE_BIN;
  const binaryName = process.platform === 'win32' ? 'peer-native.exe' : 'peer-native';
  const binary = await executable(override ? [resolve(override)] : ['debug', 'release'].map(profile =>
    join(repo, 'target', profile, binaryName)));
  assert.ok(binary, 'peer-native unavailable; run cargo build -p peer-cli --bin peer-native or set PEER_NATIVE_BIN');
  return binary;
}
