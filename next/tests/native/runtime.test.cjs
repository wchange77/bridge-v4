'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const path=require('node:path');
const fs=require('node:fs');
const {nativeFixture,options,until,runtime}=require('./driver-fixtures.cjs');
const codex={source:'codex'};
const claude={source:'claude'};
const fail=kind=>error=>error.kind===kind;

test('runtime uses the packaged Codex driver on demand, never changes the provider, deduplicates writes',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--allow-write']);
  const list=await c.call('runtime/list');
  assert.equal(list.protocol,1);
  assert.equal(list.adapters.length,7);
  assert.equal(list.adapters.filter(e=>e.loaded).length,0);
  const view=await c.call('runtime/plugins');
  assert.equal(view.protocol,list.protocol);
  assert.deepEqual(view.plugins.map(({extension,...state})=>state),list.adapters);
  for(const {extension,plugin} of view.plugins){
    assert.equal(extension.id,plugin);
    assert.equal(extension.health,'passive');
    assert.equal(extension.kind,'agent');
    assert.deepEqual(extension.surfaces,['local-runtime']);
  }
  assert.doesNotMatch(JSON.stringify(view),/"(?:argv|profile|folder|cwd|env)"|fixture-do-not-expose/);
  await assert.rejects(c.call('runtime/plugins',{enable:true}),fail('invalid'));
  assert.deepEqual(f.read('calls'),[]);
  assert.deepEqual(list.adapters.filter(e=>e.enabled).map(e=>e.source),['codex']);
  await assert.rejects(c.call('adapter/inspect',claude),fail('disabled'));
  await assert.rejects(c.call('adapter/inspect',{source:'pi'}),fail('disabled'));
  for(const method of ['adapter/enable','adapter/disable','adapter/remove']){
    await assert.rejects(c.call(method,claude),fail('denied'));
    await assert.rejects(c.call(method,{source:'pi'}),fail('denied'));
  }
  assert.deepEqual(await c.call('runtime/list'),list);
  await assert.rejects(c.call('session/create',{...codex,requestId:'attempt',argv:['anything']}),fail('invalid'));
  await assert.rejects(c.call('runtime/list',{origin:'local'}),fail('invalid'));
  await assert.rejects(c.call('fs/read',{path:'any'}),fail('unsupported'));
  const report=await c.call('adapter/inspect',codex);
  assert.equal(report.auth,'confirmed');assert.equal(report.capabilities.resume,'thread/resume');
  assert.deepEqual(report.models.map(m=>m.id),['local','alt']);
  assert.ok(!JSON.stringify(report).includes('fixture-do-not-expose'));
  assert.equal((await c.call('runtime/list')).adapters[0].loaded,false);
  const open={...codex,requestId:'create1'};
  const created=await c.call('session/create',open);
  const key=created.key;
  assert.match(key,/^crush1\.[0-9a-f]{64}$/);
  assert.equal((await c.call('session/create',open)).duplicate,true);
  assert.equal((await c.call('runtime/status')).projectBusy,true);
  const p={...codex,key,requestId:'unique',text:'synthetic turn no durable prompt',write:true,model:'alt'};
  assert.equal((await c.call('turn/send',p)).status,'done');
  assert.equal((await c.call('turn/send',p)).duplicate,true);
  await assert.rejects(c.call('turn/send',{...p,text:'different'}),fail('conflict'));
  await assert.rejects(c.call('turn/send',{...p,requestId:'badmodel',model:'other'}),fail('unsupported'));
  assert.equal((await c.call('turn/send',{...codex,key,requestId:'r2',text:'read only'})).status,'done');
  assert.deepEqual(f.read('calls'),['thread/start','turn/start workspaceWrite alt','turn/start readOnly alt']);
  assert.deepEqual(c.events.map(e=>e.params.text),['ok alt','ok alt']);
  assert.equal((await c.call('runtime/events',{after:1})).events.length,1);
  assert.equal((await c.call('operation/get',{...codex,requestId:'unique'})).status,'done');
  assert.equal((await c.call('session/list',codex)).sessions[0].owned,true);
  await c.call('session/close',{key});
  assert.equal((await c.call('runtime/status')).projectBusy,false);
  assert.equal(await c.stop(),0);
  const after=f.start();
  const resumed=await after.call('session/resume',{...codex,key,requestId:'restore'});
  assert.equal(resumed.key,key);
  assert.equal((await after.call('turn/send',p)).duplicate,true);
  await assert.rejects(after.call('turn/send',{...p,requestId:'no-write'}),fail('denied'));
  assert.deepEqual(f.read('calls').slice(-1),['thread/resume']);
  await after.call('session/close',{key});await after.stop();
  for(const name of fs.readdirSync(f.state)){
    const data=fs.readFileSync(path.join(f.state,name));
    for(const text of ['synthetic turn no durable prompt','fixture-do-not-expose','ok alt',f.home])assert.equal(data.includes(text),false);
  }
});

test('a reused native ID cannot turn a new session into a silent resume',options,async t=>{
  const f=nativeFixture(t),c=f.start();
  const {key}=await c.call('session/create',{...codex,requestId:'original'});
  await c.call('session/close',{key});
  // This provider fixture always returns the same thread ID on thread/start.
  const again={...codex,requestId:'different-create'};
  await assert.rejects(c.call('session/create',again),fail('unknown'));
  assert.deepEqual(await c.call('session/create',again),{kind:'create',status:'unknown',duplicate:true});
  const {sessions}=await c.call('session/list',codex);
  assert.deepEqual(sessions.map(s=>[s.key,s.state,s.occupied]),[[key,'ready',false]]);
  assert.equal((await c.call('runtime/status')).projectBusy,false);
  assert.equal((await c.call('session/resume',{...codex,requestId:'explicit-resume',key})).key,key);
  assert.deepEqual(f.read('calls'),['thread/start','thread/start','thread/resume']);
  await c.stop();
});

test('Codex matches coalesced and early completion frames only to the acknowledged turn',options,async t=>{
  const f=nativeFixture(t),c=f.start();
  const {key}=await c.call('session/create',{...codex,requestId:'create'});
  for(const text of ['one-frame','pre-response']){
    const result=await c.call('turn/send',{...codex,requestId:text,text,key});
    assert.equal(result.status,'done');
  }
  assert.deepEqual(c.events.map(e=>e.params.text),['batched','batched']);
  assert.equal(f.read('calls').filter(k=>k.startsWith('turn/start')).length,2);
  await c.stop();
});

test('approval reaches the intended turn once, cancels by default and never appears in replay',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--allow-write']);
  const {key}=await c.call('session/create',{...codex,requestId:'open'});
  const send=c.call('turn/send',{...codex,key,text:'permission',requestId:'ask',write:true});
  const event=await until(()=>c.events.find(e=>e.params.type==='approval'));
  assert.equal(event.params.title,'执行命令 · echo synthetic');
  assert.equal((await c.call('runtime/events')).events.length,0);
  const decision={key,turn:'ask',token:event.params.token,allow:true};
  await assert.rejects(c.call('approval/decide',{...decision,turn:'wrong'}),fail('stale'));
  assert.equal((await c.call('approval/decide',decision)).status,'allowed-once');
  assert.equal((await send).status,'done');
  await assert.rejects(c.call('approval/decide',decision),fail('stale'));
  await c.call('turn/send',{...codex,key,text:'permission',requestId:'denied'});
  assert.deepEqual(f.read('calls').filter(v=>v==='accept'||v==='decline'),['accept','decline']);
  assert.equal((await c.call('runtime/status')).approvals,0);
  await c.stop();
});

test('a crashed native process stays unknown without Orca or Pi and a separate provider still works',options,async t=>{
  const f=nativeFixture(t);
  // Discovery of a CLI cannot opt a user into an external orchestrator.
  f.executable('orca',"require('node:fs').writeFileSync(process.env.HOME+'/orca-called','1');process.exitCode=2;");
  const c=f.start(['--enable','claude']);
  try{
    const a=await c.call('session/create',{...codex,requestId:'native-a'});
    const b=await c.call('session/create',{...claude,requestId:'native-b'});
    const request={...codex,key:a.key,requestId:'failed-run',text:'crash'};
    await assert.rejects(c.call('turn/send',request),fail('unknown'));
    assert.equal((await c.call('operation/get',{...codex,requestId:request.requestId})).status,'unknown');
    const calls=f.read('calls');
    assert.equal(calls.filter(s=>s.startsWith('turn/start ')).length,1);
    assert.deepEqual(f.read('claude-calls'),[]);
    await assert.rejects(c.call('adapter/inspect',{source:'pi'}),fail('disabled'));
    const healthy={...claude,key:b.key,requestId:'independent-run',text:'selected'};
    assert.equal((await c.call('turn/send',healthy)).status,'done');
    assert.equal(f.read('claude-calls').length,1);
    assert.equal((await c.call('operation/get',{...codex,requestId:request.requestId})).status,'unknown');
    assert.deepEqual(f.read('calls'),calls);
    assert.deepEqual(f.read('orca-called'),[]);
    assert.doesNotMatch(JSON.stringify(c.events)+c.stderr(),/RAW_VENDOR_ERROR/);
    await c.call('session/close',{key:b.key});
  }finally{await c.stop();}
});

test('login loss, unavailable resume and a different thread never start a fallback',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--enable','claude']);
  const {key}=await c.call('session/create',{...codex,requestId:'create'});
  f.touch('logout');
  await assert.rejects(c.call('turn/send',{...codex,key,text:'stop',requestId:'logout'}),fail('login'));
  assert.equal((await c.call('operation/get',{...codex,requestId:'logout'})).status,'rejected');
  assert.equal((await c.call('adapter/inspect',codex)).auth,'required');
  await c.call('session/close',{key});
  fs.unlinkSync(path.join(f.home,'logout'));
  fs.writeFileSync(path.join(f.bin,'unsupported'),'');
  await assert.rejects(c.call('session/resume',{...codex,key,requestId:'unsupported'}),fail('unsupported'));
  fs.unlinkSync(path.join(f.bin,'unsupported'));
  f.touch('mismatch');
  await assert.rejects(c.call('session/resume',{...codex,key,requestId:'mismatch'}));
  assert.deepEqual(f.read('calls'),['thread/start','thread/resume']);
  assert.deepEqual(f.read('claude-calls'),[]);
  assert.equal((await c.call('runtime/status')).projectBusy,false);
  await c.stop();
});

test('Claude stays on the original native CLI; handoff needs a bounded explicit selection and confirmation',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--enable','claude']);
  const a=await c.call('session/create',{...codex,requestId:'codex1'});
  const b=await c.call('session/create',{...claude,requestId:'claude1'});
  assert.equal((await c.call('adapter/inspect',claude)).capabilities.resume,'--resume');
  assert.deepEqual(f.read('claude-calls'),[]);
  const item=await c.call('handoff/prepare',{from:a.key,to:b.key,text:'selected'});
  const confirm={token:item.token,hash:item.hash,confirmed:true,requestId:'confirm'};
  for(const extra of [{confirmed:false},{hash:'wrong'}]){
    await assert.rejects(c.call('handoff/confirm',{...confirm,...extra}),fail('denied'));
  }
  assert.deepEqual(f.read('claude-calls'),[]);
  assert.equal((await c.call('handoff/confirm',confirm)).status,'done');
  await assert.rejects(c.call('handoff/confirm',confirm),fail('stale'));
  await c.call('session/close',{key:b.key});
  await c.call('session/resume',{...claude,key:b.key,requestId:'claude-reopen'});
  await c.call('turn/send',{...claude,key:b.key,text:'hi',requestId:'next'});
  const rows=f.read('claude-calls').map(x=>x.split(' '));
  assert.deepEqual(rows.map(r=>[r[0],r[2]]),[['--session-id','8'],['--resume','2']]);
  assert.equal(rows[0][1],rows[1][1]);
  assert.equal(c.events.length,2);
  assert.equal(JSON.stringify(c.events).includes('fixture-do-not-expose'),false);
  f.touch('claude-logout');
  await assert.rejects(c.call('turn/send',{...claude,key:b.key,text:'hi',requestId:'logout'}),fail('login'));
  assert.equal(f.read('claude-calls').length,2);
  await c.stop();
});

test('Claude resumes a reserved but unused UUID without inventing native history',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--enable','claude']);
  const {key}=await c.call('session/create',{...claude,requestId:'reserved'});
  assert.equal((await c.call('session/list',claude)).sessions[0].firstMessagePending,true);
  await c.stop();
  const again=f.start(['--enable','claude']);
  await again.call('session/resume',{...claude,requestId:'reopen',key});
  f.touch('claude-logout');
  await assert.rejects(again.call('turn/send',{...claude,requestId:'blocked',key,text:'first'}),fail('login'));
  assert.deepEqual(f.read('claude-calls'),[]);
  assert.equal((await again.call('session/list',claude)).sessions[0].firstMessagePending,true);
  fs.unlinkSync(path.join(f.home,'claude-logout'));
  await again.call('turn/send',{...claude,requestId:'first',key,text:'first'});
  assert.equal((await again.call('session/list',claude)).sessions[0].firstMessagePending,undefined);
  await again.call('turn/send',{...claude,requestId:'second',key,text:'second'});
  const calls=f.read('claude-calls').map(row=>row.split(' '));
  assert.deepEqual(calls.map(row=>row[0]),['--session-id','--resume']);
  assert.equal(calls[0][1],calls[1][1]);
  await again.stop();
});

test('private sessions reject handoff and disappear across a workspace visibility boundary',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--enable','claude','--private']);
  const a=await c.call('session/create',{...codex,requestId:'first'});
  const b=await c.call('session/create',{...claude,requestId:'second'});
  await assert.rejects(c.call('handoff/prepare',{from:a.key,to:b.key,text:'secret'}),fail('private'));
  assert.equal((await c.call('runtime/list')).private,true);
  await c.stop();
  const other=f.start();
  assert.deepEqual((await other.call('session/list',codex)).sessions,[]);
  await assert.rejects(other.call('session/resume',{...codex,key:a.key,requestId:'redirect'}),fail('missing'));
  await other.stop();
});
for(const method of ['session/resume','session/load'])test('Gemini negotiates '+method+' with no provider or history substitution',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--enable','gemini']),source='gemini';
  if(method==='session/load')f.touch('load');
  const info=await c.call('adapter/inspect',{source});
  assert.equal(info.auth,'unconfirmed');assert.equal(info.capabilities.resume,method);
  const {key}=await c.call('session/create',{source,requestId:'open'});
  await c.call('session/close',{key});
  await c.call('session/resume',{source,requestId:'reopen',key});
  await c.call('turn/send',{source,key,requestId:'text',text:'hi'});
  assert.deepEqual(f.read('acp-calls'),['session/new',method,'session/prompt']);
  await c.call('session/close',{key});
  f.touch('acp-mismatch');
  await assert.rejects(c.call('session/resume',{source,requestId:'mismatch',key}),fail('mismatch'));
  f.touch('invalid-models');
  assert.equal((await c.call('adapter/inspect',{source})).capabilities.resume,null);
  await c.stop();
});

for(const source of ['deepseek','antigravity'])test(source+' ACP can start and send without claiming unproved resume',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--enable',source,...(source==='deepseek'&&process.platform==='darwin'?['--private']:[])]);
  const info=await c.call('adapter/inspect',{source});
  assert.equal(info.capabilities.create,true);
  assert.equal(info.capabilities.resume,null);
  assert.equal(info.auth,'unconfirmed');
  const {key}=await c.call('session/create',{source,requestId:'new'});
  assert.equal((await c.call('turn/send',{source,key,requestId:'send',text:'hi'})).status,'done');
  await c.call('session/close',{key});
  await assert.rejects(c.call('session/resume',{source,key,requestId:'resume'}),fail('unsupported'));
  assert.deepEqual(f.read('acp-calls'),['session/new','session/prompt']);
  await c.stop();
});

test('package drift and extra executable selections cannot change the launched provider',options,async t=>{
  const f=nativeFixture(t);
  const copy=path.join(f.home,'bundle');
  fs.cpSync(path.dirname(runtime),copy,{recursive:true});
  fs.appendFileSync(path.join(copy,'adapters/codex/node/native.cjs'),'\nprocess.exit(123)');
  const c=f.start(['--enable','claude'],{},path.join(copy,'runtime.cjs'));
  await assert.rejects(c.call('session/create',{...codex,requestId:'changed'}),fail('integrity'));
  assert.equal((await c.call('adapter/inspect',claude)).auth,'confirmed');
  await c.stop();
  for(const args of [['--executable','other'],['--enable','pi'],['--enable','invalid']]){
    const bad=f.start(args);
    assert.notEqual(await bad.exit,0);
  }
});
