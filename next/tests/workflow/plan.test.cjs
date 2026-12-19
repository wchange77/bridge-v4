'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const {digest}=require('../../packages/protocol/index.cjs');
const {nonce,goal,proof,Evidence}=require('../../services/workflow/contract.cjs');
const {publicUser}=require('../../services/workflow/project.cjs');
const {delay}=require('../../services/workflow/scheduler.cjs');
const {parse}=require('../../services/workflow/cli.cjs');
const plan=require('../../services/workflow/plan.cjs');
const {cross}=require('../cross-device/workflow-fixture.cjs');

const head='a'.repeat(40);
const hosts=['local-codex','local-claude','remote-west-codex','remote-east-codex','remote-lab-claude'].map(id=>{
  const source=id.split('-').at(-1);
  return {id,device:id.split('-').at(-2),source,local:id.startsWith('local'),write:id==='local-codex',ready:true};
});
function graph(change={}){
  return plan.build({...cross,checks:hosts.slice(2,4).map(h=>h.id),...change},hosts,head);
}
// Simulate the authenticated worker envelope, independently of the validator.
function result(run,t,a,extra={}){
  const p={head,decision:'pass',actor:digest(t.target.id),
    session:digest(nonce()),digest:digest('proof'),...extra};
  if(t.role==='verify'&&p.decision==='pass'){
    const e={run:run.id,task:t.id,attempt:a.id,head,command:'node:test-v1',suite:digest('suite'),
      started:a.at,finished:a.at,exitCode:0,passed:1,artifact:digest('artifact'),report:digest('claim')};
    p.execution=e;
    p.digest=digest(['crush-workflow-test-v1',run.id,t.id,a.id,head,p.actor,p.session,p.decision,
      e.command,e.suite,e.started,e.finished,e.exitCode,e.passed,e.artifact,e.report]);
  }
  return proof(p,head);
}
function finish(run,t,extra={}){
  const a=plan.reserve(run,t.id);
  plan.record(run,t.id,a.id,{status:'done',started:true,proof:result(run,t,a,extra)});
}
const dagIds=hosts.slice(2).map(h=>h.id);
const [east,west,lab]=dagIds;
const dag={order:'dependencies',checks:dagIds,dependencies:[[east,lab],[west,lab]]};
test('two prerequisites release one dependent exactly once and review still waits for every verification',()=>{
  const {propose}=require('../../services/workflow/commands.cjs');
  const run=propose({action:'start',expected:null,plan:{...cross,...dag}},null,hosts,{inspect:()=>({head,dirty:false})});
  const [worker,a,b,c,review]=run.tasks;
  assert.deepEqual(c.needs,[a.id,b.id]);
  assert.deepEqual(review.needs,[a.id,b.id,c.id]);
  finish(run,worker);
  assert.deepEqual(plan.ready(run),[a,b]);
  finish(run,b);
  assert.throws(()=>plan.reserve(run,c.id));
  finish(run,a);
  assert.deepEqual(plan.ready(run),[c]);
  const attempt=plan.reserve(run,c.id);
  assert.throws(()=>plan.reserve(run,c.id));
  plan.record(run,c.id,attempt.id,{status:'done',started:true,proof:result(run,c,attempt)});
  assert.deepEqual(plan.ready(run),[review]);
  finish(run,review);
  assert.equal(plan.phase(run),'done');
});
test('a dependent can run beside an unrelated check, unless the gate or a failed prerequisite stops it',()=>{
  const run=graph({...dag,gate:true,dependencies:[[east,lab]]});
  const [worker,a,b,c]=run.tasks;
  finish(run,worker);
  assert.deepEqual(plan.ready(run),[]);
  run.gate='approved';
  finish(run,a);
  assert.deepEqual(plan.ready(run),[b,c]);
  finish(run,b,{decision:'changes'});
  assert.deepEqual(plan.ready(run),[]);
  assert.throws(()=>plan.reserve(run,c.id));
});
test('dependencies refer only to earlier selected checks and cannot target a lead, reviewer or another workflow',()=>{
  for(const dependencies of [null,[],[[east]],[[east,lab,west]],[[east,east]],[[lab,west]],[[east,lab],[lab,east]],
      [[east,west],[west,lab],[lab,east]],[[east,west],[east,west]],[[cross.worker,lab]],[[east,cross.reviewer]],
      [['missing',lab]],[['__proto__',lab]], [{from:east,to:west}]])
    assert.throws(()=>graph({...dag,dependencies}));
  for(const order of ['parallel','serial'])assert.throws(()=>graph({...dag,order}));
});
test('recovering a shortened or cyclic dependency list blocks dispatch even on a legacy graph',()=>{
  for(const order of ['serial','parallel','dependencies']){
    const base=graph(order==='dependencies'?dag:{order});
    finish(base,base.tasks[0]);
    for(const mutate of [r=>{r.tasks[1].needs=[];},r=>{r.tasks[1].needs=[r.tasks[2].id];},
      r=>{r.tasks[1].id=r.tasks[2].id;},r=>{r.tasks.at(-1).needs.pop();},
      r=>{r.tasks[1].status='done';},r=>{r.tasks[1].needs=[nonce()];}]){
      const saved=structuredClone(base);
      if(order!=='dependencies')delete saved.topology;
      mutate(saved);
      assert.equal(plan.phase(saved),'blocked');
      assert.deepEqual(plan.ready(saved),[]);
    }
  }
});
test('a restored join cannot drop just one valid edge, use missing receipts or bypass an unresolved attempt',()=>{
  const run=graph(dag);
  const [worker,a,b,c]=run.tasks;
  finish(run,worker);finish(run,a);
  const copy=structuredClone(run);
  copy.tasks[3].needs=[a.id];
  assert.equal(plan.phase(copy),'blocked');
  const flight=plan.reserve(run,b.id);
  plan.record(run,b.id,flight.id,{status:'unknown',started:true});
  assert.deepEqual(plan.ready(run),[]);
  plan.record(run,b.id,flight.id,{status:'done',started:true,proof:result(run,b,flight)});
  assert.deepEqual(plan.ready(run),[c]);
  delete plan.last(a).proof.execution;
  assert.equal(plan.phase(run),'blocked');
  assert.deepEqual(plan.ready(run),[]);
});
test('changing a waiting verification owner preserves edges, receipt requirements and independent review',()=>{
  const run=graph(dag),[worker,a,b,c]=run.tasks;
  finish(run,worker);
  const prev=structuredClone(c.needs);
  const replacement={...a.target,id:'remote-other-codex',device:'other'};
  plan.transfer(run,a.id,replacement);
  assert.deepEqual(c.needs,prev);
  finish(run,a);finish(run,b);
  assert.deepEqual(plan.ready(run),[c]);
});
test('parallel children join only after all receipts, serial children have a single predecessor',()=>{
  for(const order of ['parallel','serial']){
    const run=graph({order}),[worker,a,b,review]=run.tasks;
    assert.deepEqual(plan.ready(run),[worker]);
    finish(run,worker);
    assert.deepEqual(plan.ready(run),order==='parallel'?[a,b]:[a]);
    finish(run,a);
    assert.deepEqual(plan.ready(run),[b]);
    finish(run,b);
    assert.deepEqual(plan.ready(run),[review]);
    finish(run,review);
    assert.equal(plan.phase(run),'done');
    assert.deepEqual(plan.ready(run),[]);
  }
});
test('a late sibling cannot release review after the other branch requests changes',()=>{
  const run=graph(),[worker,a,b]=run.tasks;
  finish(run,worker);
  const inFlight=plan.reserve(run,b.id);
  finish(run,a,{decision:'changes'});
  plan.record(run,b.id,inFlight.id,{status:'done',started:true,proof:result(run,b,inFlight)});
  assert.equal(b.status,'done');
  assert.deepEqual(plan.ready(run),[]);
  assert.equal(plan.phase(run),'blocked');
});
test('cross-provider and independent assignment, exclusive ownership, writing and transfer are enforced',()=>{
  for(const input of [{worker:'local-claude'},{reviewer:hosts[4].id,checks:[hosts[4].id]},
    {checks:[],reviewer:hosts[2].id},{worker:'local-claude',reviewer:'local-codex',edit:true},
    {worker:hosts[2].id,edit:true},{checks:['missing']},{mode:'single'},{command:'shell'}])assert.throws(()=>graph(input));
  const run=graph({mode:'independent',checks:[],reviewer:hosts[2].id});
  const [a,b]=run.tasks;
  plan.transfer(run,b.id,hosts[4]);
  plan.reserve(run,a.id);
  assert.throws(()=>plan.transfer(run,a.id,hosts[3]),{kind:'stale'});
  assert.equal(b.target.id,hosts[4].id);
});
test('an actor or session used in a previous task cannot approve itself',()=>{
  for(const field of ['actor','session']){
    const run=graph({checks:[]}),[a,b]=run.tasks;
    finish(run,a);
    assert.throws(()=>finish(run,b,{[field]:plan.last(a).proof[field]}));
    assert.notEqual(plan.phase(run),'done');
  }
});
test('transfer after explicit rejection uses the last acknowledged remote predecessor, never an ambiguous attempt',()=>{
  const run=graph({worker:hosts[2].id,checks:[]}),t=run.tasks[0];
  const first=plan.reserve(run,t.id);
  plan.record(run,t.id,first.id,{status:'unknown'});
  assert.throws(()=>plan.retry(run,t.id,hosts[3]));
  plan.record(run,t.id,first.id,{status:'rejected',acknowledged:true});
  plan.retry(run,t.id,hosts[3]);
  const second=plan.reserve(run,t.id);
  assert.equal(plan.specFor(run,t).previous,first.id);
  plan.record(run,t.id,second.id,{status:'rejected'});
  plan.retry(run,t.id,hosts[2]);
  const third=plan.reserve(run,t.id);
  assert.equal(plan.specFor(run,t).previous,first.id);
  assert.throws(()=>plan.record(run,t.id,first.id,{status:'cancelled'}),{kind:'stale'});
  plan.record(run,t.id,third.id,{status:'cancelled',started:true});
  assert.throws(()=>plan.retry(run,t.id,hosts[2]),{kind:'denied'});
  assert.equal(plan.present(run).tasks[0].canRetry,false);
});
test('retry budget is finite and a waiting retry cannot be confirmed again',()=>{
  const run=graph(),t=run.tasks[0];
  for(let i=0;i<16;i++){
    const a=plan.reserve(run,t.id);
    plan.record(run,t.id,a.id,{status:'expired'});
    if(i<15)plan.retry(run,t.id,t.target);
    assert.throws(()=>plan.retry(run,t.id,t.target));
  }
  assert.equal(plan.present(run).tasks[0].canRetry,false);
  assert.deepEqual([0,1,2,3,4,5,6,10].map(delay),[1500,3000,6000,12000,24000,30000,30000,30000]);
});
test('workflows block private context, profile paths, hidden control characters and overlong input',()=>{
  for(const value of ['/home/operator/source','C:\\Users\\someone\\source','/Users/artist/work',
    'password=synthetic','接口\u202e标记','x'.repeat(4001),'Bearer synthetic','台下课题','\ud800'])assert.throws(()=>goal(value));
  for(const key of ['DSH_HOME','DEEPSEEK_HOME'])
    assert.throws(()=>publicUser({platform:'darwin',env:{[key]:'synthetic'}}),{kind:'private'});
});
test('bad proof input never releases a gate or exposes the original text',()=>{
  const req={spec:{role:'review',head,run:nonce(),task:nonce()},requestId:nonce(),actor:digest('r'),key:'crush1.'+digest('s')};
  const ok={decision:'pass',summary:'fixture independently inspected',head};
  for(const content of ['',JSON.stringify({...ok,head:'d'.repeat(40)}),JSON.stringify({...ok,summary:'password=synthetic'}),
    JSON.stringify({...ok,extra:true}),JSON.stringify({...ok,summary:'x'}),'x'.repeat(32769),JSON.stringify(ok)+' trailing']){
    const e=new Evidence();e.append(content);
    const report=e.finish(req);
    assert.equal(report.proof.decision,'blocked');
    assert(!JSON.stringify(report).includes('synthetic'));
  }
  const e=new Evidence();e.append(JSON.stringify(ok).slice(0,10));e.append(JSON.stringify(ok).slice(10));
  assert.equal(e.finish(req).proof.decision,'pass');
});
test('verification does not trust a fluent self-report or model-supplied test records',()=>{
  const req={spec:{role:'verify',head,run:nonce(),task:nonce()},requestId:nonce(),actor:digest('r'),key:'crush1.'+digest('s')};
  for(const extra of [{},{execution:{exitCode:0,artifact:digest('made up')}}]){
    const e=new Evidence();
    e.append(JSON.stringify({head,decision:'pass',summary:'未运行任何测试，仅报告通过。',...extra}));
    assert.equal(e.finish(req).proof.decision,'blocked');
  }
});
test('the last scheduling barrier rejects a verification pass missing its execution receipt',()=>{
  const run=graph({order:'serial'}),[worker,check]=run.tasks;
  finish(run,worker);
  const attempt=plan.reserve(run,check.id);
  plan.record(run,check.id,attempt.id,{status:'done',started:true,proof:proof({head,decision:'pass',
    actor:digest('worker'),session:digest('untested'),digest:digest('ok')},head)});
  assert.deepEqual(plan.ready(run),[]);
  assert.equal(plan.phase(run),'blocked');
});
test('restoring a legacy verification cannot release later work or a new approval',()=>{
  const run=graph({order:'serial'}),[worker,check,second]=run.tasks;
  finish(run,worker);finish(run,check);
  assert.deepEqual(plan.ready(run),[second]);
  const copy=structuredClone(run);
  delete plan.last(copy.tasks[1]).proof.execution;
  assert.equal(plan.phase(copy),'blocked');
  assert.deepEqual(plan.ready(copy),[]);
  assert.throws(()=>plan.reserve(copy,second.id),{kind:'stale'});
  assert.equal(plan.phase(run),'running');
  assert.throws(()=>plan.transfer(run,second.id,{id:'orca-review',ready:true,external:true}),{kind:'denied'});
});
test('replayed test evidence from a sibling cannot release a serial dependency',()=>{
  const run=graph({order:'serial'}),[worker,a,b]=run.tasks;
  finish(run,worker);finish(run,a);
  const dispatch=plan.reserve(run,b.id);
  const p=structuredClone(plan.last(a).proof);
  p.session=digest(nonce());
  plan.record(run,b.id,dispatch.id,{status:'done',started:true,proof:p});
  assert.equal(b.status,'blocked');
  assert.equal(plan.phase(run),'blocked');
  assert.equal(plan.last(b).issue,'mismatch');
});
test('recommendations select one advertised harness per mentioned device and preserve the requested review mode',()=>{
  const remote=(device,source,ready=true)=>({id:'remote-'+device+'-'+source,source,device,local:false,ready});
  const nodes=[hosts[1],hosts[0],remote('windows-desktop','codex'),remote('win-laptop','codex'),
    remote('win-laptop','claude'),remote('mac','codex'),remote('ubuntu','codex',false),remote('ci','codex'),
    {external:true,id:'orca-review',ready:true,device:'orca',source:'orca'}];
  assert.deepEqual(plan.recommend(nodes,'检查 Windows、Mac 和 Linux 上的修改','cross'),
    {worker:'local-codex',reviewer:'local-claude',checks:['remote-windows-desktop-codex','remote-win-laptop-codex','remote-mac-codex']});
  assert.deepEqual(plan.recommend(nodes,'machine focus on CI and Orca','single'),
    {worker:'local-codex',reviewer:'',checks:['remote-ci-codex']});
  assert.deepEqual(plan.recommend(nodes,'local machine decision','single').checks,[]);
  assert.deepEqual(plan.recommend([],''),{worker:'',checks:[],reviewer:''});
});
test('a stale checkout cannot strand ambiguous attempts and paused gates cannot be approved',()=>{
  const {propose,cursor}=require('../../services/workflow/commands.cjs');
  const run=graph(),task=run.tasks[0];
  const a=plan.reserve(run,task.id);
  plan.record(run,task.id,a.id,{status:'unknown'});
  run.obsolete=true;
  assert.equal(plan.phase(run),'unknown');
  assert.equal(plan.phase(propose({action:'archive',expected:cursor(run)},run,[],{})),'archived');
  const gated=graph({gate:true});
  finish(gated,gated.tasks[0]);
  gated.paused=true;
  assert.equal(plan.phase(gated),'paused');
  assert.throws(()=>propose({action:'gate',expected:cursor(gated)},gated,[],{verify(){}}),{kind:'stale'});
});
test('quoted credential-like fields, marked paths and untrusted result text are withheld',()=>{
  const {message}=require('../../services/workflow/contract.cjs');
  for(const text of ['"password": "fixture"',"client_secret = sample",'"access_token": 23',
    'https://foo:sample@example.invalid','"token":"sample"','"Authorization":"Bearer sample"','/Users/fixture/key']){
    assert.throws(()=>goal(text),{kind:'private'});
    assert.throws(()=>message({head,run:nonce(),task:nonce(),role:'review'},'public','+ '+text),{kind:'private'});
  }
  assert.throws(()=>goal('unicode\u2060format'));
});
test('CLI admission requires a local public workspace and explicit provider permissions',()=>{
  const args=['lead','--workspace',process.cwd(),'--project','demo','--repo','demo','--allow','codex','--public'];
  assert.deepEqual(parse(args).allow,['codex']);
  for(const row of [args.slice(0,-1),[...args,'--public'],[...args,'--force'],[...args,'--review-diff'],
    args.map(x=>x==='codex'?'deepseek':x),args.map(x=>x==='codex'?'claude':x)])assert.throws(()=>parse(row));
  assert.equal(parse([...args.map(x=>x==='codex'?'claude':x),'--review-diff']).reviewDiff,true);
});
