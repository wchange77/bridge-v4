'use strict';
const {check,only,digest}=require('../../packages/protocol/index.cjs');
const {nonce,ownId,goal}=require('./contract.cjs');
const verification=require('./verification.cjs');

const open=new Set(['reserved','sending','queued','preparing','running','unknown']);
const settledNoStart=a=>!!a&&!a.started&&['rejected','expired','cancelled'].includes(a.status);
const live=run=>run.tasks.some(t=>open.has(t.status));
const last=task=>task.attempts.at(-1);
const first=run=>run.tasks[0];
function actor(row){
  return {id:row.id,source:row.source,device:row.device,local:row.local,ready:row.ready,
    write:!!row.write,...(row.local?{testSuite:row.testSuite??null}:{}),...(row.external?{external:true}:{}),...(row.issue?{issue:row.issue}:{})};
}
function eligible(hosts,id,write=false){
  const row=hosts.find(h=>h.id===id);
  check(row&&row.ready===true,'unavailable');
  if(write)check(row.local&&row.source==='codex'&&row.write,'denied');
  return row;
}
function independent(a,b,mode){
  check(a.id!==b.id&&(mode!=='cross'||a.source!==b.source),'denied');
}
function validateAssignments(run){
  const ids=new Set();
  const primary=first(run).target;
  for(const t of run.tasks){
    check(!ids.has(t.target.id),'conflict');ids.add(t.target.id);
    if(t.role==='review')independent(primary,t.target,run.mode);
    if(t.target.external)check(t.role==='verify'&&first(run).role!=='edit','denied');
    if(t.role==='edit')check(t.target.write&&t.target.local&&t.target.source==='codex','denied');
  }
}
// Suggest only on request. Names are hints, never authority. A device
// that advertises two harnesses should not silently double a model call.
function mentioned(device,subject){
  const name=device.toLowerCase();
  const words=subject.toLowerCase().split(/[^a-z0-9._-]+/);
  if(words.includes(name))return true;
  const parts=name.split(/[._-]+/);
  const aliases=[
    [/^(?:win(?:dows)?(?:10|11)?)$/,/(?:^|[^a-z0-9])win(?:dows)?(?:10|11)?(?:$|[^a-z0-9])/i],
    [/^(?:mac(?:os|book)?|darwin)$/,/(?:^|[^a-z0-9])(?:mac(?:os|book)?|darwin)(?:$|[^a-z0-9])/i],
    [/^(?:ubuntu|linux)$/,/(?:^|[^a-z0-9])(?:ubuntu|linux)(?:$|[^a-z0-9])/i],
  ];
  return aliases.some(([match,word])=>word.test(subject)&&parts.some(p=>match.test(p)));
}
function recommend(hosts,subject,mode='single'){
  const candidates=hosts.filter(h=>h.ready&&!h.external);
  const pick=candidates.find(h=>h.local&&h.source==='codex')||candidates.find(h=>h.local)||candidates[0];
  if(!pick)return {worker:'',checks:[],reviewer:''};
  const reviewer=mode==='single'?null:candidates.find(h=>h.source!==pick.source)
    ||(mode==='independent'?candidates.find(h=>h.id!==pick.id):null);
  const seen=new Set([pick.device,reviewer?.device]),checks=[];
  for(const h of candidates){
    if(h.local||seen.has(h.device)||!mentioned(h.device,subject))continue;
    checks.push(h.id);seen.add(h.device);
    if(checks.length===4)break;
  }
  return {worker:pick.id,checks,reviewer:reviewer?.id||''};
}
// A dependency connects two selected checks in the displayed order. Restricting
// edges to earlier rows bounds the graph to six edges and excludes cycles.
function predecessors(checks,order,edges){
  const rows=checks.map(()=>[]);
  if(order!=='dependencies'){
    check(edges===undefined);
    if(order==='serial')for(let i=1;i<checks.length;i++)rows[i].push(i-1);
    return rows;
  }
  check(Array.isArray(edges)&&edges.length>=1&&edges.length<=6);
  for(const pair of edges){
    check(Array.isArray(pair)&&pair.length===2);
    const from=checks.indexOf(pair[0]),to=checks.indexOf(pair[1]);
    check(from>=0&&from<to&&!rows[to].includes(from));
    rows[to].push(from);
  }
  return rows.map(row=>row.sort((a,b)=>a-b));
}
// Assignment changes must keep the original nodes and prerequisites intact.
// The confirmation ticket separately binds the whole draft including owners.
function topology(run){
  return digest(['workflow-graph-v1',run.id,run.mode,run.order,run.gate!=='none',
    run.tasks.map(t=>[t.id,t.role,t.needs])]);
}
function validGraph(run){
  const tasks=run.tasks;
  if(!Array.isArray(tasks)||tasks.length<1||tasks.length>6||
     !['single','independent','cross'].includes(run.mode)||
     !['parallel','serial','dependencies'].includes(run.order)||
     !['none','pending','approved'].includes(run.gate))return false;
  if(run.topology!==undefined?run.topology!==topology(run):run.order==='dependencies')return false;
  const worker=tasks[0],seen=new Set(),tests=[];
  if(!['edit','analyze'].includes(worker.role))return false;
  let edges=0;
  for(const [index,t] of tasks.entries()){
    if(typeof t.id!=='string'||!/^[0-9a-f]{32}$/.test(t.id)||seen.has(t.id)||!Array.isArray(t.needs))return false;
    seen.add(t.id);
    if(!index){
      if(t.needs.length)return false;
      continue;
    }
    const review=index===tasks.length-1&&run.mode!=='single';
    const required=tests.length?tests:[worker.id];
    if(review){
      if(t.role!=='review'||t.needs.length!==required.length||t.needs.some((id,i)=>id!==required[i]))return false;
    }else{
      if(t.role!=='verify'||tests.length>=4||!t.needs.length)return false;
      if(run.order==='dependencies'){
        if(!t.needs.includes(worker.id)){
          if(t.needs.length>tests.length||t.needs.some((id,i)=>!tests.includes(id)||
            i>0&&tests.indexOf(t.needs[i-1])>=tests.indexOf(id)))return false;
          edges+=t.needs.length;
        }else if(t.needs.length!==1)return false;
      }else if(t.needs.length!==1||t.needs[0]!== (run.order==='serial'?required.at(-1):worker.id))return false;
      tests.push(t.id);
    }
    if(t.status!=='waiting'&&(run.gate==='pending'||t.needs.some(id=>tasks.find(p=>p.id===id)?.status!=='done')))return false;
  }
  if(run.mode!=='single'&&tasks.at(-1).role!=='review')return false;
  return run.order!=='dependencies'||edges>0;
}
function build(input,hosts,head){
  only(input,['text','worker','mode','reviewer','checks','order','dependencies','gate','edit']);
  const {mode,reviewer,checks,order,gate,edit}=input;
  check(['single','independent','cross'].includes(mode)&&Array.isArray(checks)&&checks.length<=4&&
    ['parallel','serial','dependencies'].includes(order)&&typeof gate==='boolean'&&typeof edit==='boolean');
  check(mode==='single'?!reviewer:typeof reviewer==='string'&&reviewer);
  const text=goal(input.text);
  const tasks=[];
  function add(role,target,deps){
    const row={id:nonce(),role,target:eligible(hosts,target,role==='edit'),
      needs:deps,status:'waiting',attempts:[]};
    tasks.push(row);
    return row.id;
  }
  const start=add(edit?'edit':'analyze',input.worker,[]);
  const dependencies=predecessors(checks,order,input.dependencies);
  const tests=[];
  for(const [index,target] of checks.entries()){
    const prev=dependencies[index];
    tests.push(add('verify',target,prev.length?prev.map(i=>tests[i]):[start]));
  }
  if(mode!=='single')add('review',reviewer,tests.length?tests:[start]);
  const run={schema:1,id:nonce(),created:Date.now(),updated:Date.now(),revision:1,
    head,base:head,text,mode,order,tasks,gate:gate?'pending':'none',paused:false,stopped:false,
    obsolete:false,tree:null,events:[]};
  validateAssignments(run);
  run.topology=topology(run);
  return run;
}
function event(run,kind,task,fields={}){
  run.events.push({at:Date.now(),kind,...(task?{task:task.id}:{}),...fields});
  if(run.events.length>120)run.events.shift();
}
function ready(run){
  if(phase(run)!=='running')return [];
  const done=new Set(run.tasks.filter(t=>t.status==='done').map(t=>t.id));
  return run.tasks.filter(t=>t.status==='waiting'&&t.needs.every(k=>done.has(k))&&
    (t===first(run)||run.gate!=='pending'));
}
function needsTests(t){return t.role==='verify'&&!t.target.external;}
function accepted(run,t){
  if(t.status!=='done')return true;
  const a=last(t);
  if(!a?.started||a.target?.id!==t.target.id||a.proof?.decision!=='pass'||a.proof.head!==a.head)return false;
  if(t.role==='edit')return a.status==='commit'&&a.head===run.base&&t.accepted===run.head;
  if(a.head!==run.head)return false;
  if(!needsTests(t))return a.status===(t.target.external?'manual':'done');
  return a.status==='done'&&
    (!t.target.local||a.proof?.execution?.suite===t.target.testSuite)&&
    verification.matches(a.proof,specFor(run,t),a.id,a.at,a.finished);
}
function phase(run){
  if(run.parked)return 'archived';
  if(run.tasks.some(t=>t.status==='unknown'))return 'unknown';
  if(run.obsolete)return 'stale';
  if(run.stopped)return live(run)?'stopping':'stopped';
  if(run.tasks.some(t=>['blocked','changes','expired','rejected','cancelled'].includes(t.status)))return 'blocked';
  // Old databases can contain a model-only "done". Retain history but
  // never resume downstream work on the strength of that receipt.
  if(!validGraph(run)||!run.tasks.every(t=>accepted(run,t)))return 'blocked';
  if(run.gate!=='pending'&&run.tasks.every(t=>t.status==='done'))return 'done';
  if(run.paused)return 'paused';
  if(run.tasks.some(t=>t.status==='manual')&&!live(run))return 'manual';
  if(first(run).status==='commit')return 'commit';
  if(first(run).status==='done'&&run.gate==='pending')return 'gate';
  return 'running';
}
function taskOf(run,id){
  const task=run.tasks.find(t=>t.id===ownId(id));
  check(task,'missing');return task;
}
function current(run,task,dispatch){
  const row=taskOf(run,task);
  check(last(row)?.id===dispatch&&open.has(row.status),'stale');
  return row;
}
function reserve(run,id){
  const t=taskOf(run,id);
  check(ready(run).includes(t),'stale');
  const prior=last(t);
  check(!prior||settledNoStart(prior),'denied');
  check(t.attempts.length<16,'overflow');
  const a={id:nonce(),at:Date.now(),status:'reserved',started:false,
    head:run.head,target:t.target};
  t.attempts.push(a);
  t.status='reserved';
  event(run,'reserved',t,{dispatch:a.id,owner:t.target.id});
  return a;
}
function specFor(run,t){
  const current=last(t);
  // A locally refused attempt does not exist on the vessel. Use the most
  // recent remote predecessor only when it was actually acknowledged.
  const prev=t.attempts.slice(0,-1).reverse().find(a=>!a.target.local&&a.acknowledged);
  return {run:run.id,task:t.id,head:current.head,role:t.role,...(prev?{previous:prev.id}:{})};
}
function retry(run,id,target){
  const t=taskOf(run,id),attempt=last(t);
  check(t.status!=='waiting'&&!run.obsolete&&!run.stopped&&!live(run)&&settledNoStart(attempt)&&t.attempts.length<16,'denied');
  check(attempt.head===run.head&&target.ready,'stale');
  check(!!t.target.external===!!target.external,'denied');
  t.target=target;
  validateAssignments(run);
  t.status='waiting';run.paused=false;
  event(run,'retry',t,{owner:target.id,previous:attempt.id});
}
function transfer(run,id,target){
  const t=taskOf(run,id);
  check(t.status==='waiting'&&!run.obsolete&&!run.stopped&&target.ready,'stale');
  check(!!t.target.external===!!target.external,'denied');
  t.target=target;
  validateAssignments(run);event(run,'transfer',t,{owner:target.id});
}
function record(run,id,dispatch,next){
  const t=current(run,id,dispatch),a=last(t);
  if(next.started)a.started=true;
  if(next.acknowledged)a.acknowledged=true;
  if(next.external){
    check(a.target.external&&(!a.external||digest(a.external)===digest(next.external)),'mismatch');
    a.external=next.external;
  }
  if(next.issue)a.issue=next.issue;
  else if(next.status!=='unknown')delete a.issue;
  const received=Date.now();
  if(next.status==='done'){
    const proof=next.proof;
    check(a.started&&proof&&proof.head===a.head,'mismatch');
    check(!run.tasks.some(row=>row.attempts.some(p=>p.proof?.session===proof.session)),'conflict');
    if(t.role==='review'){
      check(t.needs.every(k=>taskOf(run,k).status==='done')&&
        !run.tasks.some(row=>row.attempts.some(p=>p.proof?.actor===proof.actor)),'denied');
    }
    if(needsTests(t)&&proof.decision==='pass'&&
      ((t.target.local&&proof.execution?.suite!==t.target.testSuite)||
       !verification.matches(proof,specFor(run,t),a.id,a.at,received))){
      t.status='blocked';a.issue='mismatch';
    }else{
      check(needsTests(t)||proof.execution===undefined,'mismatch');
      a.proof=proof;
      if(next.summary)a.summary=next.summary;
      t.status=proof.decision==='pass'?(t.role==='edit'?'commit':t.target.external?'manual':'done'):proof.decision;
    }
  }else{
    check(['cancelled','expired','running','preparing','queued','sending','rejected','unknown'].includes(next.status));
    t.status=next.status;
  }
  if(a.status!==t.status)event(run,t.status,t,{dispatch});
  a.status=t.status;
  if(!open.has(t.status))a.finished=received;
}
function stepSummary(run){
  const descriptor=run.tasks.map(t=>[t.id,t.role,t.target.id,t.needs]);
  return digest([run.id,run.mode,run.order,run.gate,run.head,run.text,descriptor]);
}
function present(run){
  const state=phase(run);
  return {id:run.id,revision:run.revision,head:run.head,base:run.base,mode:run.mode,order:run.order,
    created:run.created,updated:run.updated,state,paused:run.paused,active:live(run),gate:run.gate,
    stopped:run.stopped,obsolete:run.obsolete,previous:run.previous??null,
    text:run.text,events:run.events,
    tasks:run.tasks.map(t=>({id:t.id,role:t.role,target:actor(t.target),needs:t.needs,status:t.status,
      canRetry:t.status!=='waiting'&&!live(run)&&!run.stopped&&!run.obsolete&&t.attempts.length<16&&settledNoStart(last(t)),
      attempts:t.attempts.map(({target,...a})=>({...a,target:actor(target)}))}))};
}
module.exports={build,validateAssignments,eligible,recommend,ready,phase,actor,last,first,open,live,
  current,reserve,specFor,retry,transfer,record,present,event,taskOf,stepSummary};
