'use strict';
// Fixed, synthetic task protocol for a temporary client on each host. No model,
// shell, arbitrary command, host name or project path is supplied by the peer.
process.once('uncaughtException',error=>{
  const here=error.stack?.match(/matrix-peer.cjs:(\d+)/)?.[1]??'0';
  const reason=/^[A-Z_]+$/.test(error.code)?error.code:'BOOT_ERROR';
  console.log('MATRIX '+JSON.stringify({ok:false,reason,source:here}));
  process.exitCode=1;
});
const fs=require('node:fs');
const os=require('node:os');
const path=require('node:path');
const assert=require('node:assert/strict');
const {randomBytes}=require('node:crypto');
const {createInterface}=require('node:readline');
const {setTimeout:delay}=require('node:timers/promises');
const {DatabaseSync}=require('node:sqlite');
const {Receiver}=require('./bundle/services/vessel/worker.cjs');
const {runAction,runLink}=require('./bundle/plugins/vessel/bridge-vessel/node/vessel.cjs');
const {catalog,driver:nativeDriver}=require('./bundle/adapters/index.cjs');
const {locate}=require('./bundle/adapters/resolve.cjs');
const root=fs.realpathSync(process.cwd());
const home=fs.realpathSync(os.homedir());
const binary=path.join(home,'.local','bin');
assert.equal(home,root);
assert.equal(root,fs.realpathSync(os.tmpdir()));
assert.equal(root,fs.realpathSync(__dirname));
const workspace=path.join(root,'public-demo');
fs.mkdirSync(workspace,{mode:0o700});
let driver=nativeDriver;
if(process.platform==='darwin'){
  // This data volume permits reading scripts but does not execute files.
  // Inject the Node-based CLI double only in the fixture. The packaged
  // inspector, protocol bridge, policy, Runtime and journal are unchanged.
  const {spawn}=require('node:child_process');
  const {oneShot}=require('./bundle/packages/agent-core/peer.cjs');
  const file=path.join(root,'fixture-entry.cjs');
  fs.writeFileSync(file,[
    "const assert=require('node:assert/strict');",
    "const mode=process.argv.pop();",
    "assert(['native','worker'].includes(mode));",
    "require('./bundle/adapters/codex/node/resolve.cjs').locate=name=>{",
    "assert.equal(name,'codex');return {program:process.execPath,args:[__dirname+'/.local/bin/fixture.cjs']};};",
    "require('./bundle/adapters/codex/node/'+mode+'.cjs');"
  ].join('\n'),{flag:'wx'});
  const launch=mode=>spawn(process.execPath,[file,mode],{cwd:workspace,env:process.env,stdio:['pipe','pipe','ignore']});
  driver=meta=>{
    assert.equal(meta.source,'codex');
    return {inspect:()=>oneShot(launch('worker'),'engine/inspect',{}),open:()=>launch('native')};
  };
}else{
  const located=locate('codex');
  assert.ok(located&&(located.args[0]||located.program).startsWith(binary+path.sep));
}
const send=runLink();
const device=process.argv[2];
const nonce=()=>randomBytes(16).toString('hex');
const marker=path.join(root,'release');
const trace=path.join(root,'calls');
function turns(){
  const rows=fs.existsSync(trace)?fs.readFileSync(trace,'utf8').trim().split(/\r?\n/):[];
  const turn=rows.filter(r=>r.startsWith('turn/start '));
  assert(turn.every(r=>r==='turn/start readOnly local'));
  return turn.length;
}
function ledger(){
  const db=new DatabaseSync(path.join(home,'.crush-runtime','sessions-v1.sqlite'),{readOnly:true});
  try{return db.prepare("SELECT count(*) AS n FROM operations WHERE kind='send' AND status='done'").get().n;}
  finally{db.close();}
}
const expect=async check=>{
  const until=Date.now()+12000;
  while(Date.now()<until){
    if(check())return;
    await delay(25);
  }
  throw Error('native timeout');
};
const route=(from,to)=>({from,to,project:'demo',repo:'demo',source:'codex'});
const idOk=id=>typeof id==='string'&&/^[a-f0-9]{32}$/.test(id);
let worker,target,baseline,logged,previous,lost=false;
let sender,offer,task;
async function act(command,other,expected){
  const call=(op,extra={})=>runAction({op,...sender,...extra},send,()=>true);
  const lookup=()=>call('run-get',{id:task.id});
  const submit=()=>call('run-submit',task);
  switch(command){
    case 'accept':{
      assert(!worker);
      if(fs.existsSync(marker))fs.unlinkSync(marker);
      target=route(other,device);
      baseline=turns();
      previous=0; lost=false;
      worker=new Receiver({root:workspace,publicOnly:true,route:target,catalog,driver,
        post:send,emit:e=>{if(e.event==='receipt')previous++;if(e.event==='reconcile')lost=true;}});
      const state=await worker.tick();
      assert(state.ready&&!state.busy);
      logged=ledger();
      return {ready:true};
    }
    case 'submit':{
      sender=route(device,other);
      const result=await runAction({op:'run-list'},send);
      const entry=result.data?.routes.find(row=>row.side==='sender'&&row.route.from===device&&row.route.to===other);
      assert(entry?.online&&entry.route.source==='codex');
      offer=entry.offer;
      task={id:nonce(),text:'synthetic task',offer};
      const [first,again]=await Promise.all([submit(),submit()]);
      assert(first.ok&&again.ok&&first.data.duplicate!==again.data.duplicate);
      assert.equal(first.data.receipt.status,'queued');
      assert.equal(again.data.receipt.id,task.id);
      return {accepted:1,duplicate:1,id:task.id};
    }
    case 'run':{
      assert.equal((await worker.tick()).busy,true);
      await worker.idle();
      assert.equal(previous,1);
      assert.equal(turns()-baseline,1);
      assert.equal(ledger()-logged,1);
      return {turns:1};
    }
    case 'done':{
      assert(idOk(expected)&&task.id===expected);
      const {data}=await lookup();
      assert.equal(data.status,'done');
      assert.equal(data.id,expected);
      return {done:true};
    }
    case 'hold':{
      task={id:nonce(),text:'hold',offer};
      const response=await submit();
      assert(response.ok&&!response.data.duplicate);
      return {id:task.id};
    }
    case 'started':{
      assert((await worker.tick()).busy);
      await expect(()=>turns()===baseline+2);
      return {started:true};
    }
    case 'running':{
      const response=await lookup();
      assert.equal(response.data?.status,'running');
      return {running:true};
    }
    case 'offline':{
      const response=await lookup();
      assert(!response.ok&&['connection','timeout'].includes(response.error));
      return {unreachable:true};
    }
    case 'finish-offline':{
      assert(idOk(expected));
      fs.writeFileSync(marker,'resume',{flag:'wx',mode:0o600});
      await worker.idle();
      assert(lost&&previous===1);
      assert.equal(turns()-baseline,2);
      assert.equal(ledger()-logged,2);
      const result=require('node:child_process').spawnSync(process.execPath,[path.join(root,'bundle','vessel.cjs'),
        'local','--source','codex','--workspace',workspace,'--id',expected,'--public'],
        {env:process.env,cwd:workspace,encoding:'utf8',timeout:8000,maxBuffer:32768});
      assert.equal(result.status,0);
      const local=JSON.parse(result.stdout);
      assert.equal(local.id,expected);
      assert.equal(local.creation,'done');
      assert.equal(local.turn,'done');
      assert.match(local.key,/^crush1\.[0-9a-f]{64}$/);
      return {local:1,delivered:0};
    }
    case 'resume':{
      await worker.tick();
      await worker.idle();
      assert.equal(previous,2);
      assert.equal(turns()-baseline,2);
      return {recovered:1};
    }
    case 'receipt':{
      assert(idOk(expected)&&expected===task.id);
      const response=await lookup();
      assert.equal(response.data?.status,'done');
      assert.equal(response.data.id,expected);
      const retry=await submit();
      assert(retry.ok&&retry.data.duplicate&&retry.data.receipt.status==='done');
      return {queried:1,duplicate:1};
    }
    case 'queue':{
      const pending={id:nonce(),text:'pending revocation',offer};
      const response=await call('run-submit',pending);
      assert.equal(response.data?.receipt.status,'queued');
      return {queued:true};
    }
    case 'denied':{
      const get=await lookup();
      const create=await call('run-submit',{...task,id:nonce()});
      assert(!get.ok&&!create.ok&&get.error==='denied'&&create.error==='denied');
      return {blocked:2};
    }
    case 'revoked':{
      await assert.rejects(worker.tick(),e=>e.message==='denied');
      await worker.stop().catch(e=>assert.equal(e.message,'denied'));
      worker=null;
      assert.equal(turns()-baseline,2);
      assert.equal(ledger()-logged,2);
      assert.equal(previous,2);
      return {undispatched:1,turns:turns()-baseline};
    }
    default:throw Error('invalid');
  }
}
async function start(){
  const write=data=>process.stdout.write('MATRIX '+JSON.stringify(data)+'\n');
  write({os:process.platform,node:process.versions.node});
  for await(const line of createInterface({input:process.stdin})){
    const {command,peer,id}=JSON.parse(line);
    if(command==='close')break;
    try{
      assert(/^station-[abcd]$/.test(peer)&&peer!==device);
      write({ok:true,...await act(command,peer,id)});
    }catch(error){
      const reason=['denied','invalid','connection','timeout','mismatch','private','failed','transport','unsupported',
        'stale','unavailable','state','native timeout'].includes(error?.kind||error?.message)?error.kind||error.message:'assertion';
      const source=error.stack?.match(/matrix-peer.cjs:(\d+)/)?.[1]??'unknown';
      write({ok:false,reason,source});
    }
  }
  if(worker)await worker.stop().catch(()=>{});
}
start().catch(()=>{process.exitCode=1;});
