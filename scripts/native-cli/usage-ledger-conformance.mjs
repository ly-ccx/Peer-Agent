import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, chmodSync, existsSync } from 'node:fs';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createConversationStore } from '../../packages/conversation-store/src/index.mjs';
import { appendAuxiliaryUsageRecord } from '../../packages/conversation-store/src/usage-ledger.mjs';
const binary=path.resolve(process.argv[2]??'target/debug/examples/usage-conformance');
const peerRuntime={name:process.versions.bun?'bun':'node',version:process.versions.bun??process.version};
const root=mkdtempSync(path.join(tmpdir(),'peer-native-ledger-conformance-'));let cases=0;
const base={usage:{usageScope:'runtime_turn',providerRequestCount:3,inputTokens:100,outputTokens:20,cacheReadTokens:7,cacheWriteTokens:4,totalTokens:99999},
  attribution:{id:'turn-one',at:'2026-11-15T00:00:00.000Z',streamId:'stream-one',modelProviderId:'channel::模型😀',groupId:'channel',model:'模型😀',providerName:'供应商',estimatedCostUsd:0.03,role:'work_session',workspaceId:'workspace'}};
function fixture(name){
 const home=path.join(root,name);mkdirSync(home);writeFileSync(path.join(home,'.native-cli-fixture'),'owned');
 const storeDir=path.join(home,'conversations'),ledger=path.join(home,'usage/requests.jsonl');mkdirSync(path.dirname(ledger));writeFileSync(ledger,'');
 const store=createConversationStore({storeDir});const meta=store.createConversation({title:name});
 return {root:home,id:meta.id,input:structuredClone(base),store,storeDir,ledger,intent:path.join(storeDir,'.usage-ledger-transaction')};
}
function native(f,env={}){const r=spawnSync(binary,{input:JSON.stringify(f),encoding:'utf8',env:{...process.env,PATH:'/nonexistent',...env}});assert.equal(r.status,0,r.stderr);return JSON.parse(r.stdout.trim());}
function nodePeer(f){const r=spawnSync(process.execPath,['scripts/native-cli/usage-ledger-peer.mjs'],{input:JSON.stringify({root:f.root,id:f.id,input:f.input}),encoding:'utf8'});assert.equal(r.status,0,r.stderr);return JSON.parse(r.stdout);}
function pending(f){chmodSync(f.ledger,0o400);try{assert.throws(()=>f.store.recordRuntimeTurnUsage(f.id,f.input),{code:'USAGE_LEDGER_COMMIT_UNCERTAIN'});}finally{chmodSync(f.ledger,0o600);}return JSON.parse(readFileSync(f.intent,'utf8'));}
function check(name,fn){fn();cases++;console.log(`ok ${name}`);}
const conflict = { ok: false, code: 'USAGE_LEDGER_CONFLICT' };
const index = f => readFileSync(path.join(f.storeDir, 'index.jsonl'));
const monthly = f => path.join(f.root, 'usage/requests-2026-11.jsonl');
function publish(f) {
  const before = index(f);
  const result = native(f);
  assert.equal(result.ok, true, JSON.stringify(result));
  const hash = createHash('sha256');
  for (const part of [f.id, f.input.attribution.id]) {
    const length = Buffer.alloc(8);
    length.writeBigUInt64BE(BigInt(Buffer.byteLength(part)));
    hash.update(length).update(part);
  }
  const keyHash = hash.digest('hex');
  const ready = JSON.parse(readFileSync(path.join(f.storeDir, '.usage-ready', keyHash + '.json'), 'utf8'));
  assert.equal(ready.kind, 'ready');
  assert.equal(ready.conversation_id, f.id);
  assert.equal(ready.turn_id, f.input.attribution.id);
  assert.deepEqual(result.value, { keyHash, pending: true, ledgerRow: ready.ledger_row });
  assert.deepEqual(index(f), before);
  return result.value;
}
function drain(f, expected) {
  const result = native({ ...f, op: 'drain' });
  assert.equal(result.ok, true, JSON.stringify(result));
  assert.equal(result.value.pending.count, 0);
  assert.equal(result.value.pending.coverageGaps, 0);
  assert.equal(result.value.metadata.runtimeTurnCount, expected);
  return result.value.metadata.lifetimeUsage;
}
check('terminal publication, cold restart, exact replay and next turn', () => {
  const f = fixture('roundtrip');
  const first = publish(f);
  assert.deepEqual(publish(f), first);
  assert.equal(drain(f, 1).byModel[base.attribution.modelProviderId].totalTokens, 131);
  f.input.attribution.id += '-next';
  f.input.attribution.streamId += '-next';
  const second = publish(f);
  const total = drain(f, 2);
  assert.equal(total.inputTokens, 200);
  assert.equal(total.byModel[base.attribution.modelProviderId].totalTokens, 262);
  assert.deepEqual(readFileSync(monthly(f), 'utf8').trim().split('\n').map(JSON.parse),
    [first.ledgerRow, second.ledgerRow]);
  assert.equal(readFileSync(f.ledger, 'utf8'), '');
});
check('legacy Node billing identity imports once and preserves its bytes', () => {
  const f = fixture('legacy');
  const first = nodePeer(f);
  assert.equal(first.ok, true);
  const bytes = readFileSync(f.ledger);
  assert.deepEqual(publish(f).ledgerRow, first.value.ledgerRow);
  assert.equal(drain(f, 1).byModel[base.attribution.modelProviderId].totalTokens, 131);
  assert.deepEqual(readFileSync(f.ledger), bytes);
  assert.equal(existsSync(monthly(f)), false);
  f.input.attribution = { id: 'turn-one' };
  assert.deepEqual(nodePeer(f), first);
  assert.deepEqual(native(f), conflict);
});
for (const currency of ['USD', 'CNY']) {
  check(`v2 ${currency} freezes pricing, catalog and attribution`, () => {
    const f = fixture('v2-' + currency);
    Object.assign(f.input.attribution, { runtimeKind: 'peer', source: 'peer_provider',
      runId: 'run-a', attemptId: 'attempt-a', botId: 'bot-a' });
    delete f.input.attribution.estimatedCostUsd;
    const request = {
      id: 'request-a', at: f.input.attribution.at, groupId: 'channel', model: 'test',
      usage: { inputTokens: 100, outputTokens: 20, cacheReadTokens: 7, cacheWriteTokens: 4, totalTokens: 131 },
      estimatedCostUsd: currency === 'USD' ? '0.04' : null, currency, estimatedCost: '0.04',
      pricingSource: 'models.dev-reference', catalogVersion: '2026-12-05', costBasis: 'api_actual',
    };
    f.input.usage.requestBreakdown = [request];
    const first = publish(f);
    assert.equal(first.ledgerRow.schemaVersion, 2);
    assert.equal(first.ledgerRow.attemptId, 'attempt-a');
    assert.equal(first.ledgerRow.currency, currency);
    assert.equal(first.ledgerRow.catalogVersion, request.catalogVersion);
    assert.deepEqual(publish(f), first);
    for (const [target, key, change] of [[request, 'catalogVersion', '2026-12-06'],
      [f.input.attribution, 'botId', 'bot-b']]) {
      const original = target[key];
      target[key] = change;
      assert.deepEqual(native(f), conflict);
      target[key] = original;
    }
    if (currency === 'CNY') request.currency = 'EUR';
    else request.estimatedCost = request.estimatedCostUsd = '0.05';
    assert.deepEqual(native(f), conflict);
    drain(f, 1);
    assert.deepEqual(JSON.parse(readFileSync(monthly(f), 'utf8')), first.ledgerRow);
  });
}
for (const state of ['missing', 'partial', 'complete', 'auxiliary', 'v2']) {
  check(`Node interrupted legacy transaction: read-only ${state} recovery`, () => {
    const f = fixture('node-' + state);
    if (state === 'v2') Object.assign(f.input.attribution, {
      runtimeKind: 'codex', source: 'runtime_protocol', runId: 'run-a', attemptId: 'attempt-a',
    });
    const intent = pending(f);
    if (state === 'partial' || state === 'v2') writeFileSync(f.ledger, Buffer.from(intent.ledgerLine).subarray(0, -5));
    if (state === 'complete') writeFileSync(f.ledger, intent.ledgerLine);
    if (state === 'auxiliary') appendAuxiliaryUsageRecord(f.ledger,
      { id: 'prediction-reservation', usageScope: 'provider_request', requestPurpose: 'input_prediction' });
    const before = [index(f), readFileSync(f.intent), readFileSync(f.ledger)];
    for (let i = 0; i < 2; i++) {
      const recovered = native({ ...f, op: 'recover' });
      assert.equal(recovered.ok, true, JSON.stringify(recovered));
      assert.equal(recovered.value.runtimeTurnCount, 1);
      assert.deepEqual([index(f), readFileSync(f.intent), readFileSync(f.ledger)], before);
    }
    if (state !== 'complete') assert.deepEqual(JSON.parse(readFileSync(monthly(f), 'utf8')), intent.ledgerRow);
    const replay = nodePeer(f);
    assert.equal(replay.ok, true);
    assert.deepEqual(replay.value.ledgerRow, intent.ledgerRow);
    assert.equal(replay.value.lifetimeUsage.runtimeTurnCount, 1);
  });
}
for(const kind of ['tail','prefix','counter','version','destination','line'])check(`native preserves and rejects unknown ${kind}`,()=>{
 const f=fixture(`conflict-${kind}`),intent=pending(f);
 if(kind==='tail')writeFileSync(f.ledger,'unrecognized partial row');
 if(kind==='prefix'){intent.prefixBytes=1;intent.prefixSha256='0'.repeat(64);writeFileSync(f.intent,JSON.stringify(intent));}
 if(kind==='counter'){const file=path.join(f.storeDir,'index.jsonl'),rows=readFileSync(file,'utf8').trim().split('\n').map(JSON.parse);rows[0].runtimeTurnCount=99;writeFileSync(file,rows.map(JSON.stringify).join('\n')+'\n');}
 if(kind==='version'){intent.schemaVersion=999;writeFileSync(f.intent,JSON.stringify(intent));}
 if(kind==='destination'){intent.ledgerRelative='../some-other-ledger';writeFileSync(f.intent,JSON.stringify(intent));}
 if(kind==='line'){intent.ledgerLine='{}\n';writeFileSync(f.intent,JSON.stringify(intent));}
 const files=[path.join(f.storeDir,'index.jsonl'),f.ledger,f.intent],before=files.map(file=>readFileSync(file));
 assert.equal(native({...f,op:"recover"}).ok,false);for(let i=0;i<files.length;i++)assert.deepEqual(readFileSync(files[i]),before[i]);
});
check('unknown metadata and per-model fields survive both writer implementations',()=>{
 const f=fixture('unknowns'),file=path.join(f.storeDir,'index.jsonl'),rows=readFileSync(file,'utf8').trim().split('\n').map(JSON.parse);
 rows[0].futureMetadata={keep:['原始',1]};rows[0].lifetimeUsage={inputTokens:9,outputTokens:0,cacheReadTokens:0,cacheWriteTokens:0,futureUsage:17,byModel:{[base.attribution.modelProviderId]:{inputTokens:9,futureModel:'keep',estimatedCostUsd:0.02}}};
 writeFileSync(file,rows.map(JSON.stringify).join('\n')+'\n');publish(f);
 const result = native({ ...f, op: "drain" });
 assert.equal(result.ok, true, JSON.stringify(result));
 const meta=result.value.metadata;assert.deepEqual(meta.futureMetadata,{keep:['原始',1]});assert.equal(meta.lifetimeUsage.futureUsage,17);assert.equal(meta.lifetimeUsage.byModel[base.attribution.modelProviderId].futureModel,'keep');
});
for(const [name,bytes,code] of [
 ['bad-utf8',Buffer.from([0xa0,10]),'USAGE_LEDGER_INVALID'],
 ['unexpected-bom',Buffer.from('\ufeff{"id":"other"}\n'),'USAGE_LEDGER_INVALID'],
 ['unpaired-surrogate',Buffer.from('{"id":"\\ud800"}\n'),'USAGE_LEDGER_INVALID'],
 ['deep-row',Buffer.from('{"x":'.repeat(200)+'0'+'}'.repeat(200)+'\n'),'USAGE_LEDGER_LIMIT'],
 ['large-row',Buffer.from('x'.repeat(262145)),'USAGE_LEDGER_LIMIT'],
])check(`${name} preserves legacy bytes and does not block publication`,()=>{
 const f=fixture(name);writeFileSync(f.ledger,bytes);const index=readFileSync(path.join(f.storeDir,'index.jsonl'));
 publish(f);assert.deepEqual(nodePeer(f),{ok:false,code});
 assert.deepEqual(readFileSync(f.ledger),bytes);assert.deepEqual(readFileSync(path.join(f.storeDir,'index.jsonl')),index);assert.equal(existsSync(f.intent),false);
});
function asyncWriter(command, args, f) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: ['pipe', 'pipe', 'pipe'] });
    let out = '', err = '';
    child.stdout.setEncoding('utf8').on('data', chunk => { out += chunk; });
    child.stderr.setEncoding('utf8').on('data', chunk => { err += chunk; });
    child.on('error', reject);
    child.on('close', (code, signal) => {
      const diagnostics = () => JSON.stringify({ code, signal, out, err });
      if (code !== 0) {
        reject(new Error('Usage writer failed: ' + diagnostics()));
        return;
      }
      try {
        resolve(JSON.parse(out));
      } catch (cause) {
        reject(new Error('Invalid usage writer JSON: ' + diagnostics(), { cause }));
      }
    });
    child.stdin.end(JSON.stringify({ root: f.root, id: f.id, input: f.input }));
  });
}
{
  const f = fixture('race');
  const [a, b] = await Promise.all([asyncWriter(binary, [], f), asyncWriter(binary, [], f)]);
  assert.equal(a.ok, true, JSON.stringify(a));
  assert.deepEqual(b, a);
  drain(f, 1);
  assert.deepEqual(JSON.parse(readFileSync(monthly(f), 'utf8')), a.value.ledgerRow);
  cases++;
  console.log('ok concurrent publication of a single immutable billing identity');
}
const digest=file=>createHash('sha256').update(readFileSync(file)).digest('hex');
const receipt={cases,root,peerRuntime,binarySha256:digest(binary),contractSha256:digest('packages/protocol/contracts/native-cli/usage-ledger-v1.json'),scope:'Actual TS Store peer runtime and native Rust processes; owned synthetic roots; no personal state; immutable legacy inputs, pending terminal sources, monthly settlement and projected totals'};
writeFileSync(path.join(root,'receipt.json'),JSON.stringify(receipt,null,2)+'\n');console.log(JSON.stringify(receipt));
