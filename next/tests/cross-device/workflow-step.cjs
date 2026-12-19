'use strict';
// The packed driver, worker, project guard and transport run unmodified.
// Each deliberate fault is injected at the request boundary only.
const fs=require('node:fs');
const path=require('node:path');
const {createInterface}=require('node:readline');
const {setTimeout:sleep}=require('node:timers/promises');
const {Lead}=require('/bundle/services/workflow/lead.cjs');
const {receiver}=require('/bundle/services/workflow/remote.cjs');
const {runLink,workflowCall}=require('/bundle/plugins/vessel/bridge-vessel/node/vessel.cjs');
const {catalog,driver}=require('/bundle/adapters/index.cjs');
const {bridgeIssue}=require('/bundle/services/workflow/contract.cjs');

const [side,mode,raw]=process.argv.slice(2);
const route=JSON.parse(raw);
const emit=event=>console.log(JSON.stringify(event));
const send=side==='desktop'?null:runLink();
let fired=false,submits=0;
async function post(req){
  const op=req.action?.op??req.op;
  if(op==='submit')submits++;
  if(!fired&&mode==='wait-'+op){
    fired=true;emit({event:'waiting',op});
    while(!fs.existsSync(path.join(process.env.HOME,'proceed')))await sleep(10);
  }
  const result=await send(req);
  if(!fired&&mode==='drop-'+op){
    fired=true;emit({event:'dropped',op});
    throw Error('connection');
  }
  if(!fired&&mode==='wrong-proof'&&op==='get'&&result.proof){
    fired=true;result.proof.head='b'.repeat(40);
  }
  return result;
}
const tests=(side==='worker'&&['test-ok','test-fail'].includes(mode))||(side==='lead'&&mode==='dependency-enabled')?
  require('./workflow-fixture.cjs').suite(process.env.HOME,mode!=='test-fail'):undefined;
const options={root:process.cwd(),publicOnly:true,reviewDiff:true,route,catalog,driver,post,emit,tests};
const lead=side==='lead'?new Lead({...options,project:route.project,repo:route.repo,allow:mode==='dependency-enabled'?['codex','claude']:mode==='verify-enabled'?['codex']:[],
  automatic:false}):null;
const worker=side==='worker'?receiver(options):null;
async function handle(input){
  if(side==='desktop')return workflowCall(input,()=>true);
  if(input.op==='tick'){
    if(lead){
      lead.tick(true);await lead.idle();
      return lead.handle({op:'status'},()=>true);
    }
    const result=await worker.tick();
    await worker.idle();
    return result;
  }
  if(lead)return lead.handle(input,()=>true);
  throw Error('unexpected call');
}
async function loop(){
  for await(const row of createInterface({input:process.stdin})){
    if(row==='stop')break;
    try{const body=await handle(JSON.parse(row));emit({event:'answer',body,submits});}
    catch(e){emit({event:'answer',error:bridgeIssue(e),submits});}
  }
  await lead?.close();
  await worker?.stop().catch(()=>{});
}
loop().catch(e=>{emit({event:'fault',error:bridgeIssue(e)});process.exitCode=1;});
