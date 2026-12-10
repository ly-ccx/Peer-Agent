// Actual Desktop + Rust Store cross-process contract, using synthetic data only.
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { hostname, tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { execFileSync, spawn } from 'node:child_process';
import { readModelConfigFile, withModelConfigLock } from '../../apps/desktop/electron/main/host-runtime/model-config-file.mjs';
const root = mkdtempSync(join(tmpdir(), 'peer-model-config-interop-'));
const locksOnly = process.argv.includes('--locks-only');
const binary = resolve('target/debug/examples/model-config-conformance' + (process.platform === 'win32' ? '.exe' : ''));
const file = join(root, 'llm-providers.json');
const ownerFile = join(`${file}.lock`, 'owner.json');
const lockModule = new URL('../../apps/desktop/electron/main/host-runtime/model-config-file.mjs', import.meta.url).href;
const readOwner = () => JSON.parse(readFileSync(ownerFile, 'utf8'));
const assertLockRemoved = () => assert.deepEqual(readdirSync(root), ['llm-providers.json']);
const read = () => JSON.parse(execFileSync(binary, [root, 'read'], {encoding:'utf8'}));
let checks=0;
const same = () => { const node=readModelConfigFile(file), rust=read(); assert.deepEqual(rust.value,node.value);assert.equal(rust.revision,node.revision);checks+=2; };
function child(command, args) {
  const process = spawn(command, args, {stdio:['ignore','pipe','pipe']});
  let stdout='',stderr='';process.stdout.on('data',b=>{stdout+=b;});process.stderr.on('data',b=>{stderr+=b;});
  return { process, result: new Promise((resolve,reject)=>{
    process.on('error',reject);process.on('close',code=>code===0?resolve(stdout):reject(new Error(`${command}: ${code}: ${stderr}`)));
  }) };
}
const children=[];
try {
  if (!locksOnly) same();
  writeFileSync(file, JSON.stringify({version:2,channels:[],models:[],future:{preserve:['original']}}));
  if (!locksOnly) same();
  const abandonedJs = child(process.execPath, ['--input-type=module', '-e', `
    import { withModelConfigLock } from ${JSON.stringify(lockModule)};
    withModelConfigLock(${JSON.stringify(file)}, () => process.exit(0));
  `]);
  children.push(abandonedJs);
  await abandonedJs.result;
  assert.equal(readOwner().pid, abandonedJs.process.pid);
  execFileSync(binary, [root, 'acquire']);
  assertLockRemoved();
  checks += 2;

  const abandonedRust = child(binary, [root, 'abandon-lock']);
  children.push(abandonedRust);
  await abandonedRust.result;
  assert.equal(readOwner().pid, abandonedRust.process.pid);
  assert.equal(readOwner().host, hostname());
  withModelConfigLock(file, () => assert.equal(readOwner().pid, process.pid), { timeoutMs: 0 });
  assertLockRemoved();
  checks += 4;

  withModelConfigLock(file, () => execFileSync(binary, [root, 'expect-busy']));
  checks++;
  if (!locksOnly) await concurrentWrites();
  console.log(JSON.stringify({modelConfigCrossLanguageChecks:checks,desktopCreates:locksOnly?0:20,rustConcurrentMutations:locksOnly?0:30,sharedRevision:!locksOnly,personalData:false}));
} finally {
  // All normal children were awaited. On failure kill and await only this
  // fixture's handles before removing its isolated root.
  for(const c of children) if(c.process.exitCode===null && c.process.signalCode===null)c.process.kill('SIGTERM');
  await Promise.allSettled(children.map(c=>c.result));
  rmSync(root,{recursive:true,force:true});
}

async function concurrentWrites() {
  // Both processes change the real document repeatedly while retaining each
  // other's fields. Desktop uses its production public CRUD, not a test writer.
  const native=child(binary,[root,'increment','30']);children.push(native);
  const module=pathToFileURL(resolve('apps/desktop/electron/main/llm-config-store.mjs')).href;
  const script=`import {createLlmConfigStore} from ${JSON.stringify(module)};
const secrets=new Map();const store=createLlmConfigStore({configFile:${JSON.stringify(file)},credentialDataHome:${JSON.stringify(root)},credentialClient:{getSecret:k=>secrets.get(k)??null,setSecret:(k,v)=>secrets.set(k,v),deleteSecret:k=>secrets.delete(k)}});
for(let i=0;i<20;i++)store.addProvider({provider:'openai',model:'fixture-'+i});`;
  const desktop=child(process.execPath,['--input-type=module','-e',script]);children.push(desktop);
  await Promise.all(children.map(c=>c.result));same();
  const final=readModelConfigFile(file).value;
  assert.equal(final.nativeCounter,30);assert.equal(final.models.length,20);assert.equal(final.channels.length,20);
  assert.deepEqual(final.future,{preserve:['original']});checks+=4;
  withModelConfigLock(file,()=>{
    const blocked=spawn(binary,[root,'increment','1'],{stdio:['ignore','pipe','pipe']});
    // Rust begin is bounded at five seconds; do not synchronously await while
    // owning this lock. This short observation only establishes an actual child.
    children.push({process:blocked,result:new Promise((resolve,reject)=>{blocked.on('error',reject);blocked.on('close',code=>code===0?resolve():reject(new Error('Rust waiter failed')));})});
  });
  await children.at(-1).result;same();assert.equal(read().value.nativeCounter,31);checks++;
}
