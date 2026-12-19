'use strict';
// Keep the archive test and the portable, synthetic four-device probe in lockstep.
// The body is serialized into the probe, so it must not close over local bindings.
module.exports=async function roundTrip({old,current,launch,read}){
  const assert=require('node:assert/strict');
  const source='codex',target='claude';
  const unknown=e=>e.kind==='unknown';
  const steps=()=>read('calls').filter(r=>r.startsWith('turn/start ')).length;
  const first=launch(old);
  const {key}=await first.call('session/create',{source,requestId:'open'});
  const turn={source,key,text:'first',requestId:'once'};
  assert.equal((await first.call('turn/send',turn)).status,'done');
  assert.equal(await first.stop(),0);

  const next=launch(current);
  assert.equal((await next.call('session/resume',{source,key,requestId:'again'})).key,key);
  assert.equal((await next.call('turn/send',turn)).duplicate,true);
  const {key:to}=await next.call('session/create',{source:target,requestId:'target'});
  const draft={source,target,from:key,to,requestId:'draft',text:'synthetic-offline-selection'};
  const saved=await next.call('handoff/save',draft);
  assert.equal(saved.status,'draft');
  assert.equal(await next.stop(),0);

  const rollback=launch(old);
  assert.equal((await rollback.call('operation/get',{source,requestId:turn.requestId})).status,'done');
  assert.equal((await rollback.call('session/resume',{source,key,requestId:'back'})).key,key);
  assert.equal((await rollback.call('turn/send',turn)).duplicate,true);
  assert.equal(steps(),1);
  const failed={...turn,text:'crash',requestId:'uncertain'};
  await assert.rejects(rollback.call('turn/send',failed),unknown);
  assert.equal(await rollback.stop(),0);

  const last=launch(current);
  assert.equal((await last.call('operation/get',{source,requestId:failed.requestId})).status,'unknown');
  await assert.rejects(last.call('session/resume',{source,key,requestId:'retry'}),unknown);
  assert.equal((await last.call('turn/send',failed)).duplicate,true);
  const item=(await last.call('session/list',{source})).sessions.find(s=>s.key===key);
  assert.equal(item.state,'unknown');
  await last.call('session/review',{source,key,updated:item.updated,confirmed:true});
  await last.call('session/resume',{source,key,requestId:'retry'});
  assert.equal((await last.call('turn/send',failed)).status,'reviewed');
  assert.equal(steps(),2);
  await last.call('session/resume',{source:target,key:to,requestId:'target-resume'});
  const view=await last.call('handoff/restore',draft);
  assert.equal(view.hash,saved.hash);
  assert.deepEqual(read('claude-calls'),[]);
  const {token,hash,requestId}=view;
  assert.equal((await last.call('handoff/confirm',{token,hash,requestId,confirmed:true})).status,'done');
  await assert.rejects(last.call('handoff/restore',draft),{kind:'stale'});
  assert.equal(read('claude-calls').length,1);
  assert.equal(await last.stop(),0);
};
