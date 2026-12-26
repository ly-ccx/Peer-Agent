// ADR 177. Two explicit Core binaries, real stdio and an isolated synthetic ACP.
// The prior binary must be r45h, whose settled turn leaves B queued. Never
// reuse a data directory or discover a personal CLI as a substitute.
import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { DatabaseSync } from 'node:sqlite';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { Core, createProject, registerRuntime, until } from './live-golden-path/core.mjs';
import { accessLevel, png } from './live-golden-path/turns.mjs';

assert.equal(process.argv.length, 4, 'usage: node scripts/verify-queue-recovery.mjs r45h-core candidate-core');
const [prior, candidate] = process.argv.slice(2).map(path => realpathSync(path));
const digest = file => createHash('sha256').update(readFileSync(file)).digest('hex');
const emit = row => console.log(JSON.stringify(row));
assert.notEqual(digest(prior), digest(candidate));
emit({prior:digest(prior), candidate:digest(candidate)});
const model = 'gate-acp-model';
const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
const image = png();
const attachments = [{...image, sizeBytes:image.size}];

async function run(mode) {
  const cold = mode === 'A';
  const box = realpathSync(mkdtempSync(join(tmpdir(),'queue-')));
  const cwd = join(box,'workspace');
  const trace = join(box,'trace');
  const data = join(box,'data');
  const env = {
    HOME:join(box,'home'), SHELL:'/bin/sh', GIT_CONFIG_NOSYSTEM:'1',
    PEER_AGENT_HOME:data, PEER_HOME:data, PEER_DATA_HOME:data, TMPDIR:join(box,'tmp'),
    PATH:'/usr/bin:/bin:/usr/sbin:/sbin', NO_PROXY:'*',
  };
  const wrapper = join(env.HOME,'.local/bin/gate-acp');
  for (const dir of [cwd, data, env.TMPDIR, dirname(wrapper)]) mkdirSync(dir,{recursive:true});
  const fixture = [process.execPath,join(import.meta.dirname,'verify-cli-first-control.mjs'),'--queue-fixture',trace,candidate];
  writeFileSync(wrapper,'#!/bin/sh\nexec '+fixture.map(quote).join(' ')+' "$@"\n',{mode:0o700});
  const received = () => existsSync(trace)
    ? readFileSync(trace,'utf8').trim().split('\n').map(line=>JSON.parse(line)).filter(row=>row.tag)
    : [];
  const launch = binary => new Core(binary,cwd,{...env,PEER_CREDENTIAL_HELPER_PATH:join(dirname(binary),'peer-credential-helper')});
  let core = launch(cold ? prior : candidate);
  emit({mode, box});
  try {
    await core.initialize();
    const project = await createProject(core,cwd);
    const probe = await registerRuntime(core,{instanceId:'gate-acp',manifestId:'opencode',binaryPath:wrapper});
    assert.ok(probe.admitted);
    const {workspaceId,conversationId} = project;
    const key = {workspaceId,targetKind:'main_chat',targetId:conversationId};
    const list = () => core.ok('worker.queue.list',key);
    const snapshot = async name => {
      const queue = await list();
      const {attempts} = await project.projection();
      emit({name,phase:queue.slotPhase,policy:queue.drainPolicy,revision:queue.stateRevision,
        queue:queue.items.map(row=>[row.queueId,row.status,row.attachmentCount]),
        attempts:attempts.map(row=>[row.inputId,row.state,row.failure?.causeCode]),received:received()});
      return queue;
    };
    await core.ok('project.profile.update',{workspaceId,modelPolicy:{overrides:{
      verifier:{mode:'fixed',modelProviderId:'gate-acp',target:{runtimeId:'gate-acp',modelId:model,reasoningEffort:'high'}},
    }}});
    await accessLevel(project,'full_local');
    const selection = {kind:'acp',acpProductId:'opencode',instanceId:'gate-acp',model,effort:'high'};
    await project.select(selection);
    // r45h may still be creating its coordination index at submit return.
    // Check the original input after the first observable adapter receipt.
    const firstId = randomUUID();
    await core.ok('project.bot.submitInput',{workspaceId,conversationId,inputId:firstId,surface:'desktop',text:'[queue:'+mode+']'});
    await until('first prompt',()=>received().length === 1,30_000);
    const operationId = randomUUID();
    await core.ok('worker.delivery.send',{...key,text:'[queue:B]',operationId,attachments});
    const busy = await snapshot('enqueued');
    const firstHistory = await project.bot('readConversation',{conversationId,latest:true});
    assert.ok(firstHistory.ok,firstHistory.code);
    assert.equal(firstHistory.messages.filter(m=>m.inputId===firstId).length,1);
    assert.equal(busy.items.length,1);
    assert.equal(busy.items[0].attachmentCount,1);
    if (mode==='STOP') await project.bot('stopResponse',{turnId:busy.activeTurnId});
    await until('terminal first attempt',async()=> (await project.projection()).attempts
      .some(a=>['answered','failed','cancelled','effect_unknown'].includes(a.state)),35_000);
    if (!cold) await until('paused',async()=> (await list()).drainPolicy?.startsWith('paused_'),15_000);
    const settled = await snapshot('settled');
    assert.equal(settled.items.length,1);
    assert.equal(received().length,1);
    await core.shutdown();
    core = launch(candidate);
    project.core = core;
    await core.initialize();
    // Deliberately no runtime.list / register / probe on the upgrade side.
    await project.bot('hostConfigure',{enabled:true,heartbeatIntervalMs:100});
    if (!cold) {
      await sleep(1000);
      const reopened = await snapshot('reopened');
      assert.equal(reopened.drainPolicy,settled.drainPolicy);
      assert.equal(reopened.items[0].queueId,busy.items[0].queueId);
      assert.equal(received().length,1);
      assert.equal(reopened.drainPolicy,mode === 'STOP' ? 'paused_after_stop' : 'paused_after_failure');
      assert.equal(reopened.slotPhase,'idle');
      await core.ok('worker.queue.action',{...key,action:'resume_queue',operationId:randomUUID()});
    }
    const answered = async count => until('settled once',async()=>{
      const {attempts} = await project.projection();
      return attempts.length===count && attempts.some(a=>a.inputId===operationId && a.state==='answered')
        && !attempts.some(a=>['running','queued','preparing'].includes(a.state));
    },40_000);
    await answered(2);
    if (cold) {
      await project.submit('[queue:TEXT]');
      await answered(3);
      await project.submit('[queue:IMAGE]',{attachments});
      await answered(4);
    }
    await until('idle after handoff', async()=> (await list()).slotPhase === 'idle', 15_000);
    const final = await snapshot('final');
    assert.equal(final.items.length,0);
    const history = await project.bot('readConversation',{conversationId,latest:true});
    assert.ok(history.ok);
    assert.equal(history.messages.filter(m=>m.inputId===operationId).length,1);
    const expected = cold ? ['A','B','TEXT','IMAGE'] : [mode,'B'];
    assert.deepEqual(received().map(r=>r.tag),expected.map(name=>'[queue:'+name+']'));
    assert.ok(received()[1].parts.includes('image'));
    if (cold) {
      assert.ok(received()[3].parts.includes('image'));
      // Keep stable history ids even when configuration-only boundaries are
      // present. A reset or handoff with visible content remains a real row.
      const visible = rows => rows.filter(m => m.kind !== 'context_boundary' || m.content?.trim()).map(m=>m.id);
      const interactions = async () => {
        const page = await project.bot('readConversation',{conversationId,view:'interactions',presentationOnly:true,latest:true,limit:50});
        assert.ok(page.ok,page.code);
        assert.deepEqual(page.messages.map(m=>m.id),visible(page.messages));
        return page.messages.map(m=>m.id);
      };
      const expectedIds = visible(history.messages);
      const boundaryCount = () => {
        const db = new DatabaseSync(join(data,'project-runtime/matters.sqlite'),{readOnly:true});
        try {
          return db.prepare("SELECT count(*) AS n FROM timeline_outbox WHERE target_logical_conversation_id=? AND entity_kind='boundary' AND purpose='admission' AND state IN ('acked','committed')").get(conversationId).n;
        } finally {
          db.close();
        }
      };
      const baseline = boundaryCount();
      const screen = await interactions();
      assert.ok(screen.length >= 8);
      for (let i=0;i<50;i++) {
        await project.select(selection);
        await project.select({...selection,effort:'low'});
        await project.select(selection);
      }
      assert.deepEqual(await interactions(),screen);
      const latest = await project.bot('readConversation',{conversationId,latest:true,limit:50});
      assert.ok(latest.ok,latest.code);
      assert.deepEqual(visible(latest.messages),expectedIds);
      const boundaries = boundaryCount()-baseline;
      assert.equal(boundaries,100);
      let before;
      const raw = [];
      do {
        const page = await project.bot('readConversation',{conversationId,before,latest:true,limit:3});
        assert.ok(page.ok,page.code);
        raw.unshift(...page.messages);
        assert.ok(raw.length <= 200);
        if (!page.hasMore) break;
        assert.ok(page.nextCursor && page.nextCursor !== before);
        before = page.nextCursor;
      } while (true);
      assert.deepEqual(visible(raw),expectedIds);
      assert.equal(new Set(raw.map(m=>m.id)).size,raw.length);
      assert.equal(received().length,4);
      emit({same:50,roundTrips:50,boundaries,visible:screen.length,paginated:raw.length});
      // Even on an idle target a second RPC with the same operation cannot
      // create a second attempt or transfer an attachment a second time.
      const direct = {...key,text:'[queue:DIRECT]',operationId:randomUUID(),attachments};
      await core.ok('worker.delivery.send',direct);
      const duplicate = await core.ok('worker.delivery.send',direct);
      assert.equal(duplicate.deduped,true);
      await until('idle direct delivery',async()=>{
        const {attempts} = await project.projection();
        return attempts.some(a=>a.inputId===direct.operationId && a.state==='answered')
          && (await list()).slotPhase==='idle';
      },40_000);
      const appended = await snapshot('direct');
      assert.equal(appended.items.length,0);
      assert.equal(received().length,5);
      assert.equal(received()[4].tag,'[queue:DIRECT]');
      assert.ok(received()[4].parts.includes('image'));
    }
  } finally {
    await core.shutdown();
  }
}
for (const mode of ['A','STOP','FAIL']) await run(mode);
