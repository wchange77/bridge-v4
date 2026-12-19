'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const {once}=require('node:events');
const fs=require('node:fs'),path=require('node:path');
const {nativeFixture,options,until,runtime}=require('../native/driver-fixtures.cjs');
const source='codex';
const rejected=kind=>err=>err.kind===kind;
const desktop=path.resolve(__dirname,'../../plugins/agents/bridge-codex/node/acp.cjs');

test('partial restore cannot re-execute a completed turn through the native service',options,async t=>{
  const f=nativeFixture(t);
  const first=f.start();
  const {key}=await first.call('session/create',{source,requestId:'open'});
  const turn={source,key,text:'one',requestId:'once'};
  assert.equal((await first.call('turn/send',turn)).status,'done');
  assert.equal(await first.stop(),0);
  const file=path.join(f.state,'sessions-v1.sqlite');
  const {DatabaseSync}=require('node:sqlite');
  const db=new DatabaseSync(file);
  try{db.exec('DROP TABLE operations');}finally{db.close();}
  const before=fs.readFileSync(file);
  const second=f.start();
  let disconnected=false;
  try{
    await second.call('session/resume',{source,key,requestId:'resume'});
    await second.call('turn/send',turn);
  }catch(error){
    assert.equal(error.message,'client disconnected');
    disconnected=true;
  }finally{await second.stop();}
  assert.equal(f.read('calls').filter(x=>x.startsWith('turn/start ')).length,1);
  assert.ok(disconnected);
  assert.equal(await second.exit,1);
  assert.match(second.stderr(),/本机运行记录不可用.*确认结果前请勿重发任务/);
  assert.ok(fs.readFileSync(file).equals(before));
});

for(const scenario of ['interrupt','permission','defer-permission'])test('a trusted update keeps the original live turn and its receipt: '+scenario,options,t=>{
  const f=nativeFixture(t);
  if(scenario==='interrupt')f.touch('finished-first');
  // Only the local host can supply a replacement. Use the actual packaged
  // service in a separate empty home, with its normal synthetic Codex driver.
  async function exercise(){
    const assert=require('node:assert/strict');
    const fs=require('node:fs');
    const path=require('node:path');
    const root=process.argv[1];
    const scenario=process.argv[2];
    const {Runtime}=require(path.join(root,'services/local-runtime/runtime.cjs'));
    const {catalog,driver}=require(path.join(root,'adapters/index.cjs'));
    const source='codex';
    const events=[];
    const write=scenario!=='interrupt';
    const host=new Runtime({catalog,driver,root:process.cwd(),allow:[source,'claude'],allowWrite:write,
      notify(event){events.push(event);}});
    const call=(name,p={})=>host.dispatch(name,p,{origin:'local',authorized:true});
    const state=async()=>(await call('runtime/plugins')).plugins.find(p=>p.source===source);
    const trace=()=>fs.readFileSync(path.join(process.env.HOME,'calls'),'utf8').trim().split('\n');
    const approval=()=>events.find(e=>e.type==='approval');
    async function waitFor(condition){
      const deadline=Date.now()+5000;
      while(!condition()){
        assert(Date.now()<deadline);
        await new Promise(resolve=>setTimeout(resolve,15));
      }
    }
    try{
      const {key}=await call('session/create',{source,requestId:'create'});
      const prior=host.registry.get(source);
      const params={source,key,requestId:'active',write,text:write?scenario:'wait'};
      const result=call('turn/send',params);
      result.catch(()=>{}); // Teardown may interrupt the fixture after a failed assertion.
      await waitFor(()=>trace().some(x=>x.startsWith('turn/start ')));
      if(scenario==='permission')await waitFor(approval);
      assert.equal(host.registry.replace({...prior,version:'2.0.0'}).status,'draining');
      const during=await state();
      assert.equal(during.extension.version,prior.version);
      assert.equal(during.pending,'replace');
      assert(during.loaded&&!during.enabled&&during.active===1);
      await assert.rejects(call('session/create',{source,requestId:'other'}),{kind:'disabled'});
      assert.equal((await call('adapter/inspect',{source:'claude'})).auth,'confirmed');
      if(write){
        if(scenario==='defer-permission')fs.writeFileSync(path.join(process.env.HOME,'permission-ready'),'');
        await waitFor(approval);
        const params={key,turn:'active',token:approval().token,allow:true};
        await assert.rejects(call('approval/decide',{...params,turn:'another'}),{kind:'stale'});
        assert.equal((await call('approval/decide',params)).status,'allowed-once');
        await assert.rejects(call('approval/decide',params));
      }else{
        // The original child reports completion when the interrupt arrives.
        await call('turn/interrupt',{key,turn:'active'});
      }
      assert.equal((await result).status,'done');
      const after=await state();
      assert.equal(after.extension.version,'2.0.0');
      assert(after.enabled&&!after.loaded&&after.active===0&&!after.pending);
      assert.equal((await call('runtime/status')).approvals,0);
      assert.equal(trace().filter(x=>x==='accept').length,write?1:0);
      assert.equal((await call('operation/get',{source,requestId:'active'})).status,'done');
      assert.equal((await call('session/resume',{source,key,requestId:'resume'})).key,key);
      assert.equal((await call('turn/send',params)).duplicate,true);
      assert.equal(trace().filter(x=>x.startsWith('turn/start ')).length,1);
      assert.equal(trace().filter(x=>x==='thread/resume').length,1);
      await call('session/close',{key});
    }finally{await host.shutdown();}
    console.log('DRAIN_OK');
  }
  const result=f.run('('+exercise.toString()+')().catch(e=>{console.error(e);process.exitCode=1;})',[path.dirname(runtime),scenario]);
  assert.equal(result.status,0,result.stderr);
  assert.match(result.stdout,/DRAIN_OK/);
});

for(const action of ['disable','remove'])test('a late approval after '+action+' is denied without prompting or waiting',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--enable','claude','--allow-write']);
  const {key}=await c.call('session/create',{source,requestId:'open'});
  const work=c.call('turn/send',{source,key,requestId:'later',text:'defer-permission',write:true});
  work.catch(()=>{});
  await until(()=>f.read('calls').some(x=>x.startsWith('turn/start ')));
  assert.equal((await c.call('adapter/'+action,{source})).status,'draining');
  f.touch('permission-ready');
  const prompt=()=>c.events.find(e=>e.params?.type==='approval');
  await until(()=>prompt()||f.read('calls').includes('decline'));
  assert.equal(Boolean(prompt()),false);
  assert.equal((await work).status,'done');
  assert.deepEqual(f.read('calls'),['thread/start','turn/start workspaceWrite local','decline']);
  assert.equal((await c.call('runtime/status')).approvals,0);
  assert.equal((await c.call('operation/get',{source,requestId:'later'})).status,'done');
  assert.equal((await c.call('adapter/inspect',{source:'claude'})).auth,'confirmed');
  await c.stop();
});

for(const action of ['disable','remove'])test(action+' invalidates a visible approval before the adapter is released',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--allow-write']);
  const {key}=await c.call('session/create',{source,requestId:'open'});
  const work=c.call('turn/send',{source,key,requestId:'ask',text:'permission',write:true});
  work.catch(()=>{});
  const {token}=await until(()=>c.events.find(e=>e.params?.type==='approval')?.params);
  assert.equal((await c.call('runtime/status')).approvals,1);
  assert.equal((await c.call('adapter/'+action,{source})).status,'draining');
  assert.equal((await c.call('runtime/status')).approvals,0);
  await assert.rejects(c.call('approval/decide',{key,turn:'ask',token,allow:true}),
    err=>err.kind==='disabled'||err.kind==='missing');
  assert.equal((await work).status,'done');
  assert.deepEqual(f.read('calls'),['thread/start','turn/start workspaceWrite local','decline']);
  assert.equal((await c.call('runtime/events')).events.length,0);
  await c.stop();
});

test('a lost native subprocess quarantines its interrupted turn while other plugins still run',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--enable','claude']);
  const {key}=await c.call('session/create',{source,requestId:'open'});
  const turn={source,key,text:'crash',requestId:'lost'};
  await assert.rejects(c.call('turn/send',turn),rejected('unknown'));
  assert.equal((await c.call('operation/get',{source,requestId:'lost'})).status,'unknown');
  assert.equal((await c.call('turn/send',turn)).duplicate,true);
  assert.equal((await c.call('adapter/inspect',{source:'claude'})).auth,'confirmed');
  assert.equal(c.stderr().includes('RAW_VENDOR_ERROR'),false);
  const item=(await c.call('session/list',{source})).sessions[0];
  assert.equal(item.state,'unknown');assert.equal(item.occupied,false);
  await assert.rejects(c.call('session/resume',{source,key,requestId:'retry'}),rejected('unknown'));
  await assert.rejects(c.call('session/review',{source,key,updated:0,confirmed:true}),rejected('stale'));
  await c.call('session/review',{source,key,updated:item.updated,confirmed:true});
  await c.call('session/resume',{source,key,requestId:'retry'});
  assert.equal((await c.call('turn/send',turn)).status,'reviewed');
  await c.call('turn/send',{...turn,text:'after review',requestId:'next'});
  assert.equal(f.read('calls').filter(x=>x.startsWith('turn/start')).length,2);
  await c.stop();
});

test('an interrupted session creation is never retried on the same receipt',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--enable','gemini']);
  f.touch('drop-open');
  const p={source:'gemini',requestId:'lost-open'};
  await assert.rejects(c.call('session/create',p),rejected('unknown'));
  assert.deepEqual(await c.call('operation/get',p),{kind:'create',status:'unknown'});
  assert.equal((await c.call('session/create',p)).duplicate,true);
  assert.deepEqual(f.read('acp-calls'),['session/new']);
  assert.equal((await c.call('runtime/status')).projectBusy,false);
  await c.stop();
});

test('invalid framing on an idle provider releases the instance and the worktree',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--enable','gemini']);
  f.touch('bad-idle');
  const p={source:'gemini',requestId:'malformed'};
  const {key}=await c.call('session/create',p);
  await until(()=>c.events.find(e=>e.params.type==='disconnected'&&e.params.key===key));
  await until(async()=>!(await c.call('runtime/status')).projectBusy);
  assert.equal((await c.call('runtime/list')).adapters.find(e=>e.source==='gemini').loaded,false);
  assert.equal((await c.call('adapter/inspect',{source})).available,true);
  await c.stop();
});

test('crash in the controller process makes the outcome unknown, including after relaunch',options,async t=>{
  const f=nativeFixture(t),c=f.start();
  const {key}=await c.call('session/create',{source,requestId:'open'});
  const p={source,key,requestId:'pending',text:'wait'};
  const work=c.call('turn/send',p).catch(()=>null);
  await until(()=>f.read('calls').some(x=>x.startsWith('turn/start')));
  c.child.kill('SIGKILL');await c.exit;await work;
  const restore=f.start();
  assert.equal((await restore.call('operation/get',{source,requestId:'pending'})).status,'unknown');
  assert.equal((await restore.call('turn/send',p)).duplicate,true);
  await assert.rejects(restore.call('session/resume',{source,key,requestId:'forbidden'}),rejected('unknown'));
  assert.equal((await restore.call('runtime/status')).projectBusy,true);
  assert.deepEqual(f.read('calls'),['thread/start','turn/start readOnly local']);
  await restore.stop();
});

test('duplicate delivery, conflicting commands and cancellation during an active turn',options,async t=>{
  const f=nativeFixture(t),c=f.start();
  const {key}=await c.call('session/create',{source,requestId:'open'});
  const turn={source,key,requestId:'message',text:'wait'};
  const a=c.call('turn/send',turn);
  await until(()=>f.read('calls').length===2);
  assert.equal((await c.call('turn/send',turn)).status,'pending');
  await assert.rejects(c.call('turn/send',{...turn,requestId:'second'}),rejected('occupied'));
  await assert.rejects(c.call('turn/interrupt',{key,turn:'bad'}),rejected('stale'));
  await assert.rejects(c.call('session/close',{key}),rejected('occupied'));
  await c.call('turn/interrupt',{key,turn:'message'});
  assert.equal((await a).status,'cancelled');
  assert.equal((await c.call('turn/send',turn)).status,'cancelled');
  assert.deepEqual(f.read('calls'),['thread/start','turn/start readOnly local','interrupt']);
  await c.stop();
});

for(const action of ['disable','remove'])test('an active turn retains the original executor until '+action+' drains',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--enable','claude']);
  const {key}=await c.call('session/create',{source,requestId:'one'});
  const task=c.call('turn/send',{source,key,requestId:'running',text:'slow'});
  await until(()=>f.read('calls').length===2);
  assert.equal((await c.call('adapter/'+action,{source})).status,'draining');
  await assert.rejects(c.call('adapter/enable',{source}),rejected('occupied'));
  await assert.rejects(c.call('session/create',{source,requestId:'more'}),rejected('disabled'));
  assert.equal((await task).status,'done');
  const state=(await c.call('runtime/list')).adapters.find(e=>e.source===source);
  assert.equal((await c.call('operation/get',{source,requestId:'running'})).status,'done');
  const kept=await c.call('session/list',{source});
  assert.deepEqual(kept.sessions.map(row=>[row.key,row.owned]),[[key,false]]);
  if(action==='remove'){
    assert.equal(state,undefined);
    await assert.rejects(c.call('adapter/enable',{source}),rejected('missing'));
  }else{
    assert.equal(state.enabled,false);assert.equal(state.loaded,false);
    assert.equal((await c.call('adapter/enable',{source})).status,'enabled');
    assert.equal((await c.call('adapter/inspect',{source})).available,true);
  }
  await assert.rejects(c.call('adapter/enable',{source:'gemini'}),rejected('denied'));
  assert.equal((await c.call('runtime/status')).projectBusy,false);
  assert.equal((await c.call('adapter/inspect',{source:'claude'})).auth,'confirmed');
  await c.stop();
});

for(const flag of ['finished-first','failed-first'])test('a cancellation request does not replace the actual Codex terminal status: '+flag,options,async t=>{
  const f=nativeFixture(t),c=f.start();
  f.touch(flag);
  const {key}=await c.call('session/create',{source,requestId:'first'});
  const turn={source,key,requestId:'late-cancel',text:'wait'};
  const task=c.call('turn/send',turn).then(v=>v.status,e=>e.kind);
  await until(()=>f.read('calls').some(x=>x.startsWith('turn/start')));
  await c.call('turn/interrupt',{key,turn:turn.requestId});
  const expected=flag==='finished-first'?'done':'unknown';
  assert.equal(await task,expected);
  assert.equal((await c.call('operation/get',{source,requestId:turn.requestId})).status,expected);
  assert.equal((await c.call('turn/send',turn)).duplicate,true);
  await c.stop();
});

test('the desktop does not treat an unrecognized ACP stop reason as success',options,async t=>{
  const f=nativeFixture(t);
  f.touch('bad-stop');
  const gateway=f.launch([desktop.replace('bridge-codex','bridge-gemini')]);
  await gateway.call('initialize',{protocolVersion:1});
  const {sessionId}=await gateway.call('session/new',{cwd:f.workspace,mcpServers:[]});
  await assert.rejects(gateway.call('session/prompt',{sessionId,prompt:[{type:'text',text:'fixture'}]}),rejected('unknown'));
  assert.notEqual(await gateway.exit,0);
  const lookup=f.start(['--enable','gemini']);
  const {sessions}=await lookup.call('session/list',{source:'gemini'});
  assert.equal(sessions.length,1);
  assert.equal(sessions[0].state,'unknown');
  assert.equal(sessions[0].occupied,false);
  await lookup.stop();
});
test('desktop plugin and standalone client cannot concurrently attach to the same original session',options,async t=>{
  const f=nativeFixture(t),c=f.start();
  const {key}=await c.call('session/create',{source,requestId:'one'});
  const createGateway=()=>f.launch([desktop]);
  const a=createGateway();
  await a.call('initialize',{protocolVersion:1});
  const args={sessionId:'thread-001',cwd:f.workspace,mcpServers:[]};
  await assert.rejects(a.call('session/resume',args),rejected('occupied'));
  assert.deepEqual(f.read('calls'),['thread/start']);
  await c.call('session/close',{key});
  assert.equal((await a.call('session/resume',args)).sessionId,args.sessionId);
  await assert.rejects(c.call('session/resume',{source,requestId:'again',key}),rejected('occupied'));
  assert.equal((await c.call('runtime/status')).projectBusy,true);
  assert.equal((await a.call('session/prompt',{sessionId:args.sessionId,prompt:[{type:'text',text:'qa'}]})).stopReason,'end_turn');
  await a.stop();
  assert.equal((await c.call('session/resume',{source,requestId:'again',key})).key,key);
  assert.deepEqual(f.read('calls'),['thread/start','thread/resume','turn/start readOnly local','thread/resume']);
  await c.stop();
});
test('a utility process with a live parent port flushes the pending error and exits on a native crash',options,async t=>{
  const f=nativeFixture(t);
  const a=f.launch(['-e','setInterval(()=>{},1000);require(process.argv[1])',desktop]);
  await a.call('initialize',{protocolVersion:1});
  const sessionId='thread-001';
  await a.call('session/resume',{sessionId,cwd:f.workspace,mcpServers:[]});
  await assert.rejects(a.call('session/prompt',{sessionId,prompt:[{type:'text',text:'crash'}]}),rejected('unknown'));
  await a.exit;
  const c=f.start();
  const result=await c.call('session/list',{source});
  assert.equal(result.sessions[0].state,'unknown');
  assert.equal(result.sessions[0].occupied,false);
  assert.equal(a.stderr().includes('RAW_VENDOR_ERROR'),false);
  assert.deepEqual(f.read('calls'),['thread/resume','turn/start readOnly local']);
  await c.stop();
});

test('rejected desktop resume leaves no provisional session',options,async t=>{
  const f=nativeFixture(t),c=f.start();
  f.touch('mismatch');
  const a=f.launch([desktop]);
  await a.call('initialize',{protocolVersion:1});
  await assert.rejects(a.call('session/resume',{sessionId:'thread-001',cwd:f.workspace}));
  await a.stop();
  assert.deepEqual((await c.call('session/list',{source})).sessions,[]);
  assert.equal((await c.call('runtime/status')).projectBusy,false);
  await c.stop();
});

async function readEndpoint(service){
  const [chunk]=await Promise.race([
    once(service.stdout,'data'),
    once(service.stdout,'end').then(()=>{throw Error('Service closed before publishing its endpoint');}),
  ]);
  const info=JSON.parse(String(chunk));
  assert.match(info.endpoint,/^[0-9a-f]{24}$/);
  return info;
}

test('a long multibyte home keeps the socket in private storage and the agent in its workspace',options,async t=>{
  const f=nativeFixture(t);
  const home=path.join(f.home,'长目录 with spaces '.repeat(6).trim());
  fs.mkdirSync(home,{mode:0o700});
  const env={HOME:home,USERPROFILE:home};
  const daemon=f.child([runtime,'serve','--workspace',f.workspace,'--enable',source],env);
  const {endpoint}=await readEndpoint(daemon);
  const socket=path.join(home,'.crush-runtime','r-'+endpoint+'.sock');
  assert(Buffer.byteLength(socket)>=103);
  assert(fs.lstatSync(socket).isSocket());
  assert.equal(fs.lstatSync(path.dirname(socket)).mode&0o077,0);
  const wrong=f.launch([runtime,'attach',endpoint]);
  assert.notEqual(await wrong.exit,0);
  const attached=f.launch([runtime,'attach',endpoint],env);
  const view=await attached.call('runtime/plugins');
  assert(view.plugins.every(p=>!p.loaded));
  const {key}=await attached.call('session/create',{source,requestId:'long-home'});
  assert.equal((await attached.call('session/close',{key})).status,'closed');
  assert.equal(await attached.stop(),0);
  const done=once(daemon,'exit');
  daemon.kill('SIGTERM');
  assert.equal((await done)[0],0);
  assert(!fs.existsSync(socket));
});

test('a short attach pipe still receives the asynchronous result before EOF',options,async t=>{
  const f=nativeFixture(t);
  const daemon=f.child([runtime,'serve','--workspace',f.workspace,'--enable',source]);
  const {endpoint}=await readEndpoint(daemon);
  const a=f.launch([runtime,'attach',endpoint]);
  const response=a.call('session/create',{source,requestId:'pipe'});
  a.child.stdin.end();
  const {key}=await response;
  assert.equal(await a.exit,0);
  const b=f.launch([runtime,'attach',endpoint]);
  assert.equal((await b.call('session/close',{key})).status,'closed');
  await b.stop();
  const exit=once(daemon,'exit');daemon.kill('SIGTERM');await exit;
});

test('detaching rejects an outstanding approval and invalidates a prepared handoff',options,async t=>{
  const f=nativeFixture(t);
  const service=f.child([runtime,'serve','--workspace',f.workspace,'--enable',source,'--enable','claude','--allow-write']);
  const {endpoint}=await readEndpoint(service);
  const first=f.launch([runtime,'attach',endpoint]);
  const {key}=await first.call('session/create',{source,requestId:'sender'});
  const dest=await first.call('session/create',{source:'claude',requestId:'receiver'});
  const offer=await first.call('handoff/prepare',{from:key,to:dest.key,text:'explicit selection'});
  const input={source,key,requestId:'one',text:'permission',write:true};
  const pending=first.call('turn/send',input).catch(()=>null);
  const prompt=await until(()=>first.events.find(e=>e.params?.type==='approval')?.params);
  first.child.kill('SIGKILL');await first.exit;await pending;
  await until(()=>f.read('calls').includes('decline'));
  const second=f.launch([runtime,'attach',endpoint]);
  await assert.rejects(second.call('approval/decide',{key,turn:input.requestId,token:prompt.token,allow:true}),rejected('stale'));
  await assert.rejects(second.call('handoff/confirm',{requestId:'handoff',token:offer.token,hash:offer.hash,confirmed:true}),rejected('stale'));
  assert.equal((await second.call('runtime/events')).events.length,0);
  assert.equal((await second.call('runtime/status')).approvals,0);
  assert.deepEqual(f.read('claude-calls'),[]);
  assert.deepEqual(f.read('calls'),['thread/start','turn/start workspaceWrite local','decline']);
  await second.stop();
  const exit=once(service,'exit');service.kill('SIGTERM');await exit;
});

test('detached local daemon keeps the turn and supports readback from the owner-only socket',options,async t=>{
  const f=nativeFixture(t);
  const daemon=f.child([runtime,'serve','--workspace',f.workspace,'--enable',source]);
  const ready=await readEndpoint(daemon);
  const socket=path.join(f.state,'r-'+ready.endpoint+'.sock');
  assert.ok(fs.lstatSync(socket).isSocket());
  assert.equal(fs.statSync(f.state).mode&0o077,0);
  const c=f.launch([runtime,'attach',ready.endpoint]);
  const {key}=await c.call('session/create',{source,requestId:'new'});
  const input={source,key,text:'slow',requestId:'detach'};
  const task=c.call('turn/send',input).catch(()=>null);
  await until(()=>f.read('calls').length===2);
  const competing=f.launch([runtime,'attach',ready.endpoint]);
  assert.notEqual(await competing.exit,0);
  c.child.kill('SIGKILL');await c.exit;await task;
  const again=f.launch([runtime,'attach',ready.endpoint]);
  let result;
  for(let i=0;i<50;i++){
    result=await again.call('operation/get',{source,requestId:input.requestId});
    if(result.status!=='pending')break;
    await new Promise(resolve=>setTimeout(resolve,65));
  }
  assert.equal(result.status,'done');
  assert.equal((await again.call('turn/send',input)).duplicate,true);
  assert.equal((await again.call('runtime/events')).events[0].text,'ok local');
  assert.equal(f.read('calls').length,2);
  await again.call('session/close',{key});
  await again.stop();
  const exit=once(daemon,'exit');daemon.kill('SIGTERM');await exit;
  assert.equal(fs.existsSync(socket),false);
});
