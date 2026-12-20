// Run the migration gates with the actual RC.46 binary, separately from the filesystem probes.
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const qa = mkdtempSync(path.join(process.env.RUNNER_TEMP || os.tmpdir(), 'adr140-rc46-'));
const root = process.cwd();
const env = { ...process.env, PEER_AGENT_HOME: path.join(qa, 'home') };
const tag = 'v0.1.0-rc.46';
const commit = '66f85186f9fde9d7c16a9eb082672a33476c5c12';

function run(binary, args, { capture = false, ...options } = {}) {
  const result = spawnSync(binary, args, {
    env,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
    encoding: 'utf8',
    ...options,
  });
  if (result.error || result.status !== 0) {
    throw new Error(`${binary} failed: ${result.error?.message || result.status}`);
  }
  return result.stdout?.trim();
}

let fixture;
if (process.platform === 'win32') {
  // RC.46 published no standalone Windows CLI tarball. Compile the pinned tag
  // directly with MSVC, in an isolated source tree.
  run('git', ['fetch', '--no-tags', '--depth=1', 'origin', 'tag', tag]);
  if (run('git', ['rev-parse', `${tag}^{commit}`], { capture: true }) !== commit) {
    throw new Error('Unexpected RC.46 fixture commit');
  }
  const archive = path.join(qa, 'rc46.tar');
  const source = path.join(qa, 'source');
  mkdirSync(source);
  run('git', ['archive', '--format=tar', '--output', archive, commit]);
  run('tar', ['-xf', archive, '-C', source]);
  const target = path.join(root, 'target', 'adr140-rc46');
  run('cargo', ['build', '--locked', '-p', 'peer-cli', '--bin', 'peer-native', '--target-dir', target], { cwd: source });
  fixture = path.join(target, 'debug', 'peer-native.exe');
} else {
  const platform = process.platform === 'darwin' ? 'darwin-arm64' : 'linux-x64';
  const archive = `peer-${platform}.tar.gz`;
  run('gh', ['release', 'download', tag, '--repo', 'ly-ccx/Peer-Agent', '--pattern', archive, '--dir', qa]);
  run('tar', ['-xzf', path.join(qa, archive), '-C', qa]);
  fixture = path.join(qa, `peer-${platform}`, 'peer');
}
if (run(fixture, ['--version'], { capture: true }) !== 'peer 0.1.0-rc.46') {
  throw new Error('Unexpected RC.46 fixture binary version');
}
run('cargo', ['test', '--locked', '-p', 'peer-core-rpc', '--test', 'adr140_migration', 'adr140_g08'], {
  env: { ...env, ADR140_RC46_BINARY: fixture },
});
