'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const path=require('node:path');
const fs=require('node:fs');
const {fleet,nonce,sha,route,worker,manual,until,calls,turns,write,flags,daemon,invoke,bind}=require('./vessel-fixture.cjs');
const options={timeout:45000};
const {from,to}=route;
const pulse={op:'pulse',worker,ready:true};

test('desktop heartbeat checks the same device across readback, restart and revocation',options,async t=>{
  const f=await fleet(t);
  function beat(peer){
    const p=peer.run(`
      const {desktopPresence}=require('/bundle/plugins/vessel/bridge-vessel/node/vessel.cjs');
      const assert=require('node:assert/strict');
      let view;
      desktopPresence(()=>true,reader=>{view=reader;}).then(async value=>{
        if(value.verified){
          assert.equal(view.current(),true);
          const rows=await view.read(()=>true);
          assert.equal(rows.length,value.peers);
          assert.equal(rows.filter(r=>r.current).length,1);
          for(const row of rows)assert.deepEqual(Object.keys(row).sort(),['age','current','name']);
          await assert.rejects(view.read(()=>false),/inactive/);
        }else assert.equal(view,undefined);
        console.log(JSON.stringify(value));
      });
    `);
    assert.equal(p.status,0);
    return JSON.parse(p.stdout);
  }
  const first=beat(f.sender);
  assert.match(first.version,/^\d+\.\d+\.\d+$/);
  const version=first.version;
  assert.deepEqual(first,{status:'online',verified:true,version,peers:1,count:1});
  assert.deepEqual(beat(f.receiver),{...first,peers:2});
  assert.deepEqual(beat(f.sender),{...first,peers:2});
  await f.stop();
  assert.deepEqual(beat(f.sender),{status:'connection',verified:false});
  await f.start();
  assert.deepEqual(beat(f.sender),first);
  delete f.links.tokens[sha(f.credentials[from])];
  write(f.sessions,f.links);
  assert.deepEqual(beat(f.sender),{status:'denied',verified:false});
  assert.equal(beat(f.receiver).verified,true);
  assert.equal(turns(f.receiver),0);
  assert.equal(turns(f.sender),0);
  t.diagnostic('verified isolated vessel '+version);
});

test('two isolated devices deliver one task exactly once through the native runtime',options,async t=>{
  const f=await fleet(t);
  const offline=invoke(f.sender,['list']);
  assert.equal(offline.routes?.[0]?.online,false,JSON.stringify(offline));
  const service=daemon(f);
  await service.online();
  const {offer}=invoke(f.sender,['list']).routes[0];
  const {id}=invoke(f.sender,['new-id']);
  const submit=['submit',...flags(route),'--offer',offer,'--confirm','--id',id];
  const result=invoke(f.sender,submit,'synthetic task');
  assert.equal(result.receipt?.status,'queued',JSON.stringify(result));
  const again=invoke(f.sender,submit,'synthetic task');
  assert.equal(again.duplicate,true);
  assert.equal(invoke(f.sender,submit,'changed task').error,'denied');
  await until(()=>service.find('receipt'),'finish');
  const receipt=invoke(f.sender,['get',...flags(route),'--id',id]);
  assert.equal(receipt.status,'done',JSON.stringify(service.events));
  assert.equal(receipt.id,id);
  assert.equal(turns(f.receiver),1);
  assert(calls(f.receiver).includes('turn/start readOnly local'));
  assert.equal(invoke(f.sender,['recent',...flags(route)]).runs.length,1);
  await service.stop();
  assert.equal(invoke(f.sender,['list']).routes[0].online,false);
  assert.equal(invoke(f.sender,submit,'synthetic task').receipt.status,'done');
  assert.equal(turns(f.receiver),1);
  assert.doesNotMatch(JSON.stringify(service.events),/synthetic|thread-|crush1|ok local|fixture-do-not-expose/);
});

test('a real vessel restart during a turn leaves the local process running and recovers the receipt',options,async t=>{
  const f=await fleet(t);
  const service=daemon(f);
  await service.online();
  const {offer}=(await f.ok(from,{op:'list'})).routes[0];
  const id=nonce(),request={op:'submit',id,offer,text:'hold'};
  await f.ok(from,request);
  await until(()=>turns(f.receiver)===1,'first dispatch');
  assert.equal((await f.ok(from,{op:'get',id})).status,'running');
  await f.stop('SIGKILL');
  assert.equal(invoke(f.sender,['get',...flags(route),'--id',id]).error,'connection');
  const local=['local','--source','codex','--workspace',f.receiver.workspace,'--id',id,'--public'];
  const running=invoke(f.receiver,local);
  assert.equal(running.creation,'done');
  assert.equal(running.turn,'pending');
  assert.match(running.key,/^crush1/);
  fs.writeFileSync(path.join(f.receiver.home,'release'),'done');
  await until(()=>service.find('reconcile'),'lost response');
  const checked=invoke(f.receiver,local);
  assert.deepEqual(checked,{id,source:'codex',key:running.key,creation:'done',turn:'done'});
  assert.deepEqual(invoke(f.receiver,local.map(arg=>arg==='codex'?'claude':arg)),{error:'missing'});
  const second=path.join(f.receiver.home,'other');
  fs.mkdirSync(second);
  assert.deepEqual(invoke(f.receiver,local.map(arg=>arg===f.receiver.workspace?second:arg)),{error:'missing'});
  assert.deepEqual(invoke(f.receiver,local.slice(0,-1)),{error:'invalid'});
  assert.equal(turns(f.receiver),1);
  assert.equal(service.p.exitCode,null);
  const {DatabaseSync}=require('node:sqlite');
  const journal=new DatabaseSync(path.join(f.receiver.state,'sessions-v1.sqlite'),{readOnly:true});
  try{
    const sent=journal.prepare("SELECT status FROM operations WHERE kind='send'").all();
    assert.equal(sent.length,1);
    assert.equal(sent[0].status,'done');
  }finally{journal.close();}
  await f.start();
  assert.equal((await f.ok(from,request)).duplicate,true);
  await until(()=>service.find('receipt'),'reconciled',21000);
  assert.equal((await f.ok(from,{op:'get',id})).status,'done');
  assert.equal(turns(f.receiver),1);
  await service.stop();
});

test('identity, policy, grant, public repository and active links are independent checks',options,async t=>{
  const f=await fleet(t);
  const id=nonce(),{offer}=await f.ok(to,pulse);
  const task={op:'submit',id,text:'public',offer};
  const denied=async(...args)=>assert.equal((await f.request(...args)).code,403);
  await denied('other',task);
  await denied(to,task);
  await denied(from,pulse);
  for(const patch of [{project:'unknown'},{repo:'unknown'},{from:'third'},{to:'third'},{source:'claude'}])
    await denied(from,task,{...route,...patch});
  for(const headers of [{'X-Bridge':'0'},{Origin:'http://127.0.0.1'},{Cookie:'browser=1'},
    {'Content-Type':'text/plain'},{'Sec-Fetch-Site':'same-origin'}])
    await denied(from,task,route,headers);
  await denied(from,task,route,{},'?x=1');
  await denied('missing',task);
  assert.equal((await manual(f.port,'bvl_'+'x'.repeat(43),{op:'run',route,action:task})).code,401);
  assert.equal((await f.request(from,{...task,cwd:'/tmp'})).code,400);
  assert.equal((await f.request(from,{...task,text:'a'.repeat(33000)})).code,400);
  assert.equal((await f.request(from,{...task,text:'\u202Eprompt'})).code,403);
  for(const patch of [{private:true},{public:false},{public_engineering:false},{visibility:'internal'},{repo:'changed'}]){
    const current=structuredClone(f.registry);
    Object.assign(current.projects.demo,patch);
    write(f.members,current);
    await denied(from,task);
    assert.equal((await f.ok(from,{op:'list'})).routes.length,0);
  }
  for(const patch of [{role:'guest'},{status:'disabled'}]){
    const current=structuredClone(f.registry);
    Object.assign(current.members.alice,patch);
    write(f.members,current);
    assert.equal((await f.request(from,task)).code,patch.status?401:403);
  }
  for(const level of ['ro',null]){
    const current=structuredClone(f.registry);
    current.grants.alice.demo=level;
    write(f.members,current);
    await denied(from,task);
  }
  write(f.members,f.registry);
  await f.ok(from,task);
  for(const device of [from,to]){
    const other=device===to?from:to;
    const links=structuredClone(f.links);
    const key=sha(f.credentials[device]);
    links.tokens[key].exp=1;
    write(f.sessions,links);
    assert.equal((await f.request(device,{op:'get',id})).code,401);
    await denied(other,{op:'get',id});
    delete links.tokens[key];
    write(f.sessions,links);
    await denied(other,{op:'get',id});
    write(f.sessions,f.links);
  }
  f.enroll(from,'alice','duplicate');
  await denied(from,{op:'get',id});
  await denied(to,{op:'claim',id,worker});
  delete f.links.tokens[sha(f.credentials[from])];
  write(f.sessions,f.links);
  assert.equal((await f.ok(to,pulse)).next,null);
  await denied('duplicate',{op:'get',id});
  await denied(to,{op:'claim',id,worker});
});

test('revocation after claim blocks native dispatch and regrant never resurrects old queued jobs',options,async t=>{
  const f=await fleet(t);
  const {offer}=await f.ok(to,pulse);
  const id=nonce(),queued=nonce();
  for(const key of [id,queued])await f.ok(from,{op:'submit',id:key,text:'public',offer});
  await f.ok(to,{op:'claim',id,worker});
  write(f.policy,{...f.permissions,routes:[]});
  for(const [device,action] of [[from,{op:'get',id}],[from,{op:'recent'}],[to,{op:'start',id,worker}],
    [to,pulse],[to,{op:'claim',id:queued,worker}],[from,{op:'submit',id:nonce(),text:'public',offer}]]){
    assert.equal((await f.request(device,action)).code,403,action.op);
  }
  write(f.policy,{...f.permissions,generation:2});
  const next=await f.ok(to,pulse);
  assert.notEqual(next.offer,offer);
  assert.equal(next.next,null);
  assert.equal((await f.request(to,{op:'start',id,worker})).code,403);
  assert.equal((await f.request(to,{op:'claim',id:queued,worker})).code,403);
  assert.equal((await f.request(from,{op:'get',id})).code,403);
  assert.equal(turns(f.receiver),0);
});

test('concurrent submission, claim and start have one winner even across restart',options,async t=>{
  const f=await fleet(t);
  const id=nonce(),{offer}=await f.ok(to,pulse);
  const request={op:'submit',text:'public',id,offer};
  const many=(device,action)=>Promise.all(Array.from({length:16},()=>f.request(device,action)));
  const sent=await many(from,request);
  assert.equal(sent.filter(r=>r.code===200&&!r.body.duplicate).length,1);
  assert.equal(sent.filter(r=>r.code===200&&r.body.duplicate).length,15);
  await f.stop();await f.start();
  assert.equal((await f.ok(from,{op:'list'})).routes[0].online,false);
  assert.equal((await f.ok(from,request)).duplicate,true);
  assert.equal((await f.request(to,{op:'claim',id,worker})).code,403);
  assert.equal((await f.ok(to,pulse)).next.id,id);
  for(const op of ['claim','start']){
    const results=await many(to,{op,id,worker});
    assert.equal(results.filter(r=>r.code===200).length,1);
    assert.equal(results.filter(r=>r.code===403).length,15);
  }
  await f.ok(to,{op:'finish',id,worker,status:'unknown'});
  assert.equal((await f.ok(from,request)).receipt.status,'unknown');
  assert.equal((await f.ok(to,pulse)).next,null);
});

test('Claude CLI receives only the selected public text and has no implicit tools',options,async t=>{
  const r={...route,source:'claude'};
  const f=await fleet(t,[r]);
  const service=daemon(f,r);
  await service.online();
  const {offer}=(await f.ok(from,{op:'list'})).routes[0];
  const id=nonce(),text='synthetic task';
  await f.ok(from,{op:'submit',text,id,offer});
  await until(()=>service.find('receipt'),'Claude done');
  assert.equal((await f.ok(from,{op:'get',id})).status,'done');
  const records=fs.readFileSync(path.join(f.receiver.home,'claude-calls'),'utf8').trim().split('\n');
  assert.equal(records.length,1);
  assert.match(records[0],/^--session-id [\da-f-]+ 14$/);
  assert.doesNotMatch(JSON.stringify(service.events),/claude success|synthetic/);
  await service.stop();
});

const {controlled}=require('./vessel-fixture.cjs');
for(const [mode,expected,count] of [
  ['drop-claim','unknown',0],['drop-start','rejected',0],['drop-finish','done',1],['native-crash','unknown',1],
]){
  test(mode+' never repeats an ambiguous turn',options,async t=>{
    const f=await fleet(t);
    const service=controlled(f,mode);
    assert.equal((await service.step()).ready,true);
    const {offer}=(await f.ok(from,{op:'list'})).routes[0];
    const id=nonce(),request={op:'submit',id,offer,text:mode==='native-crash'?'crash':'synthetic'};
    await f.ok(from,request);
    await service.step();
    if(mode.startsWith('drop-'))assert(service.find('dropped'));
    for(let n=0;n<2;n++)await service.step();
    const result=await f.ok(from,request);
    assert.equal(result.duplicate,true);
    assert.equal(result.receipt.status,expected);
    assert.equal(turns(f.receiver),count);
    await service.stop();
    assert.equal((await f.ok(from,{op:'get',id})).status,expected);
  });
}

test('offline completion followed by lost recovery acknowledgement is settled by the original id',options,async t=>{
  const f=await fleet(t);
  const service=controlled(f,'interrupted-finish');
  assert.equal((await service.step()).ready,true);
  const {offer}=(await f.ok(from,{op:'list'})).routes[0];
  const id=nonce(),task={op:'submit',id,offer,text:'synthetic'};
  await f.ok(from,task);
  await service.step();
  assert(service.find('isolated'));
  assert.equal(turns(f.receiver),1);
  assert.equal((await f.ok(from,{op:'get',id})).status,'running');
  await service.step();
  assert(service.find('unconfirmed'));
  assert.equal(service.events.filter(e=>e.event==='reconcile'&&e.id===id).length,2);
  assert.equal(service.find('receipt'),undefined);
  const receipt=await f.ok(from,{op:'get',id});
  assert.equal(receipt.status,'done');
  assert.equal(receipt.id,id);
  const duplicate=await f.ok(from,task);
  assert.equal(duplicate.duplicate,true);
  assert.equal(duplicate.receipt.status,'done');
  for(let n=0;n<2;n++)assert.equal((await service.step()).ready,true);
  assert.equal(service.find('unexpected-finish'),undefined);
  await service.stop();
  const replacement=controlled(f);
  assert.equal((await replacement.step()).ready,true);
  await replacement.stop();
  assert.equal((await f.ok(from,{op:'get',id})).status,'done');
  assert.equal(calls(f.receiver).filter(s=>s==='thread/start').length,1);
  assert.equal(turns(f.receiver),1);
});

test('operator revocation at the last client barrier prevents a prepared turn reaching the native program',options,async t=>{
  const f=await fleet(t);
  const service=controlled(f,'wait-start');
  await service.step();
  const {offer}=(await f.ok(from,{op:'list'})).routes[0];
  const id=nonce(),task={op:'submit',id,offer,text:'public'};
  await f.ok(from,task);
  await f.ok(from,{...task,id:nonce()});
  const pending=service.step();
  await until(()=>service.find('waiting'),'before dispatch');
  assert.equal((await f.ok(from,{op:'get',id})).status,'preparing');
  assert(calls(f.receiver).includes('thread/start'));
  write(f.policy,{...f.permissions,routes:[]});
  fs.writeFileSync(path.join(f.receiver.home,'proceed'),'go');
  await pending;
  assert.equal((await f.request(from,{op:'get',id})).code,403);
  assert.equal((await f.request(from,task)).code,403);
  assert.equal((await service.step()).error,'failed');
  assert.equal(turns(f.receiver),0);
  await service.stop();
  const again=controlled(f);
  write(f.policy,{...f.permissions,generation:2});
  await again.step();
  assert.equal(turns(f.receiver),0);
  await again.stop();
});

test('logout allows receipt reconciliation only and never advertises an executor',options,async t=>{
  const f=await fleet(t);
  const {offer}=await f.ok(to,pulse);
  const id=nonce();
  await f.ok(from,{op:'submit',id,offer,text:'public'});
  await f.stop();await f.start();
  fs.writeFileSync(path.join(f.receiver.home,'logout'),'1');
  const service=controlled(f);
  assert.equal((await service.step()).ready,false);
  assert.equal((await f.ok(from,{op:'list'})).routes[0].online,false);
  assert.equal((await f.request(from,{op:'submit',id:nonce(),offer,text:'public'})).code,403);
  assert.equal(turns(f.receiver),0);
  await service.stop();
});

test('worker replacement after native termination uses the durable journal and never creates another thread',options,async t=>{
  const f=await fleet(t);
  const first=controlled(f,'drop-finish');
  await first.step();
  const {offer}=(await f.ok(from,{op:'list'})).routes[0];
  const id=nonce();
  await f.ok(from,{op:'submit',id,offer,text:'crash'});
  await first.step();
  assert(first.find('dropped'));
  await first.stop();
  const later=controlled(f);
  await later.step();
  assert.equal((await f.ok(from,{op:'get',id})).status,'unknown');
  assert.equal(turns(f.receiver),1);
  assert.equal(calls(f.receiver).filter(s=>s==='thread/start').length,1);
  await later.stop();
});

test('the explicit public flag cannot promote a profile, private marker or system directory',options,async t=>{
  const f=await fleet(t);
  const peer=f.receiver;
  const profile=path.join(peer.home,'custom-profile');
  const project=path.join(profile,'sub');
  const nested=path.join(peer.workspace,'login');
  const hidden=path.join(peer.home,'.local','share','work.bridge.desktop');
  fs.mkdirSync(project,{recursive:true});
  fs.mkdirSync(nested);
  for(const [root,config] of [[profile,profile],[project,profile],[peer.workspace,nested],[hidden,profile],
      [peer.home,profile],[path.dirname(peer.home),profile]]){
    const result=peer.run(`
      const {Receiver}=require('/bundle/services/vessel/worker.cjs');
      const {catalog,driver}=require('/bundle/adapters/index.cjs');
      const assert=require('node:assert/strict');
      const settings={catalog,driver,post:()=>{throw Error('unexpected network')},publicOnly:true,
        route:JSON.parse(process.argv[1]),root:process.argv[2]};
      assert.throws(()=>new Receiver(settings),e=>e.kind==='private'||e.kind==='denied');
    `,[JSON.stringify(route),root],{CODEX_HOME:config});
    assert.equal(result.status,0);
  }
  const alias=path.join(peer.home,'public-alias');
  fs.symlinkSync(profile,alias,'dir');
  fs.writeFileSync(path.join(profile,'.crush-private'),'local');
  const args=['work',...flags(route),'--workspace',alias,'--public'];
  assert.deepEqual(invoke(peer,args),{error:'private'});
  assert.equal((await f.ok(from,{op:'list'})).routes[0].online,false);
  assert.deepEqual(calls(peer),[]);
});

test('local review is visible on the execution device and never promotes uncertainty to a remote success',options,async t=>{
  const f=await fleet(t);
  const service=controlled(f);
  await service.step();
  const {offer}=(await f.ok(from,{op:'list'})).routes[0];
  const id=nonce();
  const action={op:'submit',id,offer,text:'crash'};
  await f.ok(from,action);
  await service.step();
  await service.stop();
  const args=['local','--id',id,'--source','codex','--workspace',f.receiver.workspace,'--public'];
  const before=invoke(f.receiver,args);
  assert.equal(before.turn,'unknown');
  const review=f.receiver.run(`
    const {Runtime}=require('/bundle/services/local-runtime/runtime.cjs');
    const {catalog,driver}=require('/bundle/adapters/index.cjs');
    const runtime=new Runtime({root:process.cwd(),allow:['codex'],catalog,driver,notify:()=>false});
    const call=(op,params)=>runtime.dispatch(op,{source:'codex',...params},{origin:'local',authorized:true});
    (async()=>{
      const {sessions}=await call('session/list',{});
      const {key,updated}=sessions.find(s=>s.key===process.argv[1]);
      await call('session/review',{key,updated,confirmed:true});
    })().finally(()=>runtime.shutdown());
  `,[before.key]);
  assert.equal(review.status,0);
  assert.deepEqual(invoke(f.receiver,args),{...before,turn:'reviewed'});
  const remote=await f.ok(from,action);
  assert.equal(remote.duplicate,true);
  assert.equal(remote.receipt.status,'unknown');
  assert.equal(turns(f.receiver),1);
});

test('a private marker installed while a task is still queued prevents pickup',options,async t=>{
  const f=await fleet(t);
  const service=controlled(f);
  await service.step();
  const {offer}=(await f.ok(from,{op:'list'})).routes[0];
  const id=nonce();
  await f.ok(from,{op:'submit',id,offer,text:'public'});
  fs.writeFileSync(path.join(f.receiver.workspace,'.crush-private'),'local',{flag:'wx'});
  assert.equal((await service.step()).error,'private');
  assert.equal((await f.ok(from,{op:'get',id})).status,'queued');
  await service.stop();
  assert.equal((await f.ok(from,{op:'get',id})).status,'cancelled');
  assert.equal(turns(f.receiver),0);
});
