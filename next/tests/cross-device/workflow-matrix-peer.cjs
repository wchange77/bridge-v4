'use strict';
// Each process lives in an empty, disposable profile. No user CLI, task text,
// executable path, shell command or local directory is accepted on stdin.
const fs=require('node:fs'),os=require('node:os'),path=require('node:path');
const {spawn,execFileSync}=require('node:child_process');
const {createInterface}=require('node:readline');
const {setTimeout:delay}=require('node:timers/promises');
const assert=require('node:assert/strict');
const {DatabaseSync}=require('node:sqlite');
const {Lead}=require('./bundle/services/workflow/lead.cjs');
const {receiver}=require('./bundle/services/workflow/remote.cjs');
const {runLink}=require('./bundle/plugins/vessel/bridge-vessel/node/vessel.cjs');
const {catalog,driver:nativeDriver}=require('./bundle/adapters/index.cjs');
const {locate}=require('./bundle/adapters/resolve.cjs');

const output=data=>process.stdout.write('MATRIX '+JSON.stringify(data)+'\n');
function failure(error){
  const issue=error?.kind||error?.message;
  const source=error.stack?.match(/matrix-peer.cjs:(\d+)/)?.[1]??'unknown';
  const checkSite=issue==='stale'&&error.stack?.includes('project.cjs:')?
    (error.stack.includes('settings (')?'config':error.stack.includes('checkout (')?'index':'head'):null;
  const reason=['denied','invalid','connection','timeout','mismatch','private','failed','transport',
    'unsupported','stale','unavailable','state','git','native timeout','occupied'].includes(issue)||
    /^(?:none|reconcile|rejected|unknown|done|cancelled) (?:sent|miss) (?:dirty|clean)$/.test(issue)||
    /^(?:none|reconcile|rejected|unknown|done|cancelled) (?:none|pulse|claim|start|finish) (?:ok|error)$/.test(issue)||
    /^git (?:init|add|commit|rev-parse) [a-z ]{3,14}$/.test(issue)?issue:'assertion';
  output({ok:false,reason:checkSite||(reason.startsWith('git ')?reason.replaceAll(' ','_'):reason),source});
}
const root=fs.realpathSync(process.cwd());
const workspace=path.join(root,'public-demo'),binary=path.join(root,'.local','bin');
const hold=path.join(root,'hold-workflow'),release=path.join(root,'release');
const device=process.argv[2];
let tests;
const stations=['station-a','station-b','station-c','station-d'];
const send=runLink();
let head,lead,worker,baseline,original,armed=false,submitted=0,history=0;
function fixtureDriver(){
  if(process.platform!=='darwin'){
    const file=locate('codex');
    assert.ok(file&&(file.args[0]||file.program).startsWith(binary+path.sep));
    return nativeDriver;
  }
  // The Mac scratch volume is non-executable. Only the synthetic Codex
  // locator changes; the packaged adapter, protocol and service are intact.
  const {oneShot}=require('./bundle/packages/agent-core/peer.cjs');
  const file=path.join(root,'fixture-entry.cjs');
  fs.writeFileSync(file,[
    "const assert=require('node:assert/strict');const mode=process.argv.pop();",
    "assert(['native','worker'].includes(mode));",
    "require('./bundle/adapters/codex/node/resolve.cjs').locate=name=>{",
    "assert.equal(name,'codex');return {program:process.execPath,args:[__dirname+'/.local/bin/fixture.cjs']};};",
    "require('./bundle/adapters/codex/node/'+mode+'.cjs');",
  ].join('\n'),{flag:'wx'});
  const launch=mode=>spawn(process.execPath,[file,mode],{cwd:workspace,env:process.env,stdio:['pipe','pipe','ignore']});
  return meta=>{
    assert.equal(meta.source,'codex');
    return {inspect:()=>oneShot(launch('worker'),'engine/inspect',{}),open:()=>launch('native')};
  };
}
function git(...args){
  try{
    return execFileSync('git',['-c','user.name=Fixture','-c','user.email=fixture@example.invalid',
      '-c','core.autocrlf=false','-c','core.hooksPath=/dev/null','-c','commit.gpgsign=false',...args],
      {env:{...process.env,GIT_ALLOW_PROTOCOL:'',GIT_CONFIG_GLOBAL:'/dev/null',GIT_CONFIG_NOSYSTEM:'1',
        GIT_AUTHOR_DATE:'2026-01-15T10:00:00Z',GIT_COMMITTER_DATE:'2026-01-15T10:00:00Z'},
        shell:false,windowsHide:true,encoding:'utf8',cwd:workspace,timeout:8000,stdio:['ignore','pipe','pipe']}).trim();
  }catch(error){
    const message=String(error.stderr??'');
    const type=['config','invalid path','unsafe','ownership','permission','hook','identity','not found','index','lock'].find(s=>message.toLowerCase().includes(s));
    const category=error.code==='ENOENT'?'missing':type||'failed';
    throw Error('git '+args[0]+' '+category);
  }
}
function turns(){
  const file=path.join(root,'calls');
  const list=fs.existsSync(file)?fs.readFileSync(file,'utf8').trim().split(/\r?\n/):[];
  const count=list.filter(s=>s.startsWith('turn/start '));
  assert(count.every(s=>s==='turn/start readOnly local'));
  return count.length;
}
function receipts(){
  const db=new DatabaseSync(path.join(root,'.crush-runtime','sessions-v1.sqlite'),{readOnly:true});
  try{return db.prepare("SELECT count(*) AS n FROM operations WHERE kind='send' AND status='done'").get().n;}
  finally{db.close();}
}
let observed='none ok';
async function post(request){
  const op=request.action?.op;
  const observe=['pulse','claim','start','finish'].includes(op);
  if(observe)observed=op+' error';
  const result=await send(request);
  if(observe)observed=op+' ok';
  if(request.action?.op==='submit'){
    submitted++;
    if(armed){armed=false;throw Error('connection');}
  }
  return result;
}
const call=input=>lead.handle(input,()=>true);
async function tick(){
  lead.tick(true);
  await lead.idle();
  return (await call({op:'status'})).run;
}
async function begin(peer,local){
  const remote=stations.filter(s=>s!==device).map(s=>'remote-'+s+'-codex');
  const primary=local?'local-codex':'remote-'+peer+'-codex';
  const plan={text:'Verify the fixed public sample commit.',worker:primary,mode:local?'single':'independent',
    reviewer:local?'':'local-codex',checks:remote.filter(id=>id!==primary),gate:false,edit:false,order:'parallel'};
  const expected=(await call({op:'status'})).latest;
  const draft=await call({op:'prepare',action:'start',plan,expected});
  const confirm={op:'confirm',token:draft.token,hash:draft.hash};
  await call(confirm);
  await assert.rejects(call(confirm),e=>e.kind==='stale');
  return tick();
}
function verified(run){
  assert.equal(run.state,'done');
  assert.equal(run.head,head);
  const proofs=run.tasks.map(t=>{
    assert.equal(t.status,'done');assert.equal(t.attempts.length,1);
    const a=t.attempts[0];
    assert(a.started);assert.equal(a.proof.head,head);
    assert.equal(a.proof.decision,'pass');
    if(!t.target.local)assert(!a.summary);
    if(t.role==='verify'){
      const e=a.proof.execution;
      assert.equal(e.command,'node:test-v1');assert.equal(e.head,head);
      assert.equal(e.suite,tests.sha256);assert.equal(e.passed,1);assert.equal(e.exitCode,0);
      assert.equal(e.run,run.id);assert.equal(e.task,t.id);assert.equal(e.attempt,a.id);
      assert.match(e.artifact,/^[0-9a-f]{64}$/);
    }else assert.equal(a.proof.execution,undefined);
    return a.proof;
  });
  assert.equal(new Set(proofs.map(x=>x.session)).size,4);
  assert.equal(new Set(proofs.map(x=>x.actor)).size,4);
  return proofs.filter(p=>p.execution).length;
}
let driver,diagnostic='none';
function describe(e){diagnostic=e.status||e.event;}
async function act(command,peer){
  const options={publicOnly:true,root:workspace,catalog,driver,post,tests,emit:describe};
  switch(command){
    case 'receive':
      baseline=turns();history=receiptsIfPresent();
      worker=receiver({...options,route:{project:'demo',repo:'demo',from:peer,to:device,source:'codex'}});
      return {ready:(await worker.tick()).ready,head};
    case 'lead':{
      lead=new Lead({...options,project:'demo',repo:'demo',allow:['codex'],automatic:false});
      submitted=0;
      armed=true;
      const first=await begin(peer,false);
      assert.equal(first.state,'unknown');
      const before=first.tasks[0].attempts[0].id;
      const run=await tick();
      assert.equal(run.tasks[0].status,'queued');
      assert.equal(run.tasks[0].attempts[0].id,before);
      assert.equal(submitted,1);
      return {head,queried:1};
    }
    case 'execute':
      await worker.tick();await worker.idle();await worker.tick();await worker.idle();
      if(turns()-baseline!==1||receiptsIfPresent()-history!==1){
        const changed=!!git('status','--porcelain=v1','--untracked-files=normal');
        throw Error(diagnostic+(turns()===baseline?' miss':' sent')+(changed?' dirty':' clean'));
      }
      return {once:1};
    case 'parallel':{
      const result=await tick();
      assert.equal(result.tasks[0].status,'done');
      assert.deepEqual((await tick()).tasks.map(t=>t.status),['done','queued','queued','waiting']);
      return {branches:2};
    }
    case 'review':{
      const result=await tick();
      assert.deepEqual(result.tasks.map(t=>t.status),['done','done','done','waiting']);
      const tested=verified(await tick());
      assert.equal(submitted,3);
      return {unique:4,tested};
    }
    case 'hold':
      fs.writeFileSync(hold,'1',{flag:'wx'});
      return {ready:true};
    case 'queue':{
      assert.equal((await begin(peer,true)).tasks[0].status,'done');
      const pending=await tick();
      assert.deepEqual(pending.tasks.map(t=>t.status),['done','queued','queued','queued']);
      original=pending.tasks.slice(1).map(t=>t.attempts[0].id);
      return {pending:3};
    }
    case 'launch':{
      diagnostic='none';
      assert((await worker.tick()).busy);
      const timeout=Date.now()+20000;
      while(turns()-baseline<2&&Date.now()<timeout)await delay(50);
      if(turns()-baseline!==2)throw Error(diagnostic+' '+observed);
      return {running:1};
    }
    case 'started':{
      assert.deepEqual((await tick()).tasks.slice(1).map(t=>t.status),['running','running','running']);
      return {running:3};
    }
    case 'offline':
      fs.writeFileSync(release,'1',{flag:'wx'});await worker.idle();
      assert.equal(receipts()-history,2);
      fs.unlinkSync(release);fs.unlinkSync(hold);
      return {local:1};
    case 'uncertain':
      assert.equal((await tick()).state,'unknown');
      assert.equal(submitted,6);
      return {unknown:3};
    case 'restore':
      await worker.tick();await worker.idle();
      assert.equal(turns()-baseline,2);
      return {restored:1};
    case 'recover':{
      const run=await tick();
      const tested=verified(run);
      assert.deepEqual(run.tasks.slice(1).map(t=>t.attempts[0].id),original);
      assert.equal(submitted,6);
      return {recovered:3,tested};
    }
    case 'revoked':
      await assert.rejects(worker.tick(),e=>e.message==='denied');
      assert.equal(turns()-baseline,2);
      await worker.stop().catch(()=>{});worker=null;
      assert.equal(git('status','--porcelain'),'');
      return {turns:2,blocked:1};
    case 'denied':{
      const run=await tick();
      assert(run.tasks.slice(1).every(t=>t.status==='unknown'&&!t.canRetry));
      assert.equal(submitted,9);
      await lead.close();lead=null;
      return {held:3};
    }
    default:throw Error('invalid');
  }
}
function receiptsIfPresent(){
  return fs.existsSync(path.join(root,'.crush-runtime','sessions-v1.sqlite'))?receipts():0;
}
async function main(){
  assert(stations.includes(device));
  for(const dir of [os.homedir(),os.tmpdir(),__dirname])assert.equal(root,fs.realpathSync(dir));
  fs.mkdirSync(workspace,{mode:0o700});
  git('init','-q','-b','main');
  fs.writeFileSync(path.join(workspace,'fixture.md'),'Public fixture\n',{flag:'wx'});
  git('add','--','fixture.md');git('commit','-qm','fixture');
  head=git('rev-parse','HEAD');assert(/^[a-f0-9]{40}$/.test(head));
  if(process.platform==='darwin'){
    fs.appendFileSync(path.join(workspace,'.git','info','exclude'),'\n/._fixture.md\n/._.git\n/.DS_Store\n');
  }
  const changed=git('status','--porcelain=v1','--untracked-files=normal');
  if(changed){
    const type=changed.includes('?? ._')?'apple':changed.includes('.DS_Store')?'finder':changed.includes('??')?'untracked':'modified';
    throw Error('git init '+type);
  }
  const file=path.join(root,'public.test.cjs');
  const code="require('node:test')('public sample',()=>require('node:assert/strict').equal(require('node:fs').readFileSync('fixture.md','utf8').trim(),'Public fixture'))";
  fs.writeFileSync(file,code,{mode:0o600,flag:'wx'});
  tests={file,sha256:require('node:crypto').createHash('sha256').update(code).digest('hex')};
  driver=fixtureDriver();
  output({os:process.platform,node:process.versions.node});
  for await(const line of createInterface({input:process.stdin})){
    const {command,peer}=JSON.parse(line);
    if(command==='close')break;
    try{
      assert(stations.includes(peer)&&peer!==device);
      output({ok:true,...await act(command,peer)});
    }catch(e){failure(e);}
  }
  if(worker)await worker.stop().catch(()=>{});
  if(lead)await lead.close();
}
main().catch(e=>{failure(e);process.exitCode=1;});
