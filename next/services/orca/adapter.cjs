'use strict';
const fs=require('node:fs'),path=require('node:path');
const {check,digest}=require('../../packages/protocol/index.cjs');
const {ticket,ownId,goal,proof,plain}=require('../workflow/contract.cjs');
const {program}=require('./command.cjs');

function identifier(value){
  check(typeof value==='string'&&/^[A-Za-z0-9][A-Za-z0-9_:.@-]{0,159}$/.test(value)&&
    !value.includes('..')&&!/^(?:run|dispatch):/i.test(value));
  return value;
}
function instructions(spec,id){
  const {head,run,task,role}=ticket(spec);
  check(role==='verify','denied');
  // No user text in process arguments, no source, model results or credentials.
  return ['Crush review v1',run,task,ownId(id),head,
    'Independently review only this public commit in a fresh read-only session. Do not modify files.',
    'Report correctness and test coverage. Use a completed task result with exactly these JSON fields.',
    '{"head":"'+head+'","decision":"pass|changes|blocked","summary":"specific findings, max 1200 bytes"}'].join('\n');
}
function verifyReport(task,spec,actor,session){
  const obj=typeof task.result==='string'?JSON.parse(task.result):task.result;
  check(obj&&Object.keys(obj).sort().join(',')==='decision,head,summary'&&obj.head===spec.head,'mismatch');
  const summary=goal(plain(obj.summary,1200));
  check(summary.length>=4,'mismatch');
  const verdict=proof({actor,session,head:spec.head,decision:obj.decision,
    digest:digest(['orca-report-v1',ticket(spec),actor,session,summary,obj.decision])},spec.head);
  return {status:'done',proof:verdict,summary,started:true};
}
function connect({root,run,from,to,...config},cli=program(config,root)){
  identifier(run);identifier(from);identifier(to);
  check(from!==to,'denied');
  const selected=fs.realpathSync(root);
  const send=async(command,args,expected)=>{
    const response=await cli.send(command,args);
    check(!expected||expected===response.runtime,'mismatch');
    return response;
  };
  async function inspect(){
    const info=await cli.send('agent-context');
    const {runtime,data}=await send('orchestration run-show',['--id',run]);
    const current=data.run;
    check(current?.id===run&&current.legacy!==true&&
      Number.isSafeInteger(current.consumer_generation)&&current.consumer_generation>=0,'denied');
    const wt=(await send('worktree current',[],runtime)).data.worktree;
    check(typeof wt?.path==='string'&&path.isAbsolute(wt.path)&&
      path.relative(selected,fs.realpathSync(wt.path))==='','mismatch');
    const offer=digest(['orca-offer-v1',runtime,cli.stamp,selected,run,from,to,current.consumer_generation,info]);
    return {id:'orca-review',device:'local',source:'orca',external:true,local:false,ready:true,write:false,offer,runtime};
  }
  const current=async target=>{
    const live=await inspect();
    check(live.offer===target.offer&&live.runtime===target.runtime,'stale');
    return live;
  };
  async function launch(target,id,spec,guard){
    await current(target);
    const body=instructions(spec,id);
    // Once this barrier commits, even task creation is treated as an effect.
    // Recovery searches for the exact marker. It cannot submit another task.
    guard('start');
    const create=await send('orchestration task-create',['--run',run,'--from',from,'--spec',body],target.runtime);
    const task=identifier(create.data.task?.id);
    check(create.data.task.spec===body&&['pending','ready'].includes(create.data.task.status),'mismatch');
    const flags=['--task',task,'--run',run,'--from',from,'--to',to];
    const preview=await send('orchestration dispatch',[...flags,'--dry-run'],target.runtime);
    check(preview.data.dryRun===true,'denied');
    await current(target);
    guard('sending');
    // Assign the task to an already designated reviewer. Never inject text
    // into a terminal, launch a terminal, or start a background coordinator.
    const sent=await send('orchestration dispatch',flags,target.runtime);
    check(!sent.data.dryRun&&sent.data.dispatch?.task_id===task,'mismatch');
    return {status:'running',started:true,acknowledged:true,
      external:{task,dispatch:identifier(sent.data.dispatch.id)}};
  }
  async function lookup(a,spec){
    const {runtime}=a.target;
    await current(a.target);
    const result=await send('orchestration task-list',['--run',run],runtime);
    const {tasks,runId}=result.data;
    check((runId===undefined||runId===run)&&Array.isArray(tasks)&&tasks.length<=1024,'mismatch');
    const matches=tasks.filter(t=>t.spec===instructions(spec,a.id));
    check(matches.length===1,'unknown');
    const row=matches[0];
    const task=identifier(row.id);
    check(!a.external||task===a.external.task,'mismatch');
    const {dispatch:d}=(await send('orchestration dispatch-show',['--task',task],runtime)).data;
    check(d?.task_id===task&&(!d.run_id||d.run_id===run)&&
      (!a.external||d.id===a.external.dispatch)&&row.dispatch_id===d.id&&row.assignee_handle===to,'mismatch');
    const external={task,dispatch:identifier(d.id)};
    const receipt={acknowledged:true,started:true,external};
    if(row.status==='dispatched')return {...receipt,status:'running'};
    if(['failed','blocked'].includes(row.status))return {...receipt,status:'rejected'};
    check(row.status==='completed','unknown');
    // This is an Orca dispatch identity, not evidence of a native model
    // session. The plan requires the local user's additional decision.
    const actor=digest(['orca-recipient-v1',runtime,to]);
    const session=digest(['orca-dispatch-v1',runtime,d.id]);
    return {...receipt,...verifyReport(row,spec,actor,session)};
  }
  return {inspect,launch,lookup};
}
module.exports={connect,identifier,instructions};
