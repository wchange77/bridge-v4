'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const {nativeFixture,options,until,codex}=require('./driver-fixtures.cjs');

const source='codex';
const fault=kind=>error=>error.kind===kind;
const open=(c,requestId)=>c.call('session/create',{source,requestId});
const list=async c=>(await c.call('session/list',{source})).sessions.map(s=>s.key);
const ask=(c,key,requestId)=>c.call('turn/send',{source,key,requestId,text:'permission',write:true});
async function decision(c,key,turn,allow){
  const event=await until(()=>c.events.find(e=>e.params.type==='approval'&&e.params.key===key));
  return {key,turn,token:event.params.token,allow};
}
function profiles(t){
  const f=nativeFixture(t);
  const a=path.join(f.home,'账号 A');
  const b=path.join(f.home,'Account B');
  for(const x of [a,b])fs.mkdirSync(x,{mode:0o700});
  const script='#!'+process.execPath+'\n'+
    "if(process.argv.slice(2).join(' ')==='app-server')require('node:fs').appendFileSync(require('node:path').join(process.env.CODEX_HOME,'starts'),'1\\n');\n"+
    '('+codex.toString()+')()';
  fs.writeFileSync(path.join(f.bin,'codex'),script);
  const run=profile=>f.start(['--allow-write'],{CODEX_HOME:profile});
  const starts=profile=>fs.readFileSync(path.join(profile,'starts'),'utf8').trim().split('\n').length;
  return {f,a,b,run,starts};
}

test('parallel profiles isolate identical native IDs, operations, approvals and recovery',options,async t=>{
  const {f,a,b,run,starts}=profiles(t);
  const first=run(a),second=run(b);
  const [{key:left},{key:right}]=await Promise.all([open(first,'open-a'),open(second,'open-b')]);
  assert.notEqual(left,right);
  assert.deepEqual([starts(a),starts(b)],[1,1]);
  assert.deepEqual(await list(first),[left]);
  assert.deepEqual(await list(second),[right]);
  await assert.rejects(second.call('operation/get',{source,requestId:'open-a'}),fault('conflict'));
  await assert.rejects(open(second,'open-a'),fault('conflict'));
  await assert.rejects(first.call('session/resume',{source,key:right,requestId:'wrong-profile'}),fault('missing'));
  const both=Promise.all([ask(first,left,'turn-a'),ask(second,right,'turn-b')]);
  const [yes,no]=await Promise.all([decision(first,left,'turn-a',true),decision(second,right,'turn-b',false)]);
  assert.notEqual(yes.token,no.token);
  await assert.rejects(first.call('approval/decide',{...yes,token:no.token}),fault('stale'));
  await assert.rejects(second.call('approval/decide',{...no,token:yes.token}),fault('stale'));
  assert.equal((await second.call('approval/decide',no)).status,'denied');
  assert.equal((await first.call('approval/decide',yes)).status,'allowed-once');
  assert.deepEqual((await both).map(r=>r.status),['done','done']);
  assert.deepEqual(f.read('calls').filter(s=>s==='accept'||s==='decline').sort(),['accept','decline']);
  assert.equal((await ask(first,left,'turn-a')).duplicate,true);
  await assert.rejects(ask(second,right,'turn-a'),fault('conflict'));
  await first.stop();
  assert.equal((await second.call('turn/send',{source,key:right,requestId:'continue-b',text:'still here'})).status,'done');
  const back=run(a);
  assert.equal((await back.call('session/resume',{source,key:left,requestId:'resume-a'})).key,left);
  assert.equal((await ask(back,left,'turn-a')).duplicate,true);
  assert.deepEqual([starts(a),starts(b)],[2,1]);
  assert.equal(f.read('calls').filter(s=>s.startsWith('turn/start')).length,3);
  assert.deepEqual(await Promise.all([back.stop(),second.stop()]),[0,0]);
});

test('a different directory at an active profile path cannot inherit the live turn',options,async t=>{
  const {f,a,run}=profiles(t);
  const c=run(a);
  const {key}=await open(c,'before');
  replaceDirectory(a);
  await assert.rejects(c.call('turn/send',{source,key,requestId:'after',text:'other profile'}),fault('mismatch'));
  assert.deepEqual(f.read('calls'),['thread/start']);
  await c.stop();
});

function replaceDirectory(dir){
  fs.renameSync(dir,dir+'.retained');
  fs.mkdirSync(dir,{mode:0o700});
}

test('a replaced profile cannot read or resume by path in the same service',options,async t=>{
  const {f,a,run}=profiles(t);
  const c=run(a);
  const {key}=await open(c,'start');
  await c.call('session/close',{key});
  replaceDirectory(a);
  for(const [method,params] of [
    ['session/list',{}],
    ['operation/get',{requestId:'start'}],
    ['session/resume',{key,requestId:'resume'}],
  ])await assert.rejects(c.call(method,{source,...params}),fault('mismatch'));
  assert.deepEqual(f.read('calls'),['thread/start']);
  await c.stop();
});

test('replacing a directory with an outstanding approval cannot accept that approval',options,async t=>{
  const {f,a,run}=profiles(t);
  const c=run(a);
  const {key}=await open(c,'create');
  const pending=ask(c,key,'pending').then(value=>value,error=>error);
  const request=await decision(c,key,'pending',true);
  replaceDirectory(a);
  await assert.rejects(c.call('approval/decide',request),fault('mismatch'));
  await until(()=>f.read('calls').includes('decline'));
  assert(!f.read('calls').includes('accept'));
  await pending;
  assert.equal((await c.call('runtime/status')).approvals,0);
  await c.stop();
});

test('first use may create the default profile, normal file changes remain valid, loss fails closed',options,async t=>{
  const f=nativeFixture(t),c=f.start();
  const dir=path.join(f.home,'.codex');
  const {key}=await open(c,'initial');
  fs.mkdirSync(dir,{mode:0o700,recursive:true});
  const send=requestId=>c.call('turn/send',{source,key,requestId,text:'fixture'});
  assert.equal((await send('created')).status,'done');
  fs.writeFileSync(path.join(dir,'synthetic'),'test');
  assert.equal((await send('ordinary')).status,'done');
  fs.renameSync(dir,dir+'.retained');
  await assert.rejects(send('vanished'),fault('mismatch'));
  assert.equal(f.read('calls').filter(s=>s.startsWith('turn/start')).length,2);
  await c.stop();
});

test('a desktop ACP session rejects a new directory at the old configuration path',options,async t=>{
  const {f,a}=profiles(t);
  const desktop=path.resolve(__dirname,'../../plugins/agents/bridge-codex/node/acp.cjs');
  const c=f.launch([desktop],{CODEX_HOME:a});
  await c.call('initialize',{protocolVersion:1});
  const {sessionId}=await c.call('session/new',{cwd:f.workspace,mcpServers:[]});
  assert.equal(sessionId,'thread-001');
  replaceDirectory(a);
  await assert.rejects(c.call('session/prompt',{sessionId,prompt:[{type:'text',text:'wrong profile'}]}),fault('mismatch'));
  assert.deepEqual(f.read('calls'),['thread/start']);
  await c.stop();
});

for(const swap of [false,true])test('desktop approval is bound to the directory that asked for it: '+(swap?'changed':'unchanged'),options,async t=>{
  const {f,a}=profiles(t);
  const desktop=path.resolve(__dirname,'../../plugins/agents/bridge-codex/node/acp.cjs');
  const c=f.launch([desktop],{CODEX_HOME:a});
  await c.call('initialize',{protocolVersion:1});
  const {sessionId}=await c.call('session/new',{cwd:f.workspace,mcpServers:[]});
  await c.call('session/set_config_option',{sessionId,configId:'mode',value:'acceptEdits'});
  const pending=c.call('session/prompt',{sessionId,prompt:[{type:'text',text:'permission'}]})
    .then(value=>value,error=>error);
  const request=await until(()=>c.events.find(e=>e.method==='session/request_permission'));
  assert.equal(request.params.sessionId,sessionId);
  if(swap)replaceDirectory(a);
  c.write({id:request.id,result:{outcome:{outcome:'selected',optionId:'allow'}}});
  const result=await pending;
  if(swap){
    assert.equal(result.kind,'unknown');
    assert.equal(await c.exit,1);
    assert(!f.read('calls').includes('accept'));
  }else{
    assert.equal(result.stopReason,'end_turn');
    assert.equal(f.read('calls').filter(s=>s==='accept').length,1);
    assert.equal(await c.stop(),0);
  }
});

test('the profile inspected for capabilities cannot be exchanged before session creation',options,async t=>{
  const {f,a,run}=profiles(t);
  const c=run(a);
  assert.equal((await c.call('adapter/inspect',{source})).auth,'confirmed');
  replaceDirectory(a);
  await assert.rejects(open(c,'unexpected'),fault('mismatch'));
  await assert.rejects(c.call('adapter/inspect',{source}),fault('mismatch'));
  assert.deepEqual(f.read('calls'),[]);
  await c.stop();
});

test('native review is bound to the observed directory at the worker and consumes one revision',options,async t=>{
  const {f,a,b,run}=profiles(t);
  const c=run(a);
  const {key}=await open(c,'start-turn');
  await assert.rejects(c.call('turn/send',{source,key,requestId:'lost',text:'crash'}),fault('unknown'));
  const worker=f.launch([path.resolve(__dirname,'../../plugins/agents/bridge-codex/node/worker.cjs')],{CODEX_HOME:a});
  const read=()=>worker.call('engine/outcome',{key});
  const pending=await read();
  assert.equal(pending.pending,true);
  assert.equal(pending.locked,false);
  const review=extra=>worker.call('engine/outcome',{key,reviewedAt:pending.updated,...extra});
  const digest=value=>require('node:crypto').createHash('sha256').update(JSON.stringify(value)).digest('hex');
  const proof=root=>{
    const stat=fs.statSync(root,{bigint:true});
    const tag=digest([source,fs.realpathSync.native(root)]);
    return digest(['crush-profile-v1',tag,String(stat.dev),String(stat.ino),String(stat.birthtimeNs)]);
  };
  await assert.rejects(review({}),{code:-32603});
  await assert.rejects(review({directoryId:proof(b)}),{code:-32603});
  assert.deepEqual(await read(),pending);
  const directoryId=proof(a);
  replaceDirectory(a);
  await assert.rejects(review({directoryId}),{code:-32603});
  await assert.rejects(read(),{code:-32603});
  await assert.rejects(review({directoryId:proof(a)}),{code:-32603});
  fs.renameSync(a,a+'.unused');
  fs.renameSync(a+'.retained',a);
  assert.deepEqual(await read(),pending);
  assert.deepEqual(await review({directoryId}),{pending:false});
  await assert.rejects(review({directoryId}),{code:-32603});
  assert.equal((await c.call('operation/get',{source,requestId:'lost'})).status,'reviewed');
  assert.deepEqual(await Promise.all([worker.stop(),c.stop()]),[0,0]);
});
