'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const path=require('node:path');
const fs=require('node:fs');
const {setup,runner}=require('./message-fixture.cjs');
const {calls,turns,nonce,write,until,invoke}=require('./vessel-fixture.cjs');
const options={timeout:45000};
const query=id=>({op:'get',id});
const issue=kind=>err=>err.kind===kind||err.message===kind;

test('shared status checks one live room once and checks desktop, phone and IM grants separately',options,async t=>{
  let reads=0,paused=false;
  const entered=Promise.withResolvers(),resume=Promise.withResolvers();
  const f=await setup(t,{send:async(payload,post)=>{
    if(payload.action.op==='stream'){
      reads++;
      if(paused){entered.resolve();await resume.promise;}
    }
    return post(payload);
  }});
  const draft=await f.preview();
  await f.confirm(draft);
  const desktop=f.grant('desktop','view'),im=f.grant('feishu','read'),lost=f.grant('mobile','read');
  const replaced=f.grant('wechat','view');
  const state={op:'state'};
  let live=true;
  reads=0;paused=true;
  const calls=[f.call(state,desktop),f.call(state),f.call(state,im)];
  const denied=assert.rejects(f.call(state,lost),issue('denied'));
  const stale=assert.rejects(f.gateway.call(replaced,state,()=>live),issue('stale'));
  await entered.promise;
  await f.gateway.revoke(lost);
  live=false;
  resume.resolve();
  const [a,b,c]=await Promise.all(calls);
  await Promise.all([denied,stale]);
  assert.equal(reads,1);
  assert.deepEqual([a.role,b.role,c.role],['view','send','read']);
  assert.equal(new Set([a.version,b.version,c.version]).size,3);
  assert.equal(a.hold.id,draft.id);
  assert.equal(a.hold.text,undefined);
  assert.equal(a.hold.cancel,undefined);
  a.hold.status='damaged';
  assert.equal(b.hold.status,'queued');
  assert.equal(c.hold.status,'queued');
  await assert.rejects(f.call(state,lost),issue('denied'));
  await assert.rejects(f.gateway.call(desktop,state,async()=>false),issue('stale'));
  assert.equal(reads,1);
  await f.call(state);
  assert.equal(reads,2);
});

test('shared status never supplies a preview or confirmation and cannot outlive a write',options,async t=>{
  let reads=0,posts=0,cancels=0,pause;
  const f=await setup(t,{send:async(payload,post)=>{
    if(payload.action.op==='post')posts++;
    if(payload.action.op==='cancel')cancels++;
    if(payload.action.op==='stream'){
      reads++;
      const current=pause;pause=null;
      const data=await post(payload);
      if(current){current.start.resolve();await current.release.promise;}
      return data;
    }
    return post(payload);
  }});
  const state={op:'state'};
  async function delayed(mutate){
    const gate=pause={start:Promise.withResolvers(),release:Promise.withResolvers()};
    const late=f.call(state);
    await gate.start.promise;
    try{await mutate();}finally{gate.release.resolve();}
    await assert.rejects(late,issue('stale'));
  }
  let draft;
  reads=0;
  await delayed(async()=>{draft=await f.preview();await f.confirm(draft);});
  assert.equal(reads,3);
  assert.equal(posts,1);
  assert.equal((await f.call(state)).hold.id,draft.id);
  await delayed(()=>f.call({op:'cancel',id:draft.id}));
  assert.equal(cancels,1);
  assert.equal((await f.call(state)).hold,null);
  assert.equal(turns(f.receiver),0);
});

test('shared status does not share message bodies and rejects a stale sync after withdrawal',options,async t=>{
  let reads=0,bodies=0,wait=false;
  const saw=Promise.withResolvers(),release=Promise.withResolvers();
  const f=await setup(t,{send:async(payload,post)=>{
    if(payload.action.op==='stream')reads++;
    const data=await post(payload);
    if(payload.action.op==='sync'){
      bodies++;
      if(wait){saw.resolve();await release.promise;}
    }
    return data;
  }});
  const draft=await f.preview('synthetic sample');
  await f.confirm(draft);
  const watch=f.grant('desktop','view'),reader=f.grant('slack','read');
  const sync={op:'sync',after:0};
  reads=0;
  const [a,b,c]=await Promise.all([f.call(sync,watch),f.call(sync,reader),f.call({op:'state'})]);
  assert.equal(reads,1);
  assert.equal(bodies,2);
  assert.equal(a.items[0].text,undefined);
  assert.equal(b.items[0].text,'synthetic sample');
  assert.equal(c.hold.id,draft.id);
  wait=true;
  const late=f.call(sync,reader);
  await saw.promise;
  try{await f.call({op:'cancel',id:draft.id});}finally{release.resolve();}
  await assert.rejects(late,issue('stale'));
  assert.equal((await f.call(sync,reader)).state.hold,null);
});

test('shared status starts over on error, stays per service instance and fails closed on stop',options,async t=>{
  let reads=0,fail=false,wait=false;
  const saw=Promise.withResolvers(),release=Promise.withResolvers();
  const f=await setup(t,{skipWorker:true,send:async(payload,post)=>{
    if(payload.action.op==='stream'){
      reads++;
      if(fail)throw Error('connection');
      if(wait){saw.resolve();await release.promise;}
    }
    return post(payload);
  }});
  const other=await f.server(),lease=f.grant('desktop','view','second',other),state={op:'state'};
  reads=0;fail=true;
  await Promise.all([f.call(state),f.call(state)].map(x=>assert.rejects(x,issue('connection'))));
  assert.equal(reads,1);
  fail=false;wait=true;
  const a=assert.rejects(f.call(state),issue('disabled')),b=other.call(lease,state);
  await saw.promise;
  f.gateway.close();release.resolve();
  await a;
  assert.equal((await b).online,false);
  assert.equal(reads,3);
  await assert.rejects(f.call(state),issue('disabled'));
  assert.equal(reads,3);
});

for(const source of ['codex','claude'])test(source+' uses a single native session across phone, desktop and IM',options,async t=>{
  const f=await setup(t,{source});
  const state=await f.call({op:'state'});
  assert.equal(state.online,true);
  const first=await f.preview('first public question');
  assert.equal(first.state.previous,null);
  const sent=await Promise.all(Array.from({length:12},()=>f.confirm(first)));
  assert.equal(sent.filter(x=>!x.duplicate).length,1);
  assert(sent.every(x=>x.id===first.id&&x.status==='queued'));
  const before=await f.call({op:'sync',after:0});
  assert.equal(before.items.length,1);
  assert.equal(before.items[0].text,'first public question');
  assert.equal(before.items[0].via,'mobile');
  assert.equal(before.state.hold.status,'queued');
  await assert.rejects(f.preview(),issue('occupied'));
  await f.worker.step();
  const current=await f.call({op:'sync',after:before.after,version:before.state.version});
  assert.equal(current.items.length,1);
  assert.equal(current.items[0].status,'done');
  assert.match(current.items[0].answer,/^(ok |claude success)/);
  assert.equal(current.state.previous,first.id);
  const desktop=f.grant('desktop'),im=f.grant('feishu');
  const second=await f.preview('desktop continuation',nonce(),desktop);
  await f.confirm(second,desktop);
  await f.worker.step();
  assert.equal((await f.call(query(second.id))).status,'done');
  const third=await f.preview('IM continuation',nonce(),im);
  await f.confirm(third,im);
  await f.worker.step();
  const page=await f.call({op:'sync',after:current.after,version:current.state.version});
  assert.deepEqual(page.items.map(x=>[x.via,x.status]),[['desktop','done'],['feishu','done']]);
  assert.doesNotMatch(JSON.stringify(page),/crush1\.|thread-|other-not-visible|\.crush-runtime|\.codex|bvl_|sessionId|fixture-do-not-expose/);
  const local=id=>invoke(f.receiver,['local','--source',source,'--workspace',f.receiver.workspace,'--id',id,'--public']);
  const key=local(first.id).key;
  assert.match(key,/^crush1\./);
  for(const draft of [second,third])assert.equal(local(draft.id).key,key);
  if(source==='codex'){
    assert.equal(turns(f.receiver),3);
    assert.equal(calls(f.receiver).filter(x=>x==='thread/resume').length,2);
  }else{
    const args=fs.readFileSync(path.join(f.receiver.home,'claude-calls'),'utf8').trim().split('\n');
    assert.deepEqual(args.map(x=>x.split(' ')[0]),['--session-id','--resume','--resume']);
    assert.equal(new Set(args.map(x=>x.split(' ')[1])).size,1);
  }
});

test('view-only, read and send are separate. Tickets cannot be moved to another participant',options,async t=>{
  const f=await setup(t);
  const watch=f.grant('mobile','view','observer');
  const read=f.grant('telegram','read','reader');
  const other=f.grant('wechat','send','other');
  const d=await f.preview('synthetic demo');
  for(const lease of [watch,read]){
    await assert.rejects(f.preview('no',nonce(),lease),issue('denied'));
    await assert.rejects(f.confirm(d,lease),issue('denied'));
  }
  await assert.rejects(f.confirm(d,other),issue('stale'));
  await f.confirm(d);
  const own=d.state.version;
  await assert.rejects(f.call({...query(d.id),version:own},watch),issue('stale'));
  await assert.rejects(f.call({op:'sync',after:0,version:own},read),issue('stale'));
  assert.equal((await f.call({...query(d.id),version:own})).id,d.id);
  const hidden=await f.call(query(d.id),watch);
  assert.equal(hidden.id,d.id);assert(!Object.hasOwn(hidden,'text'));
  assert.equal((await f.call(query(d.id),read)).text,'synthetic demo');
  assert.equal((await f.call(query(d.id))).cancel,true);
  assert.equal((await f.call(query(d.id),other)).cancel,undefined);
  for(const actor of [watch,other])await assert.rejects(f.call({op:'cancel',id:d.id},actor),issue('denied'));
  assert.equal(await f.gateway.revoke(f.lease),'cancelled');
  await f.worker.step();
  assert.equal(turns(f.receiver),0);
  assert.equal((await f.call(query(d.id),read)).status,'cancelled');
  await assert.rejects(f.call(query(d.id)),issue('denied'));
});

test('a repeated confirmation cannot overtake an in-flight submission',options,async t=>{
  let unlock,entered;
  const paused=new Promise(resolve=>{unlock=resolve;});
  const ready=new Promise(resolve=>{entered=resolve;});
  let posts=0,earlyLookups=0,settled=false;
  const f=await setup(t,{send:async(payload,post)=>{
    if(payload.action.op==='post'){
      posts++;entered();await paused;
      const result=await post(payload);
      settled=true;
      return result;
    }
    if(payload.action.op==='letter'&&!settled)earlyLookups++;
    return post(payload);
  }});
  const draft=await f.preview('slow queue');
  const first=f.confirm(draft);
  await ready;
  const copies=Array.from({length:7},()=>f.confirm(draft));
  const requested=f.call({...query(draft.id),version:draft.state.version});
  await new Promise(resolve=>setTimeout(resolve,80));
  unlock();
  const responses=await Promise.all([first,...copies]);
  assert.equal((await requested).status,'queued');
  assert.equal(posts,1);
  assert.equal(earlyLookups,0);
  assert.equal(responses.filter(x=>!x.duplicate).length,1);
  assert(responses.every(x=>x.id===draft.id&&x.status==='queued'));
  await f.worker.step();
  assert.equal(turns(f.receiver),1);
});

test('lost sender response, gateway restart and duplicate upstream message only recover the receipt',options,async t=>{
  let deliveries=0;
  const f=await setup(t,{send:async(payload,post)=>{
    const result=await post(payload);
    if(payload.action.op==='post'){deliveries++;throw Error('connection');}
    return result;
  }});
  const d=await f.preview('one observable invocation','unique-delivery');
  assert.equal((await f.confirm(d)).status,'queued');
  await f.worker.step();
  f.gateway.close();
  const reboot=await f.server();
  const principal=f.grant('mobile','send','operator',reboot);
  const lookup={op:'preview',event:'unique-delivery',text:'one observable invocation',reply:true};
  assert.deepEqual(await reboot.call(principal,lookup),{id:d.id,status:'done',duplicate:true});
  await assert.rejects(reboot.call(principal,{...lookup,text:'new text'}),issue('conflict'));
  assert.equal(deliveries,1);
  assert.equal(turns(f.receiver),1);
  const local=fs.readFileSync(path.join(f.sender.state,'messages-v1.sqlite'));
  assert(!local.includes('one observable invocation'));
  assert(!local.includes('unique-delivery'));
});

test('interrupting submission before acceptance is not converted to a later automatic send',options,async t=>{
  let attempts=0;
  const f=await setup(t,{send:(payload,post)=>{
    if(payload.action.op==='post'){attempts++;throw Error('connection');}
    return post(payload);
  }});
  const d=await f.preview('uncertain','delivery-01');
  for(let i=0;i<2;i++)assert.equal((await f.confirm(d)).status,'unconfirmed');
  assert.equal((await f.preview('uncertain','delivery-01')).status,'unconfirmed');
  await f.worker.step();
  assert.equal(attempts,1);assert.equal(turns(f.receiver),0);
});

test('clearance is rechecked before commit, delivery, reads and after replacement',options,async t=>{
  const f=await setup(t);
  const first=await f.preview('not to be sent');
  const second=await f.preview('also held');
  await f.confirm(first);
  const previous=f.permissions.routes;
  write(f.policy,{...f.permissions,generation:2,routes:[]});
  for(const check of [()=>f.call({op:'state'}),()=>f.call({op:'sync',after:0}),()=>f.confirm(first),()=>f.confirm(second)])
    await assert.rejects(check(),issue('denied'));
  assert.equal((await f.worker.step()).error,'denied');
  write(f.policy,{...f.permissions,generation:3,routes:previous});
  await assert.rejects(f.call({op:'state'}),issue('stale'));
  assert.equal((await f.worker.step()).error,'denied');
  assert.equal(turns(f.receiver),0);
});

test('receivers can withhold the answer, and sensitive output is never copied',options,async t=>{
  for(const mode of ['normal','local']){
    const f=await setup(t,{mode});
    for(const [text,reply] of [['no disclosure',false],['sensitive',true],...(mode==='local'?[['no sharing',true]]:[])]){
      const d=await f.preview(text,nonce(),f.lease,reply);
      await f.confirm(d);
      await f.worker.step();
      const data=await f.call(query(d.id));
      assert.equal(data.status,'done');
      assert.equal(data.answer,null);
    }
    await f.worker.stop();
    f.gateway.close();
  }
});

test('revoking a sender during submission flags the unseen queue, then withdraws the late acceptance',options,async t=>{
  let entered,release;
  const started=new Promise(resolve=>{entered=resolve;});
  const resume=new Promise(resolve=>{release=resolve;});
  const f=await setup(t,{send:async(payload,post)=>{
    if(payload.action.op==='post'){
      entered();
      await resume;
    }
    return post(payload);
  }});
  const draft=await f.preview('delayed acceptance');
  const watcher=f.grant('desktop','view','auditor');
  const unrelated=f.grant('mobile','send','other');
  const done=assert.rejects(f.confirm(draft),issue('denied'));
  await started;
  let result;
  try{
    assert.equal(await f.gateway.revoke(unrelated),'closed');
    result=await f.gateway.revoke(f.lease);
    await assert.rejects(f.call(query(draft.id)),issue('denied'));
  }finally{release();await done;}
  assert.equal((await f.call(query(draft.id),watcher)).status,'cancelled');
  await f.worker.step();
  assert.equal(turns(f.receiver),0);
  assert.equal(result,'unconfirmed');
});

test('revocation warns when an ambiguous submission cannot be found in the queue yet',options,async t=>{
  let attempts=0;
  const f=await setup(t,{send:(payload,post)=>{
    if(payload.action.op==='post'){attempts++;throw Error('timeout');}
    return post(payload);
  }});
  const d=await f.preview('unresolved acceptance');
  assert.equal((await f.confirm(d)).status,'unconfirmed');
  assert.equal(await f.gateway.revoke(f.lease),'unconfirmed');
  assert.equal(attempts,1);
  assert.equal(turns(f.receiver),0);
});

for(const ownQueue of [true,false])test('unresolved revocation preserves queue ownership: '+(ownQueue?'same':'other')+' sender',options,async t=>{
  let attempts=0;
  const f=await setup(t,{send:(payload,post)=>{
    if(payload.action.op==='post'&&++attempts===1)throw Error('connection');
    return post(payload);
  }});
  const uncertain=await f.preview('lookup still pending');
  assert.equal((await f.confirm(uncertain)).status,'unconfirmed');
  const other=f.grant('mobile','send','another-browser');
  const sender=ownQueue?f.lease:other;
  const next=await f.preview('separate confirmed message',nonce(),sender);
  assert.equal((await f.confirm(next,sender)).status,'queued');
  assert.equal(await f.gateway.revoke(f.lease),'unconfirmed');
  assert.equal((await f.call(query(next.id),other)).status,ownQueue?'cancelled':'queued');
  await f.worker.step();
  assert.equal((await f.call(query(next.id),other)).status,ownQueue?'cancelled':'done');
  assert.equal(turns(f.receiver),ownQueue?0:1);
  assert.equal(attempts,2);
});

for(const recovery of ['get','sync'])test('a verified '+recovery+' receipt clears the withdrawal warning for that submission',options,async t=>{
  let lost=true;
  const f=await setup(t,{send:async(payload,post)=>{
    const result=await post(payload);
    if(payload.action.op==='post')throw Error('connection');
    if(payload.action.op==='letter'&&lost){lost=false;throw Error('timeout');}
    return result;
  }});
  const d=await f.preview('transient submission');
  assert.equal((await f.confirm(d)).status,'unconfirmed');
  await f.worker.step();
  const row=recovery==='get'?await f.call(query(d.id)):(await f.call({op:'sync',after:0})).items[0];
  assert.equal(row.id,d.id);
  assert.equal(row.status,'done');
  assert.equal(await f.gateway.revoke(f.lease),'closed');
  assert.equal(turns(f.receiver),1);
});

for(const mode of ['defer-finish','drop-finish'])test('read and finish interruptions reconcile without a second send: '+mode,options,async t=>{
  let posts=0,missed=0;
  const f=await setup(t,{mode,send:async(payload,post)=>{
    if(payload.action.op==='post')posts++;
    if(payload.action.op==='letter'&&missed===0){missed++;throw Error('timeout');}
    return post(payload);
  }});
  const d=await f.preview('same local process');
  assert.equal((await f.confirm(d)).status,'queued');
  await f.worker.step();
  assert.equal(f.worker.events.filter(e=>e.event==='reconcile'&&e.id===d.id).length,1);
  await assert.rejects(f.call(query(d.id)),issue('timeout'));
  const interim=await f.call(query(d.id));
  assert.equal(interim.status,mode==='defer-finish'?'running':'done');
  await f.worker.step();
  await f.worker.step();
  const restored=await f.call(query(d.id));
  assert.equal(restored.status,'done');
  assert.match(restored.answer,/^ok /);
  assert.deepEqual(await f.confirm(d),{id:d.id,status:'done',duplicate:true});
  const page=await f.call({op:'sync',after:0});
  assert.equal(page.items.length,1);
  assert.equal(page.items[0].answer,restored.answer);
  assert.equal(turns(f.receiver),1);
  assert.equal(posts,1);
  assert.equal(missed,1);
});

test('a completed turn keeps its encrypted reply across a disconnected worker restart',options,async t=>{
  const f=await setup(t,{mode:'defer-finish'});
  const d=await f.preview('a question');
  await f.confirm(d);
  await f.worker.step();
  assert.equal((await f.call(query(d.id))).status,'running');
  await f.worker.stop('SIGKILL');
  await f.stop('SIGKILL');
  await f.start();
  const replacement=runner(f.receiver);
  await replacement.step();
  assert.match((await f.call(query(d.id))).answer,/^ok /);
  assert.equal(turns(f.receiver),1);
  const restored=await f.call({op:'sync',after:0});
  assert.equal(restored.items.length,1);
  assert.equal(restored.items[0].status,'done');
  await replacement.stop();
});

test('only sealed messages reach the vessel database and multibyte text survives the start check',options,async t=>{
  const f=await setup(t);
  const marker='public-marker-'+nonce();
  const text=marker+' 多行内容\n\\ " 🛟\t①';
  const draft=await f.preview(text);
  await f.confirm(draft);
  function verifyStorage(){
    let found=false;
    for(const name of fs.readdirSync(f.directory,{recursive:true})){
      const file=path.join(f.directory,name);
      if(!fs.lstatSync(file).isFile())continue;
      const bytes=fs.readFileSync(file);
      if(bytes.includes('crush_messages_v1'))found=true;
      assert(!bytes.includes(marker));
    }
    assert(found);
  }
  verifyStorage();
  await f.worker.step();
  const row=await f.call(query(draft.id));
  assert.equal(row.status,'done');
  assert.equal(row.text,text);
  assert.equal(turns(f.receiver),1);
  verifyStorage();
});

test('unrelated ciphertext cannot relabel, replace or start an IM message',options,async t=>{
  const f=await setup(t,{send:(payload,post)=>{
    if(payload.action.op==='post')payload.action.text='different requested text';
    return post(payload);
  }});
  const d=await f.preview('this is authorized');
  await f.confirm(d);
  await f.worker.step();
  assert.equal((await f.call(query(d.id))).status,'unknown');
  assert.equal(turns(f.receiver),0);
  assert.equal(calls(f.receiver).filter(x=>x==='thread/start').length,0);
});

test('an unknown local result, even on rejoin, cannot be converted into a new turn',options,async t=>{
  const f=await setup(t);
  const d=await f.preview('crash');
  await f.confirm(d);
  await f.worker.step();
  assert.equal((await f.call(query(d.id))).status,'unknown');
  await assert.rejects(f.preview('new context'),issue('unknown'));
  assert.equal((await f.confirm(d)).status,'unknown');
  assert.equal(turns(f.receiver),1);
});

require('./message-endpoints.cjs');

const {workspaceRequest}=require('/bundle/services/messages/delivery.cjs');
test('workspace summary requires both receive options and a locally selected root',()=>{
  const {parse}=require('/bundle/services/messages/cli.cjs');
  const args=['receive','--public','--room','demo','--workspace','/public','--share-workspace'];
  assert.throws(()=>parse(args));
  assert.throws(()=>parse([...args,'--share-answer','--workspace','/other']));
  assert.equal(parse([...args,'--share-answer'])['share-workspace'],true);
});

test('a confirmed desktop request returns the executing checkout, never model text or filenames',options,async t=>{
  const f=await setup(t,{skipWorker:true});
  const peer=f.receiver;
  const git=(...args)=>require('node:child_process').execFileSync('/usr/bin/git',
    ['-c','user.name=Demo','-c','user.email=demo@example.invalid',...args],
    {cwd:peer.workspace,env:peer.env,encoding:'utf8'}).trim();
  git('init','-q','-b','public-demo');
  const doc=path.join(peer.workspace,'docs');
  fs.mkdirSync(doc);
  fs.writeFileSync(path.join(doc,'HANDOFF.md'),'hidden project memory');
  git('add','docs');git('commit','-qm','demo');
  const head=git('rev-parse','HEAD');
  fs.appendFileSync(path.join(doc,'HANDOFF.md'),' change');
  fs.writeFileSync(path.join(peer.workspace,'unshared.txt'),'no upload');
  const worker=runner(peer,'workspace');
  assert.equal((await worker.step()).ready,true);
  const desktop=f.grant('desktop','send'),view=f.grant('mobile','view');
  const ask=async (lease,reply=true)=>{
    const draft=await f.preview(workspaceRequest,nonce(),lease,reply);
    await f.confirm(draft,lease);
    await worker.step();
    return f.call(query(draft.id),lease);
  };
  const first=await ask(desktop);
  assert.equal(first.status,'done');
  assert.equal(first.answer,['原机 Git 摘要','分支 public-demo','提交 '+head,
    '已改 1 · 未跟踪 1','项目交接 有 · 决策记录 未检测到'].join('\n'));
  assert.equal((await f.call(query(first.id),view)).answer,undefined);
  assert.equal((await f.call(query(first.id),desktop)).answer,first.answer);
  assert.equal((await ask(desktop,false)).answer,null);
  assert.doesNotMatch((await ask(f.lease)).answer,/原机 Git 摘要/);
  git('config','filter.unsafe.clean','exit 22');
  assert.match((await ask(desktop)).answer,/无法核对/);
  await f.gateway.revoke(desktop);
  await assert.rejects(f.call(query(first.id),desktop),issue('denied'));
  await worker.stop();
});
test('workspace summary stays off when only ordinary text replies were permitted',options,async t=>{
  const f=await setup(t);
  const desktop=f.grant('desktop','send');
  const draft=await f.preview(workspaceRequest,nonce(),desktop);
  await f.confirm(draft,desktop);
  await f.worker.step();
  const row=await f.call(query(draft.id),desktop);
  assert.match(row.answer,/没有开启项目摘要/);
  assert.doesNotMatch(row.answer,/原机 Git 摘要/);
});
