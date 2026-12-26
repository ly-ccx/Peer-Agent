// Local signed-bundle exercise. Never start a personal engine or use an owner profile.
import assert from 'node:assert/strict';
import { randomUUID, createHash } from 'node:crypto';
import { spawnSync, spawn } from 'node:child_process';
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import { Core, createProject, registerRuntime, until } from './live-golden-path/core.mjs';
import { accessLevel } from './live-golden-path/turns.mjs';

const sha = s => createHash('sha256').update(s).digest('hex');
const fragment = "中文规格\r\n```sh\r\necho '$a' | grep \"a\\b\"\r\n```\r\n";
const spec = fragment.repeat(Math.floor(15360 / Buffer.byteLength(fragment))) + 'x'.repeat(15360 % Buffer.byteLength(fragment));
const model = 'gate-acp-model';
const denied = ['group_create','group_send','matter_ask','matter_dispatch','matter_submit','browser_use','computer_use'];
const thin = ['git_query','group_list','group_read','global_bot_inspect','global_bots_list','matter_diagnostics','matter_list','matter_read','memory_read','readonly_exec','workspace_list','workspace_read','workspace_search'];
const path = '/usr/bin:/bin:/usr/sbin:/sbin';
const emit = x => console.log(JSON.stringify(x));

async function discover(port) {
  assert.match(port.url, /^http:\/\/127\.0\.0\.1:\d+\/mcp$/);
  const headers = Object.fromEntries(port.headers.map(h => [h.name,h.value]));
  headers['Content-Type'] = 'application/json';
  const rpc = async (method,params={},notify=false) => {
    const response = await fetch(port.url,{method:'POST',headers,body:JSON.stringify({jsonrpc:'2.0',...(!notify && {id:1}),method,params})});
    assert.ok(response.ok);
    if (!notify) return response.json();
  };
  await rpc('initialize',{protocolVersion:'2025-06-18'});
  await rpc('notifications/initialized',{},true);
  const {result} = await rpc('tools/list');
  const names = result.tools.map(t => t.name).sort();
  const bytes = Buffer.byteLength(JSON.stringify(result));
  assert.ok(names.length);
  return {names,bytes,rpc};
}

async function checkThin({names,bytes,rpc}) {
  assert.ok(names.length && names.length<=13 && names.every(n=>thin.includes(n)), JSON.stringify(names));
  const groups = names.includes('group_list');
  assert.equal(groups,names.includes('group_read'));
  assert.ok(bytes<=(groups ? 7800 : 6800),String(bytes));
  if (groups) {
    const {result}=await rpc('tools/call',{name:'group_list',arguments:{}});
    assert.ok(result?.structuredContent?.evidenceRef && !result.isError,JSON.stringify(result?.structuredContent?.error));
    assert.ok(Array.isArray(result.structuredContent.output.items));
  }
  for(const name of denied) {
    const body = await rpc('tools/call',{name,arguments:{}});
    assert.ok(body.error || body.result?.isError,name);
  }
  return {names,bytes,denied};
}

async function fixture(trace, binary, queue = false) {
  const record = row => appendFileSync(trace,JSON.stringify(row)+'\n');
  if(process.argv.includes('--version')) {
    assert.ok(!process.env.PEER_CONTROL_MCP_TOKEN && !process.env.PEER_CLI_BIN);
    console.log('opencode v2.6.7');
    return;
  }
  let session,servers,control,level='low';
  const catalog = () => ({sessionId:session,configOptions:[
    {id:'model',type:'select',category:'model',currentValue:model,options:[{value:model}]},
    {id:'effort',type:'select',category:'thought_level',currentValue:level,options:['high','low'].map(value=>({value}))},
  ]});
  try {
    for await(const line of createInterface({input:process.stdin})) {
      const {id,method,params:p} = JSON.parse(line);
      if(id==null)continue;
      const reply = result => emit({jsonrpc:'2.0',id,result});
      if(method==='initialize') reply({protocolVersion:1,agentInfo:{name:'gate',version:'2.6.7'},agentCapabilities:{...(queue && {promptCapabilities:{image:true}}),loadSession:true,mcpCapabilities:{http:true}}});
      else if(['session/new','session/resume','session/load'].includes(method)){
        session=p.sessionId??randomUUID();
        servers=p.mcpServers;
        control=servers?.length ? await discover(servers[0]) : null;
        record({
          method,
          servers:servers?.length,
          alias:!!process.env.PEER_CLI_BIN,
          cliCmd:!!process.env.PEER_CLI_COMMAND,
          socket:!!process.env.PEER_CONTROL_SOCKET,
          token:!!process.env.PEER_CONTROL_TOKEN,
        });
        reply(catalog());
      } else if(method==='session/set_config_option'){
        if(p.configId==='effort')level=p.value;
        reply(catalog());
      } else if(method==='session/prompt'){
        const text=p.prompt.map(part=>part.text).join('\n');
        if (queue) {
          const tag = text.match(/\[queue:[A-Z]+\]/g)?.at(-1);
          record({tag, parts:p.prompt.map(part=>part.type)});
          if (tag === '[queue:STOP]') await sleep(30_000);
          if (tag === '[queue:A]' || tag === '[queue:FAIL]') await sleep(2200);
          if (tag === '[queue:FAIL]') process.exit(12);
          emit({jsonrpc:'2.0',method:'session/update',params:{sessionId:session,update:{
            sessionUpdate:'agent_message_chunk',content:{type:'text',text:'Local fixture reply.'},
          }}});
          const usage = tag === '[queue:B]'
            ? {inputTokens:107064, outputTokens:19370, cachedReadTokens:1393130}
            : {inputTokens:30, outputTokens:5, cachedReadTokens:10};
          reply({stopReason:'end_turn', usage});
          continue;
        }
        let answer='Local fixture finished.';
        if(control && text.includes('[gate:thin]')){
          assert.equal(servers.length,1);
          assert.ok(!process.env.PEER_CLI_BIN);
          record({G04:await checkThin(control)});
        } else if(!control && process.env.PEER_CLI_BIN) {
          assert.equal(servers.length, 0, 'CliFirst must mount 0 peer_control MCP servers');
          assert.ok(process.env.PEER_CLI_COMMAND, 'PEER_CLI_COMMAND required in CliFirst');
          assert.ok(process.env.PEER_CONTROL_TOKEN, 'PEER_CONTROL_TOKEN required in CliFirst');
          if (process.platform !== 'win32') {
            assert.ok(process.env.PEER_CONTROL_SOCKET, 'PEER_CONTROL_SOCKET required on Unix');
          }
          const runCli = (cliArgs, stdinJson) => {
            const res = spawnSync(process.env.PEER_CLI_BIN, [...cliArgs, '--json'], {
              cwd: process.cwd(),
              env: process.env,
              input: stdinJson === undefined ? undefined : JSON.stringify(stdinJson),
              encoding: 'utf8',
            });
            return { status: res.status, out: res.stdout, err: res.stderr };
          };
          const ctxRes = runCli(['agent-context']);
          assert.equal(ctxRes.status, 0, ctxRes.out + ctxRes.err);
          const ctxData = JSON.parse(ctxRes.out).data;
          const wires = (ctxData.commands ?? []).map(c => c.wire ?? c.mcp ?? c.name ?? c);
          assert.ok(!wires.includes('browser_use') && !wires.includes('computer_use'));
          assert.ok(text.includes('<peer_cli>'), 'CliFirst must inject <peer_cli> context');
          record({G02:true,G03:servers.length,G10:'CliFirst',commands:wires.length,pid:process.pid,socket:!!process.env.PEER_CONTROL_SOCKET});
          if(text.includes('Read the specification and submit a report.')){
            const readRes = runCli(['matter', 'read', '--json-stdin'], { include_spec: true });
            assert.equal(readRes.status, 0, readRes.out + readRes.err);
            let page = JSON.parse(readRes.out).data.output ?? JSON.parse(readRes.out).data;
            let content = page.specContent;
            while(page.specTruncated){
              const nextRes = runCli(['matter', 'read', '--json-stdin'], { include_spec: true, spec_offset: page.specNextOffset });
              assert.equal(nextRes.status, 0, nextRes.out + nextRes.err);
              page = JSON.parse(nextRes.out).data.output ?? JSON.parse(nextRes.out).data;
              content += page.specContent;
            }
            record({length:Buffer.byteLength(content),prefix:content.slice(0,85),end:content.slice(-40),has:content.includes(spec),keys:Object.keys(page)});
            assert.ok(content.includes(spec));
            writeFileSync(join(process.cwd(),'report.md'),'Verified specification.');
            const report='完整交付\r\n'+fragment;
            // ADR 176 Domain 2: dirty code_patch worktree must reject submit with UNCOMMITTED_WORKTREE_CHANGES
            // and actionable `peer matter commit` guidance before committing.
            const dirtySub = runCli(['matter', 'submit', '--json-stdin'], {operation_id:'gate-submit-dirty',short_summary:'Fixture report',report_body:report});
            assert.notEqual(dirtySub.status, 0, 'dirty code_patch worktree must fail submit preflight');
            const dirtyJson = JSON.parse(dirtySub.out);
            assert.equal(dirtyJson.details?.causeCode, 'UNCOMMITTED_WORKTREE_CHANGES', dirtySub.out);
            assert.match(dirtyJson.message ?? '', /peer matter commit/i, dirtySub.out);
            // Now commit via managed `peer matter commit` CLI and submit cleanly!
            const commitRes = runCli(['matter', 'commit', '--all', '--message', 'Add verified fixture report']);
            assert.equal(commitRes.status, 0, commitRes.out + commitRes.err);
            // Distinguish the managed commit, submitted report and parent
            // observation. All Git reads stay inside the fixture worktree.
            const git = args => {
              const result = spawnSync('git',args,{encoding:'utf8',env:process.env});
              assert.equal(result.status,0,result.stderr);
              return result.stdout.trim();
            };
            const commit = git(['rev-parse','HEAD']);
            assert.match(commit,/^[a-f0-9]{40,64}$/);
            assert.equal(git(['show','HEAD:report.md']),'Verified specification.');
            assert.equal(git(['status','--porcelain']),'');
            record({matter:page.matterId,dirtyRejected:dirtyJson.details.causeCode,commit,tree:git(['rev-parse','HEAD^{tree}'])});
            const subRes = runCli(['matter', 'submit', '--json-stdin'], {operation_id:'gate-submit',short_summary:'Fixture report',report_body:report});
            assert.equal(subRes.status, 0, subRes.out + subRes.err);
            record({submitted:page.matterId,committed:true,commit,specSha:sha(spec),reportSha:sha(report)});
            answer='Fixture report submitted.';
          } else if(text.lastIndexOf('[gate:dispatch]')>text.lastIndexOf('[gate:resolve]')){
            const invalid = runCli(['matter', 'dispatch', '--json-stdin'], {operation_id:'gate-invalid',title:'Test',goal:'Verify',done_means:['Checked'],spec_body:'a'.repeat(32769)});
            assert.notEqual(invalid.status, 0);
            const data={title:'Local control verification',goal:'Read and report',done_means:['Report submitted'],
              spec_body:spec,instruction:'Read the specification and submit a report.',access_mode:'workspace_write',
              workspace_binding:'git_worktree',
              runtime_spec:{instance_id:'gate-acp',model,effort:'high'}};
            const dispRes = runCli(['matter', 'dispatch', '--json-stdin'], {...data,operation_id:'gate-dispatch'});
            assert.equal(dispRes.status, 0, dispRes.out + dispRes.err);
            const dispatch = JSON.parse(dispRes.out).data.output ?? JSON.parse(dispRes.out).data;
            assert.ok(dispatch.matterId,JSON.stringify(Object.keys(dispatch)));
            record({dispatch:dispatch.matterId});
          } else if(text.includes('[gate:resolve]')){
            const matter_id=text.match(/\[gate:resolve\] (\S+)/)[1];
            const readRes = runCli(['matter', 'read', '--json-stdin'], {matter_id,include_report:true});
            assert.equal(readRes.status, 0, readRes.out + readRes.err);
            const read = JSON.parse(readRes.out).data.output ?? JSON.parse(readRes.out).data;
            assert.ok(read.reportContent?.includes('完整交付'));
            const resRes = runCli(['matter', 'resolve', '--json-stdin'], {operation_id:'gate-resolve',matter_id,expected_revision:read.revision,outcome:'done',summary:'Verified report'});
            assert.equal(resRes.status, 0, resRes.out + resRes.err);
            record({resolved:matter_id});
          }
        } else record({noControl:true});
        emit({jsonrpc:'2.0',method:'session/update',params:{sessionId:session,update:{sessionUpdate:'agent_message_chunk',content:{type:'text',text:answer}}}});
        reply({stopReason:'end_turn'});
      } else reply({});
    }
  } catch(error) {
    record({failure:error.message.slice(0,700),line:error.stack.split('\n').find(s=>s.includes('verify-cli-first'))});
    throw error;
  }
}

async function integrated(binary,box,env){
  const cwd=join(box,'workspace'), trace=join(box,'trace'), wrapper=join(env.HOME,'.local/bin/gate-acp');
  mkdirSync(cwd);mkdirSync(dirname(wrapper),{recursive:true});
  writeFileSync(join(cwd,'peer'),'#!/bin/sh\nexit 98\n',{mode:0o700});
  const quote=s=>"'"+s.replaceAll("'","'\\''")+"'";
  writeFileSync(wrapper,'#!/bin/sh\nexec '+[process.execPath,import.meta.filename,'--fixture',trace,binary].map(quote).join(' ')+' "$@"\n',{mode:0o700});
  for (const args of [['init','-b','main'],['config','user.name','Gate'],['config','user.email','gate@example.test'],['add','peer'],['commit','-m','Isolated fixture']]){
    assert.equal(spawnSync('git',args,{env,cwd}).status,0);
  }
  const core=new Core(binary,cwd,env);
  const rows=()=>existsSync(trace)?readFileSync(trace,'utf8').trim().split('\n').map(line=>JSON.parse(line)):[];
  try{
    await core.initialize();
    const project=await createProject(core,cwd);
    const probe=await registerRuntime(core,{instanceId:'gate-acp',manifestId:'opencode',binaryPath:wrapper});
    assert.ok(probe.admitted,JSON.stringify([probe.state,probe.stage,probe.diagnosticCode,probe.admissionBlockers]));
    await core.ok('project.profile.update',{workspaceId:project.workspaceId,modelPolicy:{overrides:{verifier:{mode:'fixed',modelProviderId:'gate-acp',target:{runtimeId:'gate-acp',modelId:model,reasoningEffort:'high'}}}}});
    await accessLevel(project,'full_local');
    await project.select({kind:'acp',acpProductId:'opencode',instanceId:'gate-acp',model,effort:'high'});
    await project.run('[gate:dispatch]',{},60000);
    const matterId=rows().find(r=>r.dispatch)?.dispatch;
    assert.ok(matterId);
    const detail=()=>core.ok('project.matter.get',{workspaceId:project.workspaceId,matterId});
    let last; await until('worker report',async()=>{
      if(rows().some(r=>r.failure))throw Error('Worker failed');
      const d=await detail();
      if(last!==d.runs[0]?.state){last=d.runs[0]?.state;emit({state:last,failure:d.runs[0].failureCode,status:d.matter.status});}
      return d.matter.latestReportArtifact && !d.matter.activeRunId;
    },23000);
    const receipt=rows().find(row=>row.matter===matterId&&row.dirtyRejected);
    assert.equal(receipt?.dirtyRejected,'UNCOMMITTED_WORKTREE_CHANGES');
    assert.ok(rows().some(row=>row.submitted===matterId && row.commit===receipt.commit));
    await project.run('[gate:resolve] '+matterId,{},60000);
    assert.ok(rows().some(r=>r.resolved===matterId));
    await accessLevel(project,'restricted_local');
    await project.run('[gate:thin]',{},60000);
    assert.ok(rows().some(r=>r.G04));
    const launches=rows().filter(r=>r.G02);
    assert.ok(launches.length>=3 && new Set(launches.map(r=>r.pid)).size===launches.length);
    emit({G01:"authenticated OpenCode 2.6.7 CliFirst (0 peer_control MCP)",G09: matterId, distinctProcesses:launches.length});
    await accessLevel(project,'full_local');
    mkdirSync(join(env.HOME,'.claude'),{recursive:true});
    for (const engine of ['claude','codex']){
      const instanceId='gate-'+engine, manifestId=engine==='claude'?'claude_code':engine;
      const binaryPath=join(dirname(wrapper),instanceId);
      writeFileSync(binaryPath,'#!/bin/sh\nexec '+[process.execPath,import.meta.filename,'--native',trace,engine].map(quote).join(' ')+' "$@"\n',{mode:0o700});
      const check=await registerRuntime(core,{instanceId,manifestId,binaryPath});
      assert.ok(check.admitted,JSON.stringify([engine,check.state,check.diagnosticCode,check.admissionBlockers]));
      await project.select({kind:manifestId,instanceId,model:instanceId+'-model',effort:'high'});
      try {await project.run('[gate:native]',{},60000);}
      catch (error) {
        const v=await project.projection();
        emit({failure:v.attempts.at(-1)?.failure});
        throw error;
      }
      const mount=rows().findLast(row=>row.native===engine&&row.turn);
      assert.ok(mount,engine);
      assert.equal(mount.mcp,false, `${engine} must mount 0 peer_control MCP tools in CliFirst`);
      assert.equal(mount.cli,true, `${engine} must inject managed peer CLI in CliFirst`);
      if (process.platform !== 'win32') {
        assert.equal(mount.socket,true, `${engine} must inject PEER_CONTROL_SOCKET on Unix`);
      }
    }
  } finally {
    try { await core.shutdown(); } finally { rows().forEach(emit); }
  }
}

// Controlled transport faults and clocks are isolated from the live Broker above.
async function transport(binary,box,env){
  const token=randomUUID(), hits=[], groupCalls=[];
  let concurrent=0,peak=0;
  const server=createServer(async(req,res)=>{
    if (req.headers.authorization!=='Bearer '+token) return res.writeHead(403).end();
    let raw='';
    req.setEncoding('utf8');
    for await(const chunk of req)raw+=chunk;
    const {method,params,id}=JSON.parse(raw);
    const send=result=>res.end(JSON.stringify({jsonrpc:'2.0',id,result}));
    if(method==='initialize' && params.peerHelp?.startsWith('group_')){
      const name=params.peerHelp;
      const properties=['group_create','group_send'].includes(name)?{operation_id:{type:'string'}}:{};
      return send({protocolVersion:'2025-06-18',peerCommands:['group_list','group_read','group_create','group_send'],
        peerInputRoot:box,peerHelp:{name,inputSchema:{properties}}});
    }
    if(method==='initialize')return send({protocolVersion:'2025-06-18',peerCommands:['matter_dispatch'],
      peerInputRoot:box,peerHelp:{name:'matter_dispatch',inputSchema:{properties:{title:{type:'string'},spec_body:{type:'string'},operation_id:{type:'string'}}}}});
    if(!id)return res.writeHead(202).end();
    assert.equal(method,'tools/call');
    if(params.name.startsWith('group_')){
      groupCalls.push(params);
      return send({structuredContent:{ok:true,tool:params.name}});
    }
    const {title,spec_body,operation_id}=params.arguments;
    hits.push(operation_id);
    if(title==='slow'){
      peak=Math.max(peak,++concurrent);
      await sleep(12500);
      --concurrent;
    }
    if(title==='disconnect')return res.destroy();
    if(title==='conflict'||title==='failed')return send({isError:true,structuredContent:{error:title==='conflict'?'VERSION_CONFLICT':'NOT_FOUND'}});
    if(Buffer.byteLength(spec_body??'')>32768)return send({isError:true,structuredContent:{
      error:'INVALID_INPUT',tool:'matter_dispatch',stage:'validation',field:'spec_body',reason:'too_long',
      expected:'32768 bytes',actual:'string',hint:'See help',example:{title:'Review'},effect:'not_dispatched',
    }});
    return send({structuredContent:{ok:true,digest:sha(spec_body??''),operationId:operation_id}});
  });
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  const exitCodes=new Set();
  const run=(args,input,status=0,auth=token,command=['matter','dispatch'])=>new Promise((resolve,reject)=>{
    const child=spawn(binary,[...command,...args,'--json'],{cwd:box,env:{...env,
      PEER_CONTROL_MCP_ENDPOINT:'http://127.0.0.1:'+server.address().port+'/mcp',PEER_CONTROL_MCP_TOKEN:auth}});
    let out='',err='';
    child.stdout.setEncoding('utf8').on('data',chunk=>out+=chunk);
    child.stderr.setEncoding('utf8').on('data',chunk=>err+=chunk);
    child.stdin.on('error',()=>{}).end(input);
    child.on('error',reject);
    child.on('close',code=>{
      try {
        assert.equal(code,status,out.slice(0,400));
        assert.equal(err,status?out:'');
        assert.equal(out.split('\n').length,2);
        exitCodes.add(code);
        const reply=JSON.parse(out);
        assert.ok(!out.includes(token));
        resolve(reply.data??reply);
      } catch(e){reject(e);}
    });
  });
  const json=(obj,status=0)=>run(['--json-stdin'],JSON.stringify(obj),status);
  try{
    for(const receipt of [await json({title:'wire',spec_body:spec}),await run(['--title','file','--spec-file','-'],spec)]){
      assert.equal(receipt.digest,sha(spec));
      assert.equal(receipt.operationId,hits.shift());
    }
    const group_id=randomUUID();
    for (const [action,args] of [
      ['list',{}], ['read',{group_id}],
      ['create',{title:'Group gate',member_bot_ids:[randomUUID()],operation_id:'explicit-create'}],
      ['send',{group_id,expected_revision:1,text:'A public note',operation_id:'explicit-post'}]
    ]){
      const invoke=(body,status)=>run(['--json-stdin'],JSON.stringify(body),status,token,['group',action]);
      if(args.operation_id){
        await invoke({...args,operation_id:undefined},2);
        assert.equal(groupCalls.length,0);
      }
      const response=await invoke(args,0);
      assert.equal(response.tool,'group_'+action);
      assert.deepEqual(groupCalls.shift(),{name:'group_'+action,arguments:args});
    }
    emit({managedGroupRoutes:4,missingWriteKeyDispatched:0});
    const local=join(box,'spec.md');
    writeFileSync(local,spec);
    assert.equal((await run(['--spec-file',local])).digest,sha(spec));
    await run(['--spec-file','/dev/null'],undefined,4);
    assert.equal((await json({spec_body:'x'.repeat(32768)})).digest,sha('x'.repeat(32768)));
    const diagnostic=await json({spec_body:'x'.repeat(32769)},2);
    for(const k of ['tool','stage','field','reason','expected','actual','hint','example','effect'])assert.ok(diagnostic.details[k],k);
    assert.equal(diagnostic.details.operationId,hits.at(-1));
    assert.equal(diagnostic.details.hint,'See peer matter dispatch --help');
    const before=hits.length;
    for(const raw of ['{}{}','[]','{"k":0,"k":1}','{"x":"\\u0000"}',' '.repeat(65535)+'{}',JSON.stringify({x:Array(8200).fill(0)}),'{"x":'+'['.repeat(25)+'0'+']'.repeat(25)+'}']){
      await run(['--json-stdin'],raw,2);
    }
    await run(['--json-stdin','--title','bad'],'{}',2);
    await run(['--json-stdin'],'{}',4,randomUUID());
    assert.equal(before,hits.length);
    await json({title:'failed'},1);
    await json({title:'conflict'},3);
    const unknown=await json({title:'disconnect'},5);
    assert.equal(hits.filter(k=>k===unknown.details.operationId).length,1);
    const started=performance.now();
    await Promise.all([json({title:'slow'}),json({title:'slow'})]);
    const elapsed=performance.now()-started;
    assert.ok(elapsed>12000 && peak===2);
    assert.deepEqual([...exitCodes].sort(),[0,1,2,3,4,5]);
    // Verify pure Unix Domain Socket transport (`PEER_CONTROL_SOCKET` alone, NO loopback URL!)
    if (process.platform !== 'win32') {
      const sockPath = join(box, 'ctl-test.sock');
      const udsServer = createServer(async(req, res) => {
        if (req.headers.authorization !== 'Bearer ' + token) return res.writeHead(403).end();
        let raw = '';
        req.setEncoding('utf8');
        for await (const chunk of req) raw += chunk;
        const { method, params, id } = JSON.parse(raw);
        if (method === 'initialize') {
          return res.end(JSON.stringify({
            jsonrpc: '2.0',
            id,
            result: {
              protocolVersion: '2025-06-18',
              peerCommands: ['matter_list'],
              peerInputRoot: box,
              peerHelp: { name: 'matter_list', inputSchema: { properties: {} } },
            },
          }));
        }
        if (!id) return res.writeHead(202).end();
        assert.equal(method, 'tools/call');
        assert.equal(params.name, 'matter_list');
        return res.end(JSON.stringify({ jsonrpc: '2.0', id, result: { structuredContent: { ok: true, transport: 'uds', items: [] } } }));
      });
      await new Promise(resolve => udsServer.listen(sockPath, resolve));
      try {
        const udsRes = await new Promise((resolve, reject) => {
          const child = spawn(binary, ['matter', 'list', '--json'], {
            cwd: box,
            env: { ...env, PEER_CONTROL_SOCKET: sockPath, PEER_CONTROL_TOKEN: token },
          });
          let stdout = '', stderr = '';
          child.stdout.setEncoding('utf8').on('data', c => stdout += c);
          child.stderr.setEncoding('utf8').on('data', c => stderr += c);
          child.on('error', reject);
          child.on('close', status => resolve({ status, stdout, stderr }));
        });
        assert.equal(udsRes.status, 0, udsRes.stdout + udsRes.stderr);
        const udsJson = JSON.parse(udsRes.stdout);
        assert.equal(udsJson.data?.transport, 'uds', udsRes.stdout);
      } finally {
        udsServer.closeAllConnections();
        udsServer.close();
      }
    }
    emit({G05:sha(spec),bytes:Buffer.byteLength(spec),G06:diagnostic.details,exitCodes:[...exitCodes].sort(),G07:'foreign token rejected',G08:{elapsed,peak,replayed:0},udsOnlyVerified:process.platform !== 'win32'});
  }finally{server.closeAllConnections();server.close();}
}

async function deletion(binary,box,env){
  // Create a second isolated catalog so rediscovery uses an actual PATH hit.
  const data=join(box,'catalog'), bin=join(box,'bin'), external=join(bin,'opencode');
  mkdirSync(bin);
  writeFileSync(external,'#!/bin/sh\nexit 0\n',{mode:0o700});
  const managed=join(data,'runtimes/managed/opencode'), version=join(managed,'v1');
  const login=join(box,'login-sentinel');
  writeFileSync(login,'intact');
  const sandbox={...env,PATH:bin+':'+env.PATH,PEER_AGENT_HOME:data,PEER_HOME:data,PEER_DATA_HOME:data};
  const core=new Core(binary,box,sandbox);
  try {
    await core.initialize();
    const list=async()=>core.call('runtime.instances.list',{});
    const included=row=>row.manifestId==='opencode';
    const initial=await list();
    const found=initial.discoveredInstances.find(included);
    assert.ok(found);
    await core.call('runtime.instances.delete',{instanceId:found.instanceId,expectedRevision:initial.revision});
    assert.ok(!(await list()).discoveredInstances.some(included));
    assert.ok(existsSync(external));
    mkdirSync(version,{recursive:true});
    const binaryPath=join(version,'opencode');
    writeFileSync(binaryPath,'#!/bin/sh\nexit 0\n',{mode:0o700});
    writeFileSync(join(version,'.peer-installed.json'),JSON.stringify({manifestId:'opencode',binaryPath}));
    const saved=await core.call('runtime.instances.upsert',{instance:{instanceId:'managed-example',manifestId:'opencode',displayName:'OpenCode',authMode:'byos',enabled:true,binaryPath}});
    assert.ok((await list()).instances.some(included));
    await core.call('runtime.instances.delete',{instanceId:'managed-example',expectedRevision:saved.revision});
    assert.ok(!existsSync(managed));
    assert.ok(existsSync(external));
    assert.equal(readFileSync(login,'utf8'),'intact');
  } finally {await core.shutdown();}
  const restarted=new Core(binary,box,sandbox);
  try {
    await restarted.initialize();
    const after=await restarted.call('runtime.instances.list',{});
    assert.ok(![...after.instances,...after.discoveredInstances].some(row=>row.manifestId==='opencode'));
    emit({deletion:{hiddenAfterRestart:true,managedRemoved:true,externalPreserved:true,loginPreserved:true}});
  } finally {await restarted.shutdown();}
}

async function main(){
  const binary=realpathSync(process.argv[2]);
  const box=realpathSync(mkdtempSync(join(tmpdir(),'p27-')));
  const data=join(box,'data');
  const env={HOME:join(box,'home'),SHELL:'/bin/sh',GIT_CONFIG_NOSYSTEM:'1',PEER_AGENT_HOME:data,PEER_HOME:data,PEER_DATA_HOME:data,TMPDIR:join(box,'tmp'),PATH:path,NO_PROXY:'*',
    PEER_CREDENTIAL_HELPER_PATH:join(dirname(binary),'peer-credential-helper')};
  try{
    mkdirSync(env.TMPDIR);mkdirSync(data);
    const results=await Promise.allSettled([integrated(binary,box,env),transport(binary,box,env)]);
    for(const r of results)if(r.status==='rejected')throw r.reason;
    await deletion(binary,box,env);
  }finally{rmSync(box,{recursive:true,force:true});}
}
if(process.argv[2]==='--queue-fixture')await fixture(process.argv[3],process.argv[4],true);
else if(process.argv[2]==='--fixture')await fixture(process.argv[3],process.argv[4]);
else if(process.argv[2]==='--native'){
  const [trace,engine,...args]=process.argv.slice(3);
  if(args[0]==='--version')console.log(engine==='claude'?'2.1.354 (Claude Code)':'codex-cli 0.179.0');
  else if(args[0]==='auth')emit({loggedIn:true});
  else if(args[0]==='login')console.log('Logged in');
  else {
    const mcp=args.includes('--mcp-config')||args.some(a=>a.includes('mcp_servers.peer_control.'));
    const turn=engine==='claude'?args.includes('--settings'):args[0]==='app-server'&&!args.includes('generate-json-schema');
    appendFileSync(trace,JSON.stringify({native:engine,turn,flags:args.filter(a=>a.startsWith('--')).map(a=>a.split('=')[0]),cli:!!process.env.PEER_CLI_BIN,cliCmd:!!process.env.PEER_CLI_COMMAND,socket:!!process.env.PEER_CONTROL_SOCKET,mcp})+'\n');
    if (mcp) {
      const url=engine==='claude'?JSON.parse(args[args.indexOf('--mcp-config')+1]).mcpServers.peer_control.url:
        JSON.parse(args.find(a=>a.startsWith('mcp_servers.peer_control.url=')).split('=').slice(1).join('='));
      const {names}=await discover({url,headers:[{name:'Authorization',value:'Bearer '+process.env.PEER_CONTROL_MCP_TOKEN}]});
      assert.ok(names.includes('matter_read') && names.includes('matter_dispatch'));
    }
    process.argv.splice(2,3,engine,trace);
    await import('./live-golden-path/fixture-engine.mjs');
  }
}else await main();
