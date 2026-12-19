'use strict';
const {check,only,digest}=require('../../packages/protocol/index.cjs');
const {runRoute,receipt}=require('../../plugins/vessel/bridge-vessel/node/vessel.cjs');
const {identity}=require('../../packages/session-core/identity.cjs');
const {Receiver}=require('../vessel/worker.cjs');
const {Book}=require('./store.cjs');
const {Project}=require('./project.cjs');
const verification=require('./verification.cjs');
const {ownId,hash,ticket,proof,goal,message,Evidence}=require('./contract.cjs');

async function peers(post,project,repo){
  const result=await post({op:'workflows'});
  only(result,['routes','ttl']);
  check(result.ttl===45&&Array.isArray(result.routes)&&result.routes.length<=64);
  const targets=[];
  const ids=new Set();
  for(const row of result.routes){
    only(row,['route','side','online','offer']);
    const route=runRoute(row.route);
    if(row.side!=='sender'||route.project!==project||route.repo!==repo)continue;
    const id='remote-'+route.to+'-'+route.source;
    check(!ids.has(id)&&typeof row.online==='boolean');
    ids.add(id);
    if(row.online)hash(row.offer);else check(row.offer===null);
    targets.push({id,route,offer:row.offer,local:false,device:route.to,source:route.source,ready:row.online});
  }
  return targets;
}
function action(post,target,cmd,spec){
  return post({op:'workflow',route:target.route,action:cmd,...(spec?{ticket:spec}:{})});
}
async function submit(post,target,id,spec,text){
  const answer=await action(post,target,{op:'submit',id:ownId(id),text:goal(text),offer:hash(target.offer)},ticket(spec));
  only(answer,['duplicate','receipt']);
  check(typeof answer.duplicate==='boolean');
  return receipt(answer.receipt,id);
}
async function query(post,target,id,spec){
  const result=await action(post,target,{op:'get',id:ownId(id)});
  only(result,['receipt','ticket','started','proof']);
  const {status}=receipt(result.receipt,id);
  check(digest(ticket(result.ticket))===digest(ticket(spec))&&typeof result.started==='boolean','mismatch');
  const started=result.started;
  if(status==='running'||status==='done')check(started,'mismatch');
  if(['queued','preparing','expired'].includes(status))check(!started,'mismatch');
  const report=status==='done'?proof(result.proof,spec.head):null;
  if(!report)check(result.proof===null,'mismatch');
  return {status,started,acknowledged:true,...(report?{proof:report}:{})};
}
async function cancel(post,target,id){
  const reply=await action(post,target,{op:'cancel',id:ownId(id)});
  check(receipt(reply,id).status==='cancelled','mismatch');
}
function binding(route,actor){return digest(['workflow-remote-v1',route,actor]);}

// The worker is explicitly started for one route. It has no management
// operations. The lead can only request read-only work in the pinned checkout.
class Assignment {
  constructor({root,catalog,route,reviewDiff,tests}){
    check(route.source!=='claude'||reviewDiff===true,'denied');
    const meta=catalog.find(m=>m.source===route.source);check(meta,'disabled');
    this.project=new Project(root,[identity(meta)]);
    this.tests=verification.configure(root,tests);
    this.book=new Book(digest(['workflow-remote',route]),false);
    this.route=route;
  }
  current(){this.project.check();}
  open(value,text){
    const spec=ticket(value);
    check(spec.role!=='edit','denied');
    if(spec.role==='verify')check(this.tests,'missing');
    this.project.require(spec.head);
    this.evidence=new Evidence();
    this.spec=spec;
    const diff=this.route.source==='claude'?this.project.diff(this.project.base,spec.head):null;
    return message(spec,text,diff);
  }
  bind(id,key){this.book.bind(id,key);}
  check(){this.project.require(this.spec.head);}
  collect(event){this.evidence.append(event.text);}
  start(id){
    this.check();
    if(this.spec.role==='verify'){
      check(!this.testing,'conflict');
      this.testing=verification.execute({config:this.tests,root:this.project.base.root,spec:this.spec,requestId:id,
        checkProject:()=>this.check()}).catch(()=>undefined);
    }
  }
  async complete(id,key,worker){
    const result=this.evidence.finish({spec:this.spec,key,actor:worker.scope,requestId:id},await this.testing);
    this.check();
    this.book.save(id,binding(this.route,worker.scope),result);
  }
  proof(id,worker){
    return this.book.evidence(id,binding(this.route,worker.scope))?.proof;
  }
  async reset(){
    await this.testing;
    this.testing=undefined;this.spec=null;this.evidence=null;
  }
  close(){this.book.close();}
}
function receiver(options){
  const flow=new Assignment(options);
  try{return new Receiver({...options,workflow:flow});}
  catch(e){flow.close();throw e;}
}
module.exports={peers,submit,query,cancel,receiver};
