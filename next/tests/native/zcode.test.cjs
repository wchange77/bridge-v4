'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const {nativeFixture,options,until}=require('./driver-fixtures.cjs');

function zcode(){
  const fs=require('node:fs'),path=require('node:path'),env=process.env;
  const home=path.resolve(path.dirname(process.argv[1]),'../..');
  const probe=env.HOME!==home;
  if(env.ZCODE_HOME!==path.join(env.ZCODE_DATA_BASE_DIR,'.zcode')||
     env.CODEX_HOME||env.CLAUDE_CONFIG_DIR||env.OPENAI_API_KEY||env.UNRELATED)process.exit(40);
  if(probe&&(env.ZCODE_DATA_BASE_DIR!==env.HOME||!env.HOME.includes('crush-zcode-probe-')))process.exit(42);
  const argv=process.argv.slice(2);
  const modern=fs.existsSync(path.join(home,'modern'));
  if(argv.length===1&&argv[0]==='--version'&&probe)return console.log(modern?'0.18.0':'0.16.15');
  if(argv.length!==1||argv[0]!=='app-server')process.exit(43);
  const send=row=>console.log(JSON.stringify(row));
  const flag=key=>fs.existsSync(path.join(home,key));
  const record=method=>fs.appendFileSync(path.join(home,'zcode-events'),method+'\n');
  const sessionId='sess_zcode_public',turnId='turn_local';
  let workspace,seq=0,revision=3,pending;
  const request=(method,params,done)=>{
    pending=done;
    send({method,id:'server-1',params});
  };
  const prefs=(scope,done)=>request('session/requestRuntimePreferences',{sessionId,scope,
    ...(flag('bad-workspace')?{workspace:{...workspace,remoteSessionId:'other'}}:{})},result=>{
    if(result?.nativeSearchEnhancementsEnabled!==false||result.toolSearchMode!=='off'||
      result.agentAlwaysBackgroundEnabled!==false||result.subagentRuntimeConfigEnabled!==false||
      result.appControlEnabled!==false||result.memoryEnabled!==false||result.askUserQuestionAutoResolutionEnabled!==false||
      result.additionalDirectories?.length!==0||Object.keys(result).length!==8)process.exit(71);
    record(scope);
    done();
  });
  const event=(type,payload,extra)=>({method:'session/event',params:{
    sessionId,turnId,seq:++seq,type,payload,...extra,
  }});
  function snapshot(){
    const mode=flag('bad-mode')?'yolo':modern||flag('no-plan')?'build':'plan';
    return {
      protocol:{name:'ZCode Protocol',version:1},
      session:{sessionId:flag('foreign')?'other':sessionId,workspace,mode,status:'idle',sessionKind:'interactive'},
      runtime:{stateRevision:revision,pendingRequestIds:[]},
      projection:{mode,status:'idle',pendingPermissions:[],activeToolCalls:[],backgroundJobs:flag('busy')?[{}]:[]},
      settings:{model:{current:{modelId:'public'}},mode:{current:mode},permission:{mode}},
      messages:[{body:'not for the caller'}],
    };
  }
  require('node:readline').createInterface({input:process.stdin}).on('line',line=>{
    const {id,method,params:p,jsonrpc,result}=JSON.parse(line);
    if(id==='server-1'&&pending){
      const cb=pending;pending=undefined;
      return cb(result);
    }
    const answer=result=>send({id,result});
    if(jsonrpc||!id)process.exit(44);
    if(method==='runtime/capabilities'){
      if(!probe)record('open');
      return answer({sessionLifecycleWorkspace:true,sessionWorkspaceRouting:true,independentPlanState:!flag('incompatible')});
    }
    if(probe)process.exit(45);
    record(method);
    if(['session/create','session/resume'].includes(method)){
      workspace=p.workspace;
      if(!path.isAbsolute(workspace.workspacePath)||workspace.workspacePath!==workspace.workspaceKey||
        p.toolAllowlist?.length!==1||!p.toolAllowlist[0].startsWith('crush-no-tools-')||
        p.dynamicWorkflowEnabled!==false||p.offPeakToolEnabled!==false||p.mcpServers?.length!==0||
        p.additionalDirectories?.length!==0||p.importedHistory||p.model)process.exit(46);
      if(method==='session/create'&&(p.mode!=='plan'||p.titleGenerationEnabled!==false))process.exit(47);
      if(method==='session/resume'&&p.sessionId!==sessionId)process.exit(48);
      if(modern){
        if(method==='session/create'&&(p.persistence!=='deferred'||p.sessionId!==(flag('same-draft')?sessionId:undefined)))process.exit(81);
        if(!flag('no-prefs'))return prefs('runtime-materialization',()=>answer(snapshot()));
      }
      return answer(snapshot());
    }
    if(p.sessionId!==sessionId)process.exit(49);
    if(method==='session/setMode'){
      if(!modern||p.mode!=='plan'||p.expectedRevision!==revision)process.exit(83);
      if(!flag('stale-revision'))revision++;
      return answer(snapshot());
    }
    if(method==='session/subscribe'){
      if(p.deliveryKind!=='desktop-continuous'||p.includeSnapshot!==false||p.afterSeq!==undefined)process.exit(50);
      return answer({sessionId,eventSeq:seq,events:[]});
    }
    if(method==='session/read'){
      if(p.contentProfile!=='index'||p.messageLimit!==1)process.exit(51);
      return answer(snapshot());
    }
    if(method==='session/send'){
      if(p.expectedRevision!==revision||p.queryId!==p.inputId||!p.inputId||typeof p.content!=='string')process.exit(52);
      const ack={id,result:{accepted:true,sessionId,stateRevision:++revision}};
      const start=event('turn.started',{inputId:p.inputId,queryId:p.queryId});
      const done=event('turn.completed',{response:'local response',toolCallCount:0});
      if(modern)return prefs('user-execution',()=>request('session/readReplyLanguage',{sessionId},result=>{
        if(result?.language!==null||Object.keys(result).length!==1)process.exit(82);
        record('empty-language');send(ack);send(start);send(done);
      }));
      if(p.content==='batch'){
        return process.stdout.write([start,done,ack].map(row=>JSON.stringify(row)).join('\n')+'\n');
      }
      send(ack);send(start);
      if(p.content==='wait')return;
      if(p.content==='lost')process.exit(77);
      if(p.content==='untrusted')return send({id:12,method:'interaction/requestCredentialCipher',params:{}});
      if(p.content==='wrong')done.params.turnId='foreign';
      if(p.content==='tool')done.params.payload.toolCallCount=1;
      return send(done);
    }
    if(method==='session/stop'){
      answer({});return send(event('turn.failed',{error:{code:'aborted'}}));
    }
    process.exit(53);
  });
}

const source='zcode';
const rejected=kind=>error=>error.kind===kind;
function prepare(t,vars={}){
  const f=nativeFixture(t);
  f.executable('zcode','('+zcode.toString()+')()');
  const client=f.start(['--enable',source],vars);
  const calls=()=>f.read('zcode-events');
  return {...f,client,calls};
}
test('ZCode probes an isolated profile and sends text only through its own app server',options,async t=>{
  const f=prepare(t),c=f.client;
  const info=await c.call('adapter/inspect',{source});
  assert.equal(info.transport,'app-server');
  assert.equal(info.auth,'unconfirmed');
  assert.equal(info.capabilities.resume,'session/resume');
  assert.equal(info.capabilities.workspaceWrite,false);
  assert.deepEqual(f.calls(),[]);
  const {key}=await c.call('session/create',{source,requestId:'create'});
  const p={key,source,text:'batch',requestId:'send'};
  assert.equal((await c.call('turn/send',p)).status,'done');
  assert.equal((await c.call('turn/send',p)).duplicate,true);
  await assert.rejects(c.call('turn/send',{...p,requestId:'write',write:true}),rejected('denied'));
  await c.call('session/close',{key});
  assert.equal((await c.call('session/resume',{key,source,requestId:'resume'})).key,key);
  assert.equal((await c.call('turn/send',{...p,text:'second',requestId:'next'})).status,'done');
  assert.deepEqual(c.events.map(e=>e.params.text),['local response','local response']);
  const task=c.call('turn/send',{...p,requestId:'active',text:'wait'});
  await until(()=>f.calls().filter(x=>x==='session/send').length===3);
  await c.call('turn/interrupt',{key,turn:'active'});
  assert.equal((await task).status,'cancelled');
  assert.equal(f.calls().filter(x=>x==='session/create').length,1);
  assert.equal(f.calls().filter(x=>x==='session/resume').length,1);
  assert.equal(f.calls().filter(x=>x==='session/stop').length,1);
  assert.equal(JSON.stringify(c.events).includes('not for the caller'),false);
  await c.stop();
});
test('ZCode rejects incompatible servers and elevated or occupied sessions without dispatch',options,async t=>{
  for(const [flag,reason]of [['incompatible','unavailable'],['bad-mode','denied'],['busy','occupied']]){
    const f=prepare(t),c=f.client;
    f.touch(flag);
    await assert.rejects(c.call('session/create',{source,requestId:'start'}),rejected(reason));
    assert.equal(f.calls().includes('session/send'),false);
    assert.deepEqual(f.read('calls'),[]);
    await c.stop();
  }
});
test('ZCode binds both profile variables and cannot resume a foreign response',options,async t=>{
  const f=prepare(t),c=f.client;
  const {key}=await c.call('session/create',{source,requestId:'first'});
  await c.call('session/close',{key});
  f.touch('foreign');
  await assert.rejects(c.call('session/resume',{source,key,requestId:'wrong'}),rejected('mismatch'));
  await c.stop();
  const base=path.join(f.home,'custom'),dir=path.join(base,'.zcode');
  fs.mkdirSync(dir,{recursive:true});
  const other=f.start(['--enable',source],{ZCODE_HOME:dir,ZCODE_DATA_BASE_DIR:base});
  assert.deepEqual((await other.call('session/list',{source})).sessions,[]);
  await other.stop();
  const conflict=f.start(['--enable',source],{ZCODE_HOME:dir,ZCODE_DATA_BASE_DIR:f.home});
  await assert.rejects(conflict.call('session/create',{source,requestId:'bad'}),rejected('mismatch'));
  await conflict.stop();
});
test('0.18.0 keeps an unsent draft ID across restart and resumes a dispatched session without re-creating it',options,async t=>{
  const f=prepare(t),c=f.client;
  f.touch('modern');
  const {key}=await c.call('session/create',{source,requestId:'first'});
  assert.equal((await c.call('session/list',{source})).sessions[0].firstMessagePending,true);
  await c.stop();
  f.touch('same-draft');
  const again=f.start(['--enable',source]);
  assert.equal((await again.call('session/resume',{source,key,requestId:'reopen'})).key,key);
  assert.equal((await again.call('turn/send',{source,key,text:'send',requestId:'init'})).status,'done');
  assert.equal((await again.call('session/list',{source})).sessions[0].firstMessagePending,undefined);
  assert.equal((await again.call('turn/send',{source,key,text:'again',requestId:'second'})).status,'done');
  await again.call('session/close',{key});
  assert.equal((await again.call('session/resume',{source,key,requestId:'resume'})).key,key);
  const count=method=>f.calls().filter(m=>m===method).length;
  assert.equal(count('session/create'),2);
  assert.equal(count('session/resume'),1);
  assert.equal(count('runtime-materialization'),3);
  assert.equal(count('session/setMode'),3);
  assert.equal(count('user-execution'),2);
  assert.equal(count('empty-language'),2);
  assert.equal(count('session/send'),2);
  await again.stop();
});
test('normalized permission mode requires an exact version, static host preferences and fresh plan revision',options,async t=>{
  for(const flag of ['no-plan','no-prefs','bad-workspace','stale-revision']){
    const f=prepare(t),c=f.client;
    if(flag!=='no-plan')f.touch('modern');
    f.touch(flag);
    await assert.rejects(c.call('session/create',{source,requestId:'first'}),e=>['denied','unknown'].includes(e.kind));
    assert.equal(f.calls().includes('session/send'),false);
    assert.equal(f.calls().includes('session/subscribe'),false);
    await c.stop();
  }
});
for(const text of ['lost','wrong','tool','untrusted'])test('ZCode never treats an ACK alone as completion on '+text,options,async t=>{
  const f=prepare(t),c=f.client;
  const {key}=await c.call('session/create',{source,requestId:'start'});
  const p={source,key,text,requestId:'unknown'};
  await assert.rejects(c.call('turn/send',p),rejected('unknown'));
  assert.equal((await c.call('turn/send',p)).duplicate,true);
  assert.equal(f.calls().filter(x=>x==='session/send').length,1);
  assert.equal((await c.call('session/list',{source})).sessions[0].state,'unknown');
  assert.deepEqual(f.read('calls'),[]);
  await c.stop();
});
