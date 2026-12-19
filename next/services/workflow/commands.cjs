'use strict';
const {check,only}=require('../../packages/protocol/index.cjs');
const {ownId,goal}=require('./contract.cjs');
const plan=require('./plan.cjs');

const creates=['start','supplement'];
const needsHosts=new Set([...creates,'retry','transfer']);
function cursor(run){
  return run?{id:run.id,revision:run.revision}:null;
}
function compare(run,expected){
  if(!run)return check(expected===null,'stale');
  only(expected,['id','revision']);
  check(ownId(expected.id)===run.id&&expected.revision===run.revision,'stale');
}
function validate(input,latest){
  const {action}=input;
  const extra=creates.includes(action)?['plan']:['retry','transfer'].includes(action)?['task','target']:[];
  only(input,['op','action','expected',...extra]);
  compare(latest,input.expected);
  check(['start','supplement','resume','gate','commit','accept','stop','retry','transfer','archive'].includes(action));
  if(action!=='start')check(latest,'missing');
  if(extra.includes('task'))check(ownId(input.task)&&typeof input.target==='string');
}

// Compute a complete candidate revision without mutating the book. Confirmation
// is tied to the exact revision, checkout, assignments and text on this object.
function propose(input,latest,targets,project){
  validate(input,latest);
  const {action}=input;
  const phase=latest?plan.phase(latest):'empty';
  const finished=['empty','stale','done','stopped','blocked','archived'].includes(phase);
  if(creates.includes(action)){
    check(!latest||!plan.live(latest)||latest.parked,'occupied');
    const supplement=action==='supplement';
    check(finished||supplement&&['gate','commit','manual','paused'].includes(phase),'occupied');
    const {head,dirty}=project.inspect();
    check(!dirty,'stale');
    const inputPlan=only(input.plan,['text','worker','mode','reviewer','checks','order','dependencies','gate','edit']);
    const text=supplement?goal(latest.text+'\n补充要求\n'+goal(inputPlan.text)):inputPlan.text;
    const draft=plan.build({...inputPlan,text},targets,head);
    if(supplement){
      draft.previous=latest.id;
      if(!finished)draft.supersedes=true;
    }
    plan.event(draft,action);
    return draft;
  }
  const run=structuredClone(latest);
  const primary=plan.first(run);
  if(action==='archive'){
    check(!run.parked&&run.tasks.some(t=>t.status==='unknown')&&
      run.tasks.every(t=>!plan.open.has(t.status)||t.status==='unknown'),'denied');
    // Retain the ambiguous attempt and all local evidence. Never convert an
    // uncertain dispatch into a retryable one or a completed review.
    run.parked=true;run.stopped=true;
  }else if(action==='stop'){
    check(!run.stopped&&phase!=='done','denied');
    run.stopped=true;
  }else{
    check(!run.stopped&&!run.obsolete,'stale');
    if(action==='commit'){
      check(phase==='commit'&&primary.status==='commit'&&run.tree,'stale');
      run.head=project.reviewed(run);
      primary.status='done';
      primary.accepted=run.head;
    }else{
      project.verify(run);
      if(action==='gate'){
        check(phase==='gate','stale');
        run.gate='approved';
      }else if(action==='accept'){
        const audit=run.tasks.find(t=>t.status==='manual'&&t.target.external);
        check(phase==='manual'&&audit&&plan.last(audit)?.proof?.head===run.head,'stale');
        audit.status='done';
      }else if(action==='resume'){
        check(phase==='paused','stale');
        run.paused=false;
      }else{
        const target=plan.eligible(targets,input.target);
        if(action==='retry')plan.retry(run,input.task,target);
        else if(action==='transfer')plan.transfer(run,input.task,target);
        else check(false);
        return run;
      }
    }
  }
  plan.event(run,action,undefined,action==='commit'?{head:run.head}:{});
  return run;
}
function verify(action,run,project){
  if(['stop','archive'].includes(action))return;
  if(action==='commit')check(project.reviewed(run)===run.head,'stale');
  else project.verify(run);
}
module.exports={creates,needsHosts,cursor,compare,validate,propose,verify};
