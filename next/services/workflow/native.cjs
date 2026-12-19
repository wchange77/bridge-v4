'use strict';
const {check,Fault,digest}=require('../../packages/protocol/index.cjs');
const {identity,verifyBinding}=require('../../packages/session-core/identity.cjs');
const {Runtime}=require('../local-runtime/runtime.cjs');
const verification=require('./verification.cjs');
const {ownId,message,Evidence,proof,bridgeIssue}=require('./contract.cjs');

const local=Object.freeze({origin:'local',authorized:true});
const request=(id,method)=>'flow-v1-'+ownId(id)+'-'+method;
const unsupported=()=>{throw new Fault('denied');};
function principal(meta){
  const owner=identity(meta);
  return {owner,actor:digest(['workflow-local-v1',owner.device,owner.source,owner.tag])};
}
function settings(options,source,root){
  const {catalog,driver,allow,allowEdits=false}=options;
  check(allow.includes(source)&&['codex','claude'].includes(source),'disabled');
  return {catalog,driver,root,allow:[source],allowWrite:allowEdits&&source==='codex',notify:()=>false};
}
async function discover(options,source){
  const result={id:'local-'+source,local:true,source,device:'local',ready:false,write:false,
    testSuite:options.tests?.sha256??null};
  let runtime;
  try{
    const meta=options.catalog.find(m=>m.source===source);
    check(meta,'disabled');
    const {owner,actor}=principal(meta);
    const base=options.project.base;
    verifyBinding(meta,owner,base);
    runtime=new Runtime(settings(options,source,base.root));
    const info=await runtime.dispatch('adapter/inspect',{source},local);
    verifyBinding(meta,owner,base);
    check(info.auth==='confirmed','login');
    check(info.available&&info.capabilities.create&&info.capabilities.send,'unsupported');
    return {...result,actor,ready:true,write:info.capabilities.workspaceWrite===true};
  }catch(error){return {...result,issue:bridgeIssue(error)};}
  finally{await runtime?.shutdown();}
}
function prepare({options,attempt,spec,workspace}){
  const {target,id}=attempt;
  const {source}=target;
  const meta=options.catalog.find(m=>m.source===source);
  check(meta&&target.local,'disabled');
  const {owner,actor}=principal(meta);
  const verify=()=>{
    check(target.actor===actor,'mismatch');
    verifyBinding(meta,owner,workspace);
  };
  verify();
  const binding=digest(['workflow-task-v1',spec,workspace.project,actor,id]);
  return {source,actor,verify,binding,config:settings(options,source,workspace.root)};
}
async function execute(context){
  const {book,attempt,spec,text,guard}=context;
  const {id}=attempt;
  let key,started=false,runtime,testing;
  try{
    guard('opening');
    if(spec.role==='verify'){
      check(context.options.tests,'missing');
      check(attempt.target.testSuite===context.options.tests.sha256,'mismatch');
    }
    const {source,actor,verify,binding,config}=prepare(context);
    const write=spec.role==='edit';
    check(!write||config.allowWrite,'denied');
    const diff=source==='claude'?context.options.project.diff(context.workspace,spec.head):null;
    const collect=new Evidence(),prompt=message(spec,text,diff),turn=request(id,'send');
    runtime=new Runtime({...config,
      notify:event=>{
        if(started&&event.type==='message'&&event.turn===turn&&event.key===key)collect.append(event.text);
        // This service has no authority to answer escalation prompts.
        return false;
      },
      beforeTurn:job=>{
        check(!started&&job.source===source&&job.key===key&&job.requestId===turn&&
          job.text===prompt&&job.write===write,'denied');
        verify();
        guard('start');
        started=true;
        if(spec.role==='verify')testing=verification.execute({
          config:context.options.tests,root:context.workspace.root,spec,requestId:id,
          checkProject:()=>{verify();guard('complete');},
        }).catch(()=>undefined);
      },
    });
    const opened=await runtime.dispatch('session/create',{source,requestId:request(id,'create')},local);
    check(opened.status==='done'&&!opened.duplicate&&opened.key,'conflict');
    key=opened.key;
    book.bind(id,key);
    verify();
    const reply=await runtime.dispatch('turn/send',{source,key,requestId:turn,text:prompt,write},local);
    check(started&&!reply.duplicate,'unknown');
    if(reply.status==='cancelled')return {status:'cancelled',started};
    check(reply.status==='done','unknown');
    verify();
    guard('complete');
    const result=collect.finish({spec,key,actor,requestId:id},await testing);
    verify();
    guard('complete');
    book.save(id,binding,result);
    return {status:'done',started,...result};
  }catch(error){
    // No turn can be created by this code before the durable start barrier.
    return {status:started?'unknown':'rejected',issue:bridgeIssue(error),started};
  }finally{
    await testing;
    if(key)await runtime.dispatch('session/close',{key},local).catch(()=>{});
    await runtime?.shutdown();
  }
}
async function recover(context){
  const {book,attempt,spec}=context;
  const {source,actor,binding,config,verify}=prepare(context);
  const runtime=new Runtime({...config,driver:unsupported,allowWrite:false});
  try{
    let row;
    try{
      row=await runtime.dispatch('operation/get',{source,requestId:request(attempt.id,'send')},local);
    }catch(error){if(error.kind!=='missing')throw error;}
    verify();
    if(!attempt.started&&(!row||row.status==='rejected'))return {status:'rejected',started:false};
    check(row?.kind==='send'&&attempt.started,'unknown');
    if(row.status==='cancelled')return {status:'cancelled',started:true};
    const saved=book.evidence(attempt.id,binding);
    check(row.status==='done'&&saved,'unknown');
    const item=proof(saved.proof,spec.head);
    check(item.actor===actor&&item.session===digest(['workflow-session-v1',row.key]),'mismatch');
    return {status:'done',started:true,proof:item,summary:saved.summary};
  }finally{await runtime.shutdown();}
}
module.exports={discover,execute,recover,request};
