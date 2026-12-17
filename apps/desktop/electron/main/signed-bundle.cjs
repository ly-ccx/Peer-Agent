const { spawnSync } = require('node:child_process');
const { lstatSync, realpathSync, readFileSync } = require('node:fs');
const path = require('node:path');

function blocked() {
  return Object.assign(new Error('无法验证同一签名版本，请重启应用并更新绑定。'), {
    code: 'peer_core_bundle_binding_invalid', causeCode: 'BINDING_INVALID', daemonHandoff: true,
  });
}
function run(tool, args) {
  const result = spawnSync(tool, args, { encoding: 'utf8', timeout: 5000 });
  if (result.status !== 0) throw blocked();
  return result.stdout + result.stderr;
}
function regular(file) {
  const stat = lstatSync(file);
  const parent = lstatSync(path.dirname(file));
  if (!parent.isDirectory() || !stat.isFile() || (process.platform !== 'win32' && !(stat.mode & 0o111))
    || (process.platform === 'darwin' && (parent.uid !== stat.uid || ((parent.mode | stat.mode) & 0o022)))) throw blocked();
}
function loaded(pid, hash) {
  if (!Number.isSafeInteger(pid) || pid < 1 || !/^[0-9a-f]{40}$/.test(hash)) throw blocked();
  run('/usr/bin/codesign', ['-v', '-R', '=cdhash H"' + hash + '"', String(pid)]);
}
function verify(executable, version, execute = run) {
  const contents = path.dirname(path.dirname(executable));
  const resources = path.join(contents, 'Resources');
  const app = path.dirname(contents);
  const bin = path.join(resources, 'bin');
  const native = path.join(bin, 'peer-native');
  const helper = path.join(bin, 'peer-credential-helper');
  const arch = process.arch === 'arm64' ? 'arm64' : 'x86_64';
  const inspect = (file, id) => {
    regular(file);
    if (realpathSync.native(file) !== file || execute('/usr/bin/lipo', ['-archs', file]).trim() !== arch) throw blocked();
    const hash = execute('/usr/bin/codesign', ['-dv', '--verbose=4', file]).match(/^CDHash=([0-9a-f]{40})$/m)?.[1];
    if (!hash) throw blocked();
    execute('/usr/bin/codesign', ['--verify', '--strict', '-R',
      '=anchor apple generic and certificate leaf[subject.OU] = "82672N97RP" and identifier "' + id + '" and cdhash H"' + hash + '"', file]);
    return hash;
  };
  execute('/usr/bin/codesign', ['--verify', '--strict', app]);
  const release = execute('/usr/libexec/PlistBuddy', ['-c', 'Print :CFBundleShortVersionString',
    path.join(contents, 'Info.plist')]).trim();
  if (!release || (version && release !== version)) throw blocked();
  const host = inspect(executable, 'com.peeragent.desktop');
  const nativeCdhash = inspect(native, 'peer-native');
  const helperHash = inspect(helper, 'peer-credential-helper');
  if (!readFileSync(helper).includes(Buffer.from('peer-helper-version:' + release + '!'))) throw blocked();
  return { host, helper, helperHash, native, identity: { executable, resources, nativeCdhash } };
}
function production(version) {
  let current;
  let stamp;
  function fingerprint(candidate) {
    return [candidate.identity.executable, candidate.native, candidate.helper].map(file => {
      regular(file);
      const stat = lstatSync(file, { bigint: true });
      return [stat.dev, stat.ino, stat.ctimeNs].join('/');
    }).join(',');
  }
  function resolve({ fresh = false } = {}) {
    try {
      // RPCs retain the fast path. Credential calls always attest the live location.
      if (!fresh && current && lstatSync(current.identity.executable, { throwIfNoEntry: false })
        && fingerprint(current) === stamp) return current;
      const images = run('/usr/sbin/lsof', ['-a', '-p', String(process.pid), '-d', 'txt', '-Fn']);
      const matches = images.split('\n').filter(s => s.startsWith('n/') && s.endsWith('/Contents/MacOS/Peer Agent'));
      if (matches.length !== 1) throw blocked();
      // Normalize only the system /tmp alias. verify() rejects any remaining symlink.
      const executable = matches[0].slice(1).replace(/^\/tmp\//, '/private/tmp/');
      const next = verify(executable, version);
      loaded(process.pid, next.host);
      if (current && (current.host !== next.host || current.helperHash !== next.helperHash
        || current.identity.nativeCdhash !== next.identity.nativeCdhash)) throw blocked();
      stamp = fingerprint(next);
      current = next;
      return next;
    } catch { throw blocked(); }
  }
  return { resolve, loaded };
}
const loadedSource = [blocked, run, loaded].join('\n');
module.exports = { verify, regular, production, loaded, loadedSource, blocked };
