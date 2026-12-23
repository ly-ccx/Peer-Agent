import { readFileSync, readdirSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
const expected = readFileSync(resolve(root, 'VERSION'), 'utf8').trim();
const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--locked', '--no-deps', '--format-version', '1'], { cwd: root, encoding: 'utf8' }));
const names = ['peer-browser', 'peer-client-core', 'peer-computer-use', 'peer-relay', 'peer-protocol', 'peer-tui', 'peer-cli', 'peer-store', 'peer-runtime', 'peer-sandbox', 'peer-project-agent', 'peer-core-rpc'];
for (const name of names) {
  const pkg = metadata.packages.find(p => p.name === name);
  if (!pkg || pkg.version !== expected || pkg.publish?.length !== 0) throw Error(`${name}: version/publish contract mismatch`);
}
const browser = metadata.packages.find(p => p.name === 'peer-browser');
if (browser.dependencies.some(d => /^peer-(?:runtime|core-rpc|project-agent|cli|tui)$/.test(d.name))) throw Error('peer-browser depends on a concrete host or UI');
const computerUse = metadata.packages.find(p => p.name === 'peer-computer-use');
if (computerUse.dependencies.some(d => d.source?.startsWith('git+') || /^(?:peer-|cua-)/.test(d.name))) throw Error('peer-computer-use depends on an external driver or concrete Peer crate');
const ui = metadata.packages.find(p => p.name === 'peer-tui');
if (ui.dependencies.some(d => /^peer-(?:cli|store|runtime|providers|project-agent|credential|core-rpc)/.test(d.name))) throw Error('TUI depends on a concrete privileged Host adapter');
const sandbox = metadata.packages.find(p => p.name === 'peer-sandbox');
if (sandbox.dependencies.some(d => d.name.startsWith('peer-') && d.name !== 'peer-policy')) throw Error('peer-sandbox depends on a Peer host or feature crate');
const policy = metadata.packages.find(p => p.name === 'peer-policy');
if (!policy || policy.dependencies.some(d => d.name.startsWith('peer-'))) throw Error('peer-policy must remain a pure leaf policy crate');
if (!/^#!\[forbid\(unsafe_code\)\]/m.test(readFileSync(resolve(root, 'crates/peer-policy/src/lib.rs'), 'utf8'))) throw Error('peer-policy missing crate-level unsafe prohibition');
const coreRpc = metadata.packages.find(p => p.name === 'peer-core-rpc');
if (coreRpc.dependencies.some(d => /^peer-(?:tui|cli)(?:-|$)/.test(d.name))) throw Error('peer-core-rpc depends on a concrete UI/CLI crate');
const computerUseHelper = resolve(root, 'scripts/computer-use/helper.rs');
const zeroUnsafe = new Set(['peer-sandbox', 'peer-computer-use', 'peer-client-core', 'peer-relay']);
const unsafeRust = /\bunsafe\s*(?:\{|fn\b|extern\b|impl\b|trait\b|static\b)/;
if (!/^#!\[forbid\(unsafe_code\)\]/m.test(readFileSync(computerUseHelper, 'utf8'))) {
  throw Error(`${computerUseHelper}: missing crate-level unsafe prohibition`);
}
for (const name of names) {
  const directory = resolve(root, 'crates', name, 'src');
  const walk = dir => readdirSync(dir, { withFileTypes: true }).flatMap(e => e.isDirectory() ? walk(resolve(dir, e.name)) : [resolve(dir, e.name)]);
  const files = zeroUnsafe.has(name)
    ? walk(resolve(root, 'crates', name)).filter(path => path.endsWith('.rs'))
    : walk(directory);
  if (name === 'peer-computer-use') files.push(computerUseHelper);
  if (zeroUnsafe.has(name)) {
    const pkg = metadata.packages.find(p => p.name === name);
    for (const target of pkg.targets) {
      if (!/^#!\[forbid\(unsafe_code\)\]/m.test(readFileSync(target.src_path, 'utf8'))) {
        throw Error(`${target.src_path}: missing crate-level unsafe prohibition`);
      }
    }
  }
  for (const path of files) {
    const source = readFileSync(path, 'utf8');
    if (zeroUnsafe.has(name) && unsafeRust.test(source)) throw Error(`${path}: unreviewed unsafe syntax`);
    if (/\bunsafe\s*\{/.test(source)) throw Error(`${path}: unreviewed unsafe block`);
    if (/Command::new\s*\(\s*"(?:bun|node|electron)"/.test(source)) throw Error(`${path}: forbidden JS sidecar`);
    if (name === 'peer-tui' && /std::(?:fs|process)|tokio::(?:fs|process)/.test(source)) throw Error(`${path}: concrete I/O in View`);
    const providerRoot = resolve(directory, 'providers');
    const sharedLoop = ['turn_loop', 'cognition'].some(module => path === resolve(directory, module + '.rs') || path.startsWith(resolve(directory, module) + '/'));
    if (name === 'peer-runtime' && (sharedLoop || path === resolve(directory, 'providers.rs') || path.startsWith(providerRoot + '/'))
      && /\b(?:NativeSessionHost|HostPermissionGrant|HostResourcePlan|GoalCognitionHost|GoalRequestFrame)\b|\bsession_host\s*::/.test(source)) {
      throw Error(`${path}: shared execution Module depends on a concrete Goal Host instead of its Host seam`);
    }
  }
}
process.stdout.write('Native crate versions, publish flags, UI/Provider dependency direction and sidecar bans passed.\n');
