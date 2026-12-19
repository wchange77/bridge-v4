'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const {once}=require('node:events');
const {createInterface}=require('node:readline');
const {fleet,route,manual,until,turns,write,flags}=require('./vessel-fixture.cjs');
const {engines,repository,plan}=require('./workflow-fixture.cjs');
const {fixture}=require('../fixture.cjs');
const cli='/bundle/workflow.cjs';
const target=r=>'remote-'+r.to+'-'+r.source;
function controlled(peer,side,r=route,mode='normal'){
  const p=peer.child(['/qa/tests/cross-device/workflow-step.cjs',side,mode,JSON.stringify(r)]);
  const rows=[];
  p.stderr.resume();
  createInterface({input:p.stdout}).on('line',row=>rows.push(JSON.parse(row)));
  const find=event=>rows.find(e=>e.event===event);
  async function request(input){
    const index=rows.length;
    p.stdin.write(JSON.stringify(input)+'\n');
    return until(()=>{
      if(p.exitCode!==null)throw Error(side+' exited early');
      return rows.slice(index).find(e=>e.event==='answer');
    },side+' answer',35000);
  }
  async function call(input){
    const row=await request(input);
    assert.equal(row.error,undefined,'unexpected '+input.op+' error '+row.error);
    return row.body;
  }
  const tick=()=>call({op:'tick'});
  const status=()=>call({op:'status'});
  async function change(action,values={}){
    const expected=(await status()).latest;
    const {token,hash}=await call({op:'prepare',action,expected,...values});
    return call({op:'confirm',token,hash});
  }
  const start=(changes={})=>change('start',{plan:{...plan,worker:target(r),...changes}});
  return {call,request,change,start,tick,status,find,p,get submits(){return rows.at(-1).submits;},async stop(){
    if(p.exitCode!==null||p.signalCode!==null)return;
    const done=once(p,'exit');p.stdin.end('stop\n');await done;
  }};
}
async function setup(t,options={}){
  const routes=options.routes??[route];
  const f=await fleet(t,routes,engines);
  if(['verify-enabled','dependency-enabled'].includes(options.lead))engines(f.sender);
  const policy=path.join(f.directory,'vessel-workflows.json');
  const access={...f.permissions,schema:'crush.workflow-policy/1'};
  write(policy,access);
  const head=repository(f.sender);
  assert.equal(repository(f.receiver),head);
  const lead=controlled(f.sender,'lead',routes[0],options.lead);
  const worker=controlled(f.receiver,'worker',routes[0],options.worker);
  assert.equal((await worker.tick()).ready,true);
  const hosts=await lead.call({op:'discover'});
  assert.equal(hosts.targets.find(row=>row.id===target(routes[0]))?.ready,true,JSON.stringify(hosts));
  assert.equal(hosts.head,head);
  const request=(alias,cmd,headers)=>manual(f.port,f.credentials[alias],cmd,headers);
  return {...f,head,lead,worker,policy,access,request};
}
const config={timeout:85000};

test('a real vessel separates engineering grants, refuses other principals and returns a signed-in worker result once',config,async t=>{
  const f=await setup(t);
  const {lead,worker,receiver,request,head}=f;
  const ordinary=await request(route.from,{op:'list'});
  assert.equal(ordinary.body.routes[0].online,false);
  const incoming=await request(route.to,{op:'workflows'});
  assert.equal(incoming.body.routes[0].side,'worker');
  const stranger=await request('other',{op:'workflows'});
  assert(!stranger.body?.routes?.length);
  for(const headers of [{Origin:'https://example.invalid'},{Cookie:'synthetic=1'},{'X-Bridge':'0'}])
    assert.notEqual((await request(route.from,{op:'workflows'},headers)).code,200);
  await lead.start();
  let snapshot=await lead.tick();
  const attempt=snapshot.run.tasks[0].attempts[0];
  assert.equal(attempt.status,'queued',JSON.stringify(attempt));
  const cmd={op:'workflow',route,action:{op:'get',id:attempt.id}};
  assert.notEqual((await request(route.from,{...cmd,op:'run'})).code,200);
  assert.notEqual((await request('other',cmd)).code,200);
  await worker.tick();
  snapshot=await lead.tick();
  assert.equal(snapshot.run.state,'done',JSON.stringify(snapshot.run.tasks));
  assert.equal(snapshot.run.tasks[0].attempts[0].proof.head,head);
  assert.equal(snapshot.run.tasks[0].attempts[0].summary,undefined);
  const final=await request(route.from,cmd);
  assert(!JSON.stringify(final).includes('only-codex-saw-this'));
  assert(!JSON.stringify(final).includes(plan.text));
  await worker.tick();await lead.tick();
  assert.equal(turns(receiver),1);
  assert.equal(lead.submits,1);
  await worker.stop();await lead.stop();
});

for(const mode of ['test-ok','test-fail']){
  test('dependency '+mode+' requires an actual remote test receipt before the local check',config,async t=>{
    const f=await setup(t,{lead:'dependency-enabled',worker:mode});
    const {lead,worker,sender,receiver,head}=f;
    const first=target(route);
    await lead.start({worker:'local-codex',order:'dependencies',checks:[first,'local-claude'],
      dependencies:[[first,'local-claude']]});
    assert.equal((await lead.tick()).run.tasks[0].status,'done');
    const queued=(await lead.tick()).run;
    assert.equal(queued.tasks[1].status,'queued');
    assert.deepEqual(queued.tasks[2].needs,[queued.tasks[1].id]);
    for(let i=0;i<2;i++)assert.equal((await lead.tick()).run.tasks[2].attempts.length,0);
    await worker.tick();
    const settled=(await lead.tick()).run;
    assert.equal(settled.tasks[2].attempts.length,0);
    await lead.tick();
    const run=(await lead.tick()).run;
    const dependent=run.tasks[2];
    if(mode==='test-ok'){
      assert.equal(run.state,'done',JSON.stringify(dependent));
      for(const row of run.tasks.slice(1)){
        assert.equal(row.attempts.length,1);
        const proof=row.attempts[0].proof.execution;
        assert.equal(proof.head,head);
        assert.equal(proof.task,row.id);
        assert.equal(proof.attempt,row.attempts[0].id);
        assert.equal(proof.exitCode,0);
        assert.equal(proof.passed,1);
      }
      assert.equal(fs.readFileSync(path.join(sender.home,'claude-calls'),'utf8').trim().split('\n').length,1);
    }else{
      assert.equal(run.state,'blocked');
      assert.equal(dependent.attempts.length,0);
      assert.equal(fs.existsSync(path.join(sender.home,'claude-calls')),false);
    }
    assert.equal(turns(receiver),1);
    assert.equal(lead.submits,1);
    await worker.stop();await lead.stop();
  });
}

for(const mode of ['test-ok','test-fail','normal']){
  test('verification '+mode+' uses a worker-owned test result and never sends the suite or model output',config,async t=>{
    const f=await setup(t,{lead:'verify-enabled',worker:mode});
    const {lead,worker,receiver,request,head}=f;
    await lead.start({worker:'local-codex',checks:[target(route)]});
    assert.equal((await lead.tick()).run.tasks[0].status,'done');
    const pending=(await lead.tick()).run;
    const task=pending.tasks[1],id=task.attempts[0].id;
    assert.equal(task.status,'queued');
    await worker.tick();
    const run=(await lead.tick()).run;
    const record=run.tasks[1].attempts[0];
    assert.equal(record.id,id);
    assert.equal(run.state,mode==='test-ok'?'done':'blocked',JSON.stringify(record));
    const result=await request(route.from,{op:'workflow',route,action:{op:'get',id}});
    assert.equal(result.code,200);
    assert(!JSON.stringify(result.body).match(/\.test\.cjs|local case name|only-codex-saw-this/));
    if(mode==='test-ok'){
      const e=result.body.proof.execution;
      assert.deepEqual(e,record.proof.execution);
      assert.equal(e.run,run.id);assert.equal(e.task,task.id);assert.equal(e.attempt,id);
      assert.equal(e.head,head);assert.equal(e.command,'node:test-v1');
      assert.equal(e.passed,1);assert.equal(e.exitCode,0);assert.match(e.artifact,/^[a-f0-9]{64}$/);
    }else if(mode==='test-fail'){
      assert.equal(record.proof.decision,'blocked');assert.equal(record.proof.execution,undefined);
    }else assert.equal(record.started,false);
    await worker.tick();await lead.tick();
    assert.equal(turns(receiver),mode==='normal'?0:1);
    assert.equal(lead.submits,1);
    await worker.stop();await lead.stop();
  });
}

test('lost submit acknowledgement, lead restart and repeated lookups keep the first task and dispatch',config,async t=>{
  const f=await setup(t,{lead:'drop-submit'});
  await f.lead.start();
  const first=await f.lead.tick();
  const attempt=first.run.tasks[0].attempts[0];
  assert.equal(attempt.status,'unknown');
  assert.equal(f.lead.submits,1);
  assert(f.lead.find('dropped'));
  await f.lead.stop();
  await f.worker.tick();
  const recovered=controlled(f.sender,'lead');
  const snapshot=await recovered.tick();
  assert.equal(snapshot.run.tasks[0].status,'done',JSON.stringify(snapshot.run.tasks));
  assert.equal(snapshot.run.tasks[0].attempts[0].id,attempt.id);
  assert.equal(snapshot.run.id,first.run.id);
  assert.equal(recovered.submits,0);
  assert.equal(turns(f.receiver),1);
  await recovered.stop();await f.worker.stop();
});

test('vessel loss after a native turn starts does not kill the local agent, a new worker recovers the proof without a rerun',config,async t=>{
  const f=await setup(t);
  fs.writeFileSync(path.join(f.receiver.home,'hold-workflow'),'1');
  await f.lead.start();await f.lead.tick();
  const started=f.worker.tick();
  await until(()=>turns(f.receiver)===1,'started turn',20000);
  const {run}=await f.lead.tick();
  assert.equal(run.tasks[0].status,'running');
  await f.stop('SIGKILL');
  fs.writeFileSync(path.join(f.receiver.home,'release'),'1');
  await started;
  assert(f.worker.find('reconcile'));
  assert.equal((await f.lead.tick()).run.state,'unknown');
  await f.worker.stop();
  await f.start();
  const second=controlled(f.receiver,'worker');
  await second.tick();
  const snapshot=await f.lead.tick();
  assert.equal(snapshot.run.tasks[0].status,'done',JSON.stringify(snapshot.run.tasks));
  assert.equal(snapshot.run.tasks[0].attempts[0].proof.head,f.head);
  assert.equal(turns(f.receiver),1);
  assert.equal(f.lead.submits,1);
  await second.stop();await f.lead.stop();
});

test('revoking the recipient before start prevents queued work and no recovery path redispatches',config,async t=>{
  const f=await setup(t,{worker:'wait-start'});
  await f.lead.start();await f.lead.tick();
  const step=f.worker.tick();
  await until(()=>f.worker.find('waiting'),'before start',20000);
  write(f.policy,{...f.access,generation:2,routes:[]});
  fs.writeFileSync(path.join(f.receiver.home,'proceed'),'1');
  await step;
  assert.equal(turns(f.receiver),0);
  assert.equal((await f.lead.tick()).run.state,'unknown');
  assert.equal(f.lead.submits,1);
  write(f.policy,{...f.access,generation:3});
  const recovered=await f.lead.tick();
  assert.equal(recovered.run.tasks[0].canRetry,false);
  assert.equal(f.lead.submits,1);
  assert.equal(turns(f.receiver),0);
  await f.worker.stop();await f.lead.stop();
});

test('a changed worker checkout is rejected before start, a confirmed reroute succeeds once with the original task',config,async t=>{
  const other={...route,to:'second'};
  const f=await setup(t,{routes:[route,other]});
  const peer=fixture(t);
  const {bind}=require('./vessel-fixture.cjs');
  engines(peer);repository(peer);bind(peer,f.endpoint,f.credentials[other.to]);
  const next=controlled(peer,'worker',other);
  await next.tick();
  await f.lead.start();await f.lead.tick();
  fs.writeFileSync(path.join(f.receiver.workspace,'uncommitted.md'),'preserve');
  await f.worker.tick();
  const blocked=await f.lead.tick();
  const task=blocked.run.tasks[0];
  assert.equal(task.status,'rejected',JSON.stringify(task));
  assert.equal(task.canRetry,true);
  await f.lead.change('retry',{task:task.id,target:target(other)});
  await f.lead.tick();await next.tick();
  const done=await f.lead.tick();
  assert.equal(done.run.state,'done',JSON.stringify(done.run.tasks));
  assert.equal(done.run.tasks[0].id,task.id);
  assert.deepEqual(done.run.tasks[0].attempts.map(a=>a.started),[false,true]);
  assert.equal(turns(f.receiver),0);
  assert.equal(turns(peer),1);
  assert.equal(fs.readFileSync(path.join(f.receiver.workspace,'uncommitted.md'),'utf8'),'preserve');
  await next.stop();await f.worker.stop();await f.lead.stop();
});

test('a proof for another commit cannot release a gate and only a later lookup repairs it',config,async t=>{
  const f=await setup(t,{lead:'wrong-proof'});
  await f.lead.start({gate:true});await f.lead.tick();await f.worker.tick();
  assert.equal((await f.lead.tick()).run.state,'unknown');
  assert.equal((await f.lead.tick()).run.state,'gate');
  assert.equal((await f.lead.change('gate')).run.state,'done');
  assert.equal(turns(f.receiver),1);
  assert.equal(f.lead.submits,1);
  await f.worker.stop();await f.lead.stop();
});

test('stopping before claim cancels the queued task and blocks every waiting step',config,async t=>{
  const f=await setup(t);
  await f.lead.start();await f.lead.tick();
  await f.lead.change('stop');
  const snapshot=await f.lead.tick();
  assert.equal(snapshot.run.state,'stopped',JSON.stringify(snapshot.run.tasks));
  assert.equal(snapshot.run.tasks[0].status,'cancelled');
  await f.worker.tick();
  assert.equal(turns(f.receiver),0);
  await f.worker.stop();await f.lead.stop();
});
