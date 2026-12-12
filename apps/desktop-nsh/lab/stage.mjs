import {isolated} from './isolate.mjs';
import {seed} from './seed.mjs';
import {once} from 'node:events';
import {createInterface} from 'node:readline';
import {setTimeout as wait} from 'node:timers/promises';
import {execFileSync} from 'node:child_process';
import {existsSync,copyFileSync,readFileSync,unlinkSync,writeFileSync} from 'node:fs';
import assert from 'node:assert/strict';
const {UI,CORE,F,O}=process.env;
const mode=process.argv[2]||'dirty';
await isolated(async box=>{
 const git=(...args)=>execFileSync('/usr/bin/git',args,{cwd:box.root+'/studio',env:{HOME:box.root,GIT_CONFIG_NOSYSTEM:'1',PATH:'/usr/bin:/bin'},encoding:'utf8'}).trim();
 let workspaceId;
 await seed(box,CORE,async(call,p)=>{
 workspaceId=p.workspaceId;
 await call('project.matter.create',{workspaceId,operationId:crypto.randomUUID(),brief:{title:'桌面试点',goal:'核对发布条件',doneMeans:'完成试点评估'}});
 });
 const fixture=box.launch(F,[mode]);fixture.stdout.resume();assert.deepEqual(await once(fixture,'exit'),[0,null]);
 const initial=git('rev-parse','HEAD');
 const child=box.launch(UI,[],{PEER_NATIVE:CORE,PEER_CORE_DAEMON:'1',NSH_LAB_DIFF:readFileSync(box.root+'/review.diff','utf8')});
 child.stderr.pipe(process.stderr);
 const done=once(child,'exit'),events=[],rss=[];
 const start=performance.now();
 const sample=name=>{const data=JSON.parse(execFileSync('/usr/bin/python3',['lab/tree.py',String(child.pid)]));rss.push({name,...data});console.log(name,data.treeMiB,data.processes.map(p=>p.name))};
 createInterface({input:child.stdout}).on('line',line=>{console.log(line);if(line.startsWith('{'))events.push({...JSON.parse(line),ms:performance.now()-start})});
 const send=async(cmd,delay=180)=>{child.stdin.write(cmd+'\n');await wait(delay)};
 const until=async(test,from=0)=>{for(let n=0;n<200;n++){const e=events.slice(from).find(test);if(e)return e;if(child.exitCode!==null||child.signalCode)break;await wait(30)}throw Error('missing '+test)};
 const shot=async(name)=>{const file='shot-'+name;await send(file);await until(v=>v.shot===file);copyFileSync(box.root+'/'+file+'.png',O+'/'+file+'.png')};
 const pair=async name=>{await shot('paper-'+name);await send('theme',420);await shot('obsidian-'+name);await send('theme',350)};
 try{
 await until(v=>v.ready);await until(v=>v.handoff);await until(v=>v.artifact?.endsWith("report.v1.md"));
 await send("merge_now",600);await until(v=>v.handoff?.stoppedReason);
 if(mode==='conflict'){
 assert.equal(git('status','--porcelain'),'');assert.equal(git('rev-parse','HEAD'),initial);
 await wait(650);await pair("conflict");await send("discard_changes");await pair("confirm");await send("discard_changes",600);
 assert.ok(events.some(v=>v.confirmDiscard&&v.handled));
 }else{
 await wait(550);await pair('dirty');
 git('restore','.');for(let n=0;n<3;n++)unlinkSync(box.root+'/studio/new'+n);
 const idx=events.length;await send('recheck_target',600);await until(v=>v.handoff?.actions.includes('merge_now'),idx);
 await send("merge_now",900);await until(v=>v.status==="delivered");assert.equal(git('show','HEAD:file0'),'worker');assert.notEqual(git('rev-parse','HEAD'),initial);
 }
 const queue=box.data+'/project-runtime/'+workspaceId+'/input-queue.jsonl';
 const proof={initial,head:git('rev-parse','HEAD'),status:git('status','--porcelain'),posts:box.posts(),queueBytes:existsSync(queue)?readFileSync(queue).length:0};
 console.log(proof);events.push(proof);
 assert.equal(proof.posts,0);assert.equal(proof.queueBytes,0);
 if(mode==='conflict')return;
 await send('ask',550);
 if(events.some(v=>v.questions)){
 await send('mark');await send('answer');await send('commit');await send('shift');await send('inspect');await pair('gate');await send('race',400);await send('enter',400);await pair('version');
 }
 for(const page of ['diff','settings','usage','canvas','web']){
 if(page==='web'){await send('home',550);sample('before')}
 await send(page,page==='web'?2600:650);sample(page);await pair(page);
 if(page==='diff'){await send('middle');await shot('diff-middle');await send('ui.rs');await shot('diff-end');await send('usage');sample('diffUsage');await send('usage')}
 if(page==='usage')await send('usage');
 if(page==='web'){await send("toggle");await send("external");await send("local-file",650);await send('home',1200);sample("closed");await wait(4000);sample("closed5s")}
 }
 await send("variable",700);sample('variable');await shot('latest');await send("up",500);await send('prepend',500);await send('save');await shot('anchor');await send('away',450);await send('return',450);await send('variable',500);await send('restore',500);await send('inspect-position');await shot('restored');
 for(let i=5200;i<10000;i+=200)await send("down-"+i,65);
 await send('latest',1300);await shot('end');sample('end');
 await send('ping');
 }finally{
 if(child.exitCode===null&&!child.signalCode)child.stdin.end('quit\n');
 const exit=await done;writeFileSync(O+'/'+mode+'.json',JSON.stringify({events,rss,exit},null,2));assert.deepEqual(exit,[0,null])
 }
});
