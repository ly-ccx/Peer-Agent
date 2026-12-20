import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import {
  copyFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const run = promisify(execFile);
const repo = fileURLToPath(new URL('../../../', import.meta.url));

test('npm shim forwards explicit update, install source, status and arguments to peer-native', async (t) => {
  const root = mkdtempSync(join(tmpdir(), 'peer-npm-update-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, 'home');
  const vendor = join(root, 'vendor');
  mkdirSync(vendor);
  mkdirSync(home);
  cpSync(new URL('../bin/', import.meta.url), join(root, 'bin'), { recursive: true });
  copyFileSync(new URL('../package.json', import.meta.url), join(root, 'package.json'));
  const suffix = process.platform === 'win32' ? '.exe' : '';
  const binary = (profile, name) => join(repo, 'target', profile, name + suffix);
  let profile = ['release', 'debug'].find(
    (profile) =>
      existsSync(binary(profile, 'peer-native')) && existsSync(binary(profile, 'peer-credential-helper')),
  );
  if (!profile) {
    await run(
      'cargo',
      [
        'build',
        '--locked',
        '-p',
        'peer-cli',
        '--bin',
        'peer-native',
        '-p',
        'peer-credential-helper',
        '--bin',
        'peer-credential-helper',
      ],
      { cwd: repo },
    );
    profile = 'debug';
  }
  copyFileSync(binary(profile, 'peer-native'), join(vendor, 'peer' + suffix));
  copyFileSync(binary(profile, 'peer-credential-helper'), join(vendor, 'peer-credential-helper' + suffix));
  let requests = 0;
  const server = createServer((_, res) => {
    requests++;
    res.end(
      JSON.stringify(
        ['0.1.1', '0.1.0-rc.10', '0.1.0-rc.9', '0.1.1-beta.1'].map((version) => ({
          tag_name: 'v' + version,
          prerelease: version.includes('-'),
          draft: false,
          html_url: 'https://fixture.invalid/release',
        })),
      ),
    );
  });
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  t.after(() => new Promise((done) => server.close(done)));
  const env = {
    ...process.env,
    HOME: home,
    PEER_AGENT_HOME: home,
    CI: '1',
    PEER_AGENT_NO_UPDATE_CHECK: '1',
    PEER_AGENT_UPDATE_API_URL: 'http://127.0.0.1:' + server.address().port,
    NO_PROXY: '*',
    PEER_CLI_VERSION: '0.1.0-rc.8',
  };
  const managerDir = join(root, 'managers');
  mkdirSync(managerDir);
  env.PATH = managerDir;
  const peer = (...args) =>
    run(process.execPath, [resolve(root, 'bin/peer.js'), ...args], { env, cwd: home });
  await assert.rejects(peer('update', '--bad-flag'), (e) => e.code === 2 && e.stderr.includes('--bad-flag'));
  assert.equal(requests, 0);
  for (const source of ['npm', 'pnpm']) {
    writeFileSync(join(vendor, '.peer-agent-install.json'), JSON.stringify({ source }));
    assert.match(
      (await peer('update', '--check')).stdout,
      new RegExp('0\\.1\\.0-rc\\.10 \\(rc, ' + source + '\\)'),
    );
    assert.ok(JSON.parse(readFileSync(join(home, 'cli-update.json'), 'utf8')).checkedAt > 0);
    if (process.platform !== 'win32') {
      const receipt = join(home, 'manager-args');
      writeFileSync(join(managerDir, source), '#!/bin/sh\nprintf "%s\\n" "$@" > "$HOME/manager-args"\n', {
        mode: 0o755,
      });
      assert.match((await peer('update')).stdout, /Restart peer/);
      assert.deepEqual(readFileSync(receipt, 'utf8').trim().split('\n'), [
        source === 'npm' ? 'install' : 'add',
        '--global',
        '@peer-agent/cli@0.1.0-rc.10',
      ]);
      rmSync(receipt);
      writeFileSync(join(managerDir, source), '#!/bin/sh\nexit 17\n');
      await assert.rejects(peer('update'), (e) => e.code === 1 && e.stderr.includes('17'));
    }
  }
  env.PEER_CLI_VERSION = '0.1.0-beta.5';
  assert.match((await peer('update', '--check')).stdout, /0\.1\.1-beta\.1 \(beta,/);
  env.PEER_CLI_VERSION = '0.1.1';
  assert.match((await peer('update')).stdout, /already the latest stable release/);
  assert.equal(requests, process.platform === 'win32' ? 4 : 8);
  env.PEER_CLI_VERSION = '0.0.0-dev';
  await assert.rejects(peer('update'), (e) => e.code === 1 && e.stderr.includes('cannot compare version'));
  assert.equal(requests, process.platform === 'win32' ? 4 : 8);
  env.PEER_CLI_VERSION = '0.1.1';
  env.PEER_AGENT_UPDATE_API_URL = 'http://127.0.0.1:0';
  await assert.rejects(
    peer('update', '--check'),
    (e) => e.code === 1 && e.stderr.includes('could not check'),
  );
});
