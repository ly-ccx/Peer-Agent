import assert from 'node:assert/strict';
import { test } from 'node:test';
import { mkdtempSync, readFileSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createFixtureProjectRegistry as createProjectRegistry } from '../../../scripts/fixture-project-registry.mjs';
import { setupRemoteAccess, readRemoteAccessSummary } from './setup-remote-access.mjs';

/** Each case gets a real (empty) data dir so the binding SQLite can open. */
const freshDir = () => mkdtempSync(join(tmpdir(), 'peer-remote-'));

/** Pairing fixtures shaped like the real wire message: the handshake validates
 * challengeId/deviceId as ids and the pairing key as exactly 32 url-safe chars
 * (/^[A-Za-z0-9_-]{32}$/). Made-up short values would let these tests pass while
 * the real connection rejected every challenge. */
const PAIR_C = '11111111-2222-4333-8444-555555555555';
const PAIR_D = '66666666-7777-4888-8999-aaaaaaaaaaaa';
const PAIR_K = 'AbCdEfGhIjKlMnOpQrStUvWxYz012345';

/** In-memory stand-in for the keychain, so tests never touch the real one. */
function memoryIdentityStore(initial = null) {
  let value = initial;
  const writes = [];
  return {
    writes,
    current: () => value,
    isSupported: () => true,
    async loadSecret() { return value; },
    async saveSecret(next) { writes.push(next); value = next; },
    async deleteSecret() { const had = value !== null; value = null; return had; },
  };
}

/** Stub connector: records nothing, never dials. */
function stubConnector() {
  const stops = [];
  return { stop() { stops.push('stop'); }, closed: Promise.resolve({ reason: 'stopped' }), stops };
}

const CAPABILITY = { capabilityId: 'local.goal.get_plan', health: 'enabled' };

/** Projection must carry local.goal.get_plan, or the reader refuses the projection. */
const projection = () => ({ projectionId: 'projection-1', sessionId: 'session-1', capabilities: [CAPABILITY] });
const sessionStore = { getSession: () => ({ sessionId: 'session-1', locale: 'en-US' }) };

/** A plan whose nested task is the remote read target. */
const goalPlanStore = {
  listPlans: () => [{ planId: 'plan-42', subtasks: [{ taskId: 'task-99', subtasks: [] }] }],
};

/** A host that satisfies the reader's evidence contract: grant, result and
 * evidence must all agree on the toolCallId the reader generated. */
function createHost() {
  let calls = 0;
  return {
    calls: () => calls,
    async execute(event) {
      calls += 1;
      const id = event.call.toolCallId;
      return {
        grant: { toolCallId: id },
        result: { toolCallId: id, status: 'success', evidence: { toolCallId: id, artifactRefs: ['goal-plan://plan-42'] } },
      };
    },
  };
}

/** Build a setup instance; the connector factory captures the options it received. */
async function withConnection(overrides = {}) {
  const { host = createHost(), identityStore = memoryIdentityStore(), ...rest } = overrides;
  let captured = null;
  const remote = setupRemoteAccess({
    userDataPath: freshDir(),
    gatewayOrigin: 'https://peer.example',
    deviceName: 'test-mac',
    workspaceId: 'ws-1',
    goalPlanStore, sessionStore, buildProjection: projection, host,
    connectorFactory(options) { captured = options; return stubConnector(); },
    identityStore,
    registryFile: null,
    ...rest,
  });
  await remote.start();
  return { remote, options: captured, host, identityStore };
}

/** Establish a binding the way the handshake would, then announce the connection. */
function bind(remote, options, { bindingVersion = 3, epoch = 7 } = {}) {
  remote.bindingStore.save({ origin: 'https://peer.example', deviceId: 'device-1', ownerId: 'owner-1', bindingVersion });
  options.onState({ status: 'online', connectionEpoch: epoch });
  return { bindingVersion, epoch };
}

const readRequest = ({ bindingVersion, epoch, taskId = 'task-99', workspaceId = 'ws-1',
  ownerId = 'owner-1', deviceId = 'device-1' }) => ({
  protocolVersion: 1, type: 'task.submit', requestId: 'req-1',
  ownerId, deviceId, workspaceId,
  bindingVersion, connectionEpoch: epoch, delegationVersion: 1,
  expiresAt: Date.now() + 10_000, operation: 'task.read', taskId,
});

const projectRequest = (operation, extras = {}) => ({
  protocolVersion: 1, type: 'project.submit', requestId: 'input-1', ownerId: 'owner-1', deviceId: 'device-1',
  bindingVersion: 3, connectionEpoch: 7, delegationVersion: 1, expiresAt: Date.now()+10_000, operation, ...extras,
});

test('project wiring defaults closed and live settings revoke a still-online connection', async () => {
  let policy={enabled:true,gatewayOrigin:'https://peer.example',workspaceId:'ws-1',delegationVersion:1,projectGrants:[]};
  let writes=0;
  const ports={directory:{get:workspaceId=>({ok:true,profile:{workspaceId,status:'active'},path:'/private/project'}),
    list:async()=>[{workspaceId:'ws-1',profile:{workspaceId:'ws-1',displayName:'Bot',status:'active'},state:{}}]},
    inputQueue:{submitInput:input=>{writes++;return {...input,text:input.text.trim(),createdAt:new Date().toISOString()};}},wake(){}};
  const root=freshDir();
  const {remote,options}=await withConnection({userDataPath:root,getRemoteSettings:()=>policy,getProjectAccess:()=>ports});
  bind(remote,options);
  assert.equal((await options.onProjectAccess(projectRequest('project.list'))).code,'PROJECT_DENIED');
  policy={...policy,delegationVersion:2,projectGrants:[{workspaceId:'ws-1',allowProjectRead:true,allowProjectMessage:true}]};
  assert.equal((await options.onProjectAccess(projectRequest('project.list'))).code,'DELEGATION_EXPIRED');
  const allowed=await options.onProjectAccess(projectRequest('project.list',{delegationVersion:2}));
  assert.equal(allowed.status,'ok');assert.equal(allowed.result.projects.length,1);
  const input=projectRequest('project.input.submit',{delegationVersion:2,workspaceId:'ws-1',text:'hello'});
  const receipt=await options.onProjectAccess(input);assert.equal(receipt.status,'ok');assert.equal(receipt.result.status,'received');
  assert.deepEqual(await options.onProjectAccess(input),receipt);assert.equal(writes,1);
  const summary=JSON.parse(readFileSync(join(root,'project-runtime','remote-access.json'),'utf8'));
  assert.deepEqual(Object.keys(summary).sort(),['at','operation','workspaceId']);assert.equal(summary.operation,'project.input.submit');
  policy={...policy,enabled:false};
  assert.equal((await options.onProjectAccess(input)).code,'IDENTITY_UNBOUND');assert.equal(writes,1);
  remote.stop();
  const restarted=await withConnection({userDataPath:root,getRemoteSettings:()=>policy,getProjectAccess:()=>ports});
  assert.deepEqual(restarted.remote.status().lastAccess,summary);restarted.remote.stop();
});

test('published delegation expires without sliding on each request', async () => {
  const {remote,options}=await withConnection({projectGrants:[{workspaceId:'ws-1',allowProjectRead:true,allowProjectMessage:false}],
    getProjectAccess:()=>({directory:{list:async()=>[],get:()=>null},inputQueue:{}})});
  bind(remote,options);
  const original=Date.now;
  try {Date.now=()=>options.delegation.expiresAt+1;
    assert.equal((await options.onProjectAccess(projectRequest('project.list'))).code,'DELEGATION_EXPIRED');
    assert.equal((await options.onTaskRead(readRequest({bindingVersion:3,epoch:7}))).code,'DELEGATION_EXPIRED');
  } finally {Date.now=original;remote.stop();}
});

test('legacy task reads check delegated plan workspace ownership', async () => {
  const {remote,options,host}=await withConnection({goalPlanStore:{listPlans:()=>[
    {planId:'plan-42',delegationOrigin:{workspaceId:'other-bot'},subtasks:[{taskId:'task-99'}]},
  ]}});bind(remote,options);
  assert.equal((await options.onTaskRead(readRequest({bindingVersion:3,epoch:7}))).code,'TASK_DENIED');
  assert.equal(host.calls(),0);remote.stop();
});

test('stale connector callbacks cannot overwrite the replacement connection', async () => {
  const connections=[];
  const {remote}=await withConnection({connectorFactory(options){let closed;
    const connector={closed:new Promise(resolve=>{closed=resolve;}),stop(){}};
    connections.push({options,closed});return connector;}});
  remote.stop();await remote.start();
  bind(remote,connections[1].options);
  connections[0].options.onState({status:'disconnected'});connections[0].closed({reason:'transport_failure'});
  await new Promise(resolve=>setImmediate(resolve));assert.equal(remote.status().online,true);assert.equal(remote.status().lastFailure,null);
  remote.stop();
});

test('stop while identity loads prevents a late connector from starting', async () => {
  let release,dials=0;const identity=memoryIdentityStore();identity.loadSecret=()=>new Promise(resolve=>{release=resolve;});
  const remote=setupRemoteAccess({userDataPath:freshDir(),gatewayOrigin:'https://peer.example',deviceName:'test',workspaceId:'ws-1',
    goalPlanStore,sessionStore,buildProjection:projection,host:createHost(),identityStore:identity,
    connectorFactory(){dials++;return stubConnector();}});
  const starting=remote.start();remote.stop();release(null);await starting;assert.equal(dials,0);
});

test('未绑定时既不上线也不放行读取', async () => {
  const { remote, options } = await withConnection();
  assert.equal(remote.status().deviceId, null);
  assert.equal(remote.status().online, false);
  const answer = await options.onTaskRead(readRequest({ bindingVersion: 1, epoch: 1 }));
  assert.equal(answer.status, 'rejected');
  assert.equal(answer.code, 'IDENTITY_UNBOUND');
});

test('已绑定且在线时返回本地任务状态与证据引用', async () => {
  const { remote, options, host } = await withConnection();
  const { bindingVersion, epoch } = bind(remote, options);
  assert.equal(remote.status().online, true);
  assert.equal(remote.status().connectionEpoch, epoch);

  const answer = await options.onTaskRead(readRequest({ bindingVersion, epoch }));
  assert.equal(answer.status, 'ok', JSON.stringify(answer));
  assert.equal(answer.result.taskId, 'task-99');
  assert.equal(answer.result.status, 'success');
  assert.deepEqual(answer.result.evidenceRefs, ['goal-plan://plan-42']);
  assert.equal(host.calls(), 1, '本地执行应当恰好发生一次');
});

test('本地没有这个任务时拒绝，且不触碰 host', async () => {
  const { remote, options, host } = await withConnection();
  const { bindingVersion, epoch } = bind(remote, options);
  const answer = await options.onTaskRead(readRequest({ bindingVersion, epoch, taskId: 'nope' }));
  assert.equal(answer.status, 'rejected');
  assert.equal(answer.code, 'TASK_DENIED');
  assert.equal(host.calls(), 0);
});

test('请求的 owner/device 与本地绑定不符时拒绝', async () => {
  const { remote, options, host } = await withConnection();
  const { bindingVersion, epoch } = bind(remote, options);
  const forged = await options.onTaskRead(readRequest({ bindingVersion, epoch, ownerId: 'someone-else' }));
  assert.equal(forged.status, 'rejected');
  assert.equal(forged.code, 'IDENTITY_UNBOUND');
  assert.equal(host.calls(), 0);
});

test('越界工作区被拒，不落到执行', async () => {
  const { remote, options, host } = await withConnection();
  const { bindingVersion, epoch } = bind(remote, options);
  const answer = await options.onTaskRead(readRequest({ bindingVersion, epoch, workspaceId: 'ws-other' }));
  assert.equal(answer.status, 'rejected');
  assert.equal(answer.code, 'WORKSPACE_DENIED');
  assert.equal(host.calls(), 0);
});

test('断线后拒绝读取（不排队等待重连）', async () => {
  const { remote, options, host } = await withConnection();
  const { bindingVersion, epoch } = bind(remote, options);
  options.onState({ status: 'disconnected', reason: 'disconnected' });
  const answer = await options.onTaskRead(readRequest({ bindingVersion, epoch }));
  assert.equal(answer.status, 'rejected');
  assert.ok(['DEVICE_OFFLINE', 'IDENTITY_UNBOUND', 'LOCAL_STATE_UNAVAILABLE'].includes(answer.code), answer.code);
  assert.equal(host.calls(), 0);
});

test('能力未投影时拒绝执行', async () => {
  const { remote, options } = await withConnection({
    buildProjection: () => ({ projectionId: 'projection-1', sessionId: 'session-1', capabilities: [] }),
  });
  const { bindingVersion, epoch } = bind(remote, options);
  const answer = await options.onTaskRead(readRequest({ bindingVersion, epoch }));
  assert.equal(answer.status, 'rejected');
  assert.equal(answer.code, 'CAPABILITY_DENIED');
});

test('start 幂等，stop 后可以重新连接', async () => {
  let created = 0;
  const remote = setupRemoteAccess({
    userDataPath: freshDir(), gatewayOrigin: 'https://peer.example',
    deviceName: 'test-mac', workspaceId: 'ws-1',
    goalPlanStore, sessionStore, buildProjection: projection, host: createHost(),
    identityStore: memoryIdentityStore(),
    connectorFactory() { created += 1; return stubConnector(); },
  });
  await remote.start();
  await remote.start();
  assert.equal(created, 1, '重复 start 不应产生第二条连接');
  remote.stop();
  assert.equal(remote.status().online, false);
  await remote.start();
  assert.equal(created, 2, 'stop 之后允许重新连接');
});

test('下发给连接器的选项携带委派与回调', async () => {
  const { options } = await withConnection();
  assert.equal(options.origin, 'https://peer.example');
  assert.equal(typeof options.sign, 'function');
  assert.equal(typeof options.onTaskRead, 'function');
  assert.equal(typeof options.onState, 'function');
  assert.deepEqual(options.delegation.workspaceIds, ['ws-1']);
  assert.equal(options.delegation.allowTaskRead, true);
  assert.ok(options.delegation.expiresAt > Date.now());
  // 未绑定时不应凭空带上 deviceId。
  assert.equal(options.deviceId, undefined);
});

test('首次启动生成身份并写入钥匙串', async () => {
  const identityStore = memoryIdentityStore();
  const { options } = await withConnection({ identityStore });
  assert.equal(identityStore.writes.length, 1, '应写入一次身份');
  assert.match(identityStore.current(), /^[A-Za-z0-9+/=]+$/, '私钥以 base64 单行存储');
  assert.match(options.publicKey, /BEGIN PUBLIC KEY/);
});

test('重启后从钥匙串恢复同一身份（公钥不变）', async () => {
  // 第一次启动：生成并持久化。
  const identityStore = memoryIdentityStore();
  const first = await withConnection({ identityStore });
  const firstPublicKey = first.options.publicKey;

  // 模拟重启：同一钥匙串，全新的 setup 实例。
  const second = await withConnection({ identityStore });
  assert.equal(second.options.publicKey, firstPublicKey, '公钥必须跨重启保持一致');
  assert.equal(identityStore.writes.length, 1, '恢复路径不应再次写入');
});

test('重启后复用磁盘上的绑定，不把已配对设备当成新设备', async () => {
  // One "install" is a data dir plus a keychain; a restart keeps both and only
  // swaps the setup instance. Sharing userDataPath means the real binding
  // SQLite is on the path, so this pins the actual persistence, not a stub.
  const userDataPath = freshDir();
  const identityStore = memoryIdentityStore();

  // First launch: nothing paired yet, so the connector must not claim a device.
  const first = await withConnection({ userDataPath, identityStore });
  assert.equal(first.options.deviceId, undefined, '首次启动不应凭空带 deviceId');

  // Pairing succeeds and the handshake writes the binding to disk.
  first.remote.bindingStore.save({
    origin: 'https://peer.example', deviceId: 'device-99', ownerId: 'owner-1', bindingVersion: 4,
  });

  // Restart: same data dir, same keychain, brand-new instance.
  const second = await withConnection({ userDataPath, identityStore });
  assert.equal(second.options.deviceId, 'device-99', '重启后必须复用磁盘上的绑定，否则会被当成新设备重新配对');
  assert.equal(second.remote.status().deviceId, 'device-99', '设置页读到的状态也应已绑定');
  assert.equal(second.options.publicKey, first.options.publicKey, '公钥也必须跨重启一致');
  assert.equal(identityStore.writes.length, 1, '恢复路径不应再写钥匙串');
});

test('钥匙串内容损坏时清掉并拒绝，不静默降级', async () => {
  const identityStore = memoryIdentityStore(Buffer.from('short').toString('base64'));
  const remote = setupRemoteAccess({
    userDataPath: freshDir(), gatewayOrigin: 'https://peer.example',
    deviceName: 'test-mac', workspaceId: 'ws-1',
    goalPlanStore, sessionStore, buildProjection: projection, host: createHost(),
    identityStore,
    connectorFactory() { return stubConnector(); },
  });
  await assert.rejects(remote.start(), /INVALID_KEYCHAIN_KEY/);
  assert.equal(identityStore.current(), null, '损坏条目应被清除，避免每次启动都失败');
});

test('签名可被对应公钥验证（身份真的可用）', async () => {
  const { options } = await withConnection();
  const { createPublicKey, verify } = await import('node:crypto');
  const message = Buffer.from('handshake-challenge');
  const signature = Buffer.from(await options.sign(message.toString()), 'base64url');
  assert.ok(verify(null, message, createPublicKey(options.publicKey), signature), '签名必须验证通过');
});

test('服务器下发配对挑战后，状态里能拿到挑战 ID 与一次性 Key', async () => {
  // Regression: the challenge used to be logged and dropped, so the settings
  // surface had nothing to show and the device could never be claimed.
  const { remote, options } = await withConnection();
  assert.equal(remote.status().pairing, null, '刚启动时还没有挑战');

  const expiresAt = Date.now() + 300_000;
  // 用与真实 wire 一致的形状：challengeId/deviceId 是 uuid，
  // pairingKey 必须恰好 32 字符（handshake 用 /^[A-Za-z0-9_-]{32}$/ 校验）。
  // 用假形状会让测试在真实链路上失真。
  const challengeId = '11111111-2222-4333-8444-555555555555';
  const deviceId = '66666666-7777-4888-8999-aaaaaaaaaaaa';
  const pairingKey = 'AbCdEfGhIjKlMnOpQrStUvWxYz012345';
  options.onState({
    status: 'pairing',
    pairing: { type: 'remote.pairing', challengeId, pairingKey, deviceId, expiresAt },
  });

  assert.deepEqual(remote.status().pairing, {
    challengeId, pairingKey, deviceId, expiresAt,
  });
  assert.equal(remote.status().online, false, '等待认领时不算在线');
});

test('认领成功后不再展示已用掉的挑战', async () => {
  const { remote, options } = await withConnection();
  options.onState({ status: 'pairing', pairing: { challengeId: PAIR_C, pairingKey: PAIR_K, deviceId: PAIR_D, expiresAt: Date.now() + 1000 } });
  assert.ok(remote.status().pairing, '先确认挑战已被记录');

  bind(remote, options);
  assert.equal(remote.status().pairing, null, '认领后挑战是一次性的，不应再展示');
  assert.equal(remote.status().online, true);
});

test('主动停止会清掉配对挑战，不展示已失效的一次性 Key', async () => {
  const { remote, options } = await withConnection();
  options.onState({ status: 'pairing', pairing: { challengeId: PAIR_C, pairingKey: PAIR_K, deviceId: PAIR_D, expiresAt: Date.now() + 1000 } });
  assert.ok(remote.status().pairing, '先确认挑战已被记录');

  remote.stop();
  assert.equal(remote.status().pairing, null, '停止后不应残留挑战');
});

test('连接关闭会清掉配对挑战（连接没了挑战也就失效）', async () => {
  let resolveClosed;
  let captured = null;
  const failing = {
    stop() {},
    closed: new Promise(resolve => { resolveClosed = resolve; }),
  };
  const remote = setupRemoteAccess({
    userDataPath: freshDir(), gatewayOrigin: 'https://peer.example',
    deviceName: 'test-mac', workspaceId: 'ws-1',
    goalPlanStore, sessionStore, buildProjection: projection, host: createHost(),
    identityStore: memoryIdentityStore(),
    connectorFactory(options) { captured = options; return failing; },
  });
  await remote.start();
  captured.onState({ status: 'pairing', pairing: { challengeId: PAIR_C, pairingKey: PAIR_K, deviceId: PAIR_D, expiresAt: Date.now() + 1000 } });
  assert.ok(remote.status().pairing, '先确认挑战已被记录');

  resolveClosed({ reason: 'disconnected' });
  await new Promise(resolve => setImmediate(resolve));

  assert.equal(remote.status().pairing, null, '连接断了，挑战必须一起清掉');
  assert.equal(remote.status().lastFailure.reason, 'disconnected');
});

test('缺少配对详情时不假装有挑战', async () => {
  const { remote, options } = await withConnection();
  // 服务器只报了状态、没带挑战体：展示半个挑战会误导用户去认领。
  options.onState({ status: 'pairing' });
  assert.equal(remote.status().pairing, null);
});

test('一次性 Key 不写进日志（只在状态里给 UI）', async () => {
  // 配对 Key 是一次性凭据。日志会被复制、上报、长期留存，所以它不能出现在那里；
  // 需要它的只有设置页，走 status() 读取。
  const lines = [];
  let captured = null;
  const remote = setupRemoteAccess({
    userDataPath: freshDir(), gatewayOrigin: 'https://peer.example',
    deviceName: 'test-mac', workspaceId: 'ws-1',
    goalPlanStore, sessionStore, buildProjection: projection, host: createHost(),
    identityStore: memoryIdentityStore(),
    logger: {
      info: (...args) => lines.push(args.join(' ')),
      warn: (...args) => lines.push(args.join(' ')),
      error: (...args) => lines.push(args.join(' ')),
    },
    connectorFactory(options) { captured = options; return stubConnector(); },
  });
  await remote.start();
  captured.onState({ status: 'pairing', pairing: { challengeId: PAIR_C, pairingKey: PAIR_K, deviceId: PAIR_D, expiresAt: Date.now() + 60_000 } });

  const joined = lines.join('\n');
  assert.ok(lines.length > 0, '应当确实记录了状态（否则这个断言是空的）');
  assert.doesNotMatch(joined, new RegExp(PAIR_K), '配对 Key 绝不能出现在日志里');
  assert.doesNotMatch(joined, new RegExp(PAIR_C), '挑战 ID 也不应进日志');
  // 同时确认信息本身没丢：UI 仍然拿得到。
  assert.equal(remote.status().pairing.pairingKey, PAIR_K);
});

test('连接放弃时把失败原因报给状态读取方，而不是永远停在连接中', async () => {
  // Regression: the supervisor resolved when it gave up, but nothing consumed
  // that, so status() kept reporting active=true with no reason. The settings
  // panel showed "connecting…" forever for a dial that had already failed.
  let resolveClosed;
  const failing = {
    stop() {},
    closed: new Promise(resolve => { resolveClosed = resolve; }),
  };
  const remote = setupRemoteAccess({
    userDataPath: freshDir(), gatewayOrigin: 'https://peer.example',
    deviceName: 'test-mac', workspaceId: 'ws-1',
    goalPlanStore, sessionStore, buildProjection: projection, host: createHost(),
    identityStore: memoryIdentityStore(),
    connectorFactory() { return failing; },
  });
  await remote.start();
  assert.equal(remote.status().lastFailure, null, '拨号期间不算失败');

  resolveClosed({ reason: 'transport_failure', detail: { code: 'SELF_SIGNED_CERT_IN_CHAIN' } });
  await new Promise(resolve => setImmediate(resolve));

  const failure = remote.status().lastFailure;
  assert.equal(failure.reason, 'transport_failure');
  assert.equal(failure.code, 'SELF_SIGNED_CERT_IN_CHAIN', '原始错误码必须保留，否则无法给出可操作的提示');
  assert.equal(remote.status().online, false);
});

test('主动停止会清掉失败原因，不让旧原因冒充新状态', async () => {
  let resolveClosed;
  const failing = {
    stop() {},
    closed: new Promise(resolve => { resolveClosed = resolve; }),
  };
  const remote = setupRemoteAccess({
    userDataPath: freshDir(), gatewayOrigin: 'https://peer.example',
    deviceName: 'test-mac', workspaceId: 'ws-1',
    goalPlanStore, sessionStore, buildProjection: projection, host: createHost(),
    identityStore: memoryIdentityStore(),
    connectorFactory() { return failing; },
  });
  await remote.start();
  resolveClosed({ reason: 'transport_failure', detail: { code: 'ENOTFOUND' } });
  await new Promise(resolve => setImmediate(resolve));
  assert.ok(remote.status().lastFailure, '先确认失败已被记录');

  remote.stop();
  assert.equal(remote.status().lastFailure, null, '停止后不应残留上一次的失败原因');
});

test('稳定 id 和远程别名都能通过准入', async () => {
  const root = freshDir();
  const registryFile = join(root, 'projects', 'registry.json');
  const registry = createProjectRegistry({
    filePath: registryFile,
    createId: () => '11111111-1111-4111-8111-111111111111',
  });
  const project = registry.ensureForPath(join(root, 'repo'));
  assert.equal(registry.setRemoteAlias(project.workspaceId, 'legacy-box').ok, true);

  const { remote, options, host } = await withConnection({
    userDataPath: root,
    workspaceId: project.workspaceId,
    remoteAliases: [registry.get(project.workspaceId)?.remoteAlias].filter(Boolean),
  });
  assert.deepEqual(options.delegation.workspaceIds, [project.workspaceId, 'legacy-box']);
  const { bindingVersion, epoch } = bind(remote, options);
  const byAlias = await options.onTaskRead(readRequest({
    bindingVersion, epoch, workspaceId: 'legacy-box',
  }));
  assert.equal(byAlias.status, 'ok', JSON.stringify(byAlias));
  const byId = await options.onTaskRead(readRequest({
    bindingVersion, epoch, workspaceId: project.workspaceId,
  }));
  assert.equal(byId.status, 'ok', JSON.stringify(byId));
  const denied = await options.onTaskRead(readRequest({
    bindingVersion, epoch, workspaceId: 'ws-other',
  }));
  assert.equal(denied.status, 'rejected');
  assert.equal(denied.code, 'WORKSPACE_DENIED');
  assert.equal(host.calls(), 2);
});


test('cold activity summary reads only safe metadata, without connecting or keychain access', () => {
  const root = freshDir(), directory = join(root, 'project-runtime'), file = join(directory, 'remote-access.json');
  try {
    assert.equal(readRemoteAccessSummary(root), null); mkdirSync(directory);
    const safe = { at: 123, operation: 'project.conversation.read', workspaceId: 'ws-1' };
    writeFileSync(file, JSON.stringify({ ...safe, text: 'PRIVATE', token: 'SECRET', path: '/private' }));
    assert.deepEqual(readRemoteAccessSummary(root), safe);
    for (const value of [{ ...safe, at: -1 }, { ...safe, at: Number.MAX_SAFE_INTEGER }, { ...safe, operation: 'execute' }, { ...safe, workspaceId: '/private' }]) {
      writeFileSync(file, JSON.stringify(value)); assert.equal(readRemoteAccessSummary(root), null);
    }
    writeFileSync(file, '{broken'); assert.equal(readRemoteAccessSummary(root), null);
  } finally { rmSync(root, { recursive: true, force: true }); }
});
