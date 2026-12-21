'use strict';
// A local user authorizes exactly one public workspace, source and incoming
// route. The remote side never gets a Runtime, method name or local session key.
const fs=require('node:fs');
const path=require('node:path');
const os=require('node:os');
const {randomBytes}=require('node:crypto');
const {performance}=require('node:perf_hooks');
const {check,checkKey,only,digest,Fault}=require('../../packages/protocol/index.cjs');
const {identity,workspace,verifyBinding,scope}=require('../../packages/session-core/identity.cjs');
const {Runtime}=require('../local-runtime/runtime.cjs');
const {runRoute,receipt}=require('../../plugins/vessel/bridge-vessel/node/vessel.cjs');

const local=Object.freeze({origin:'local',authorized:true});
const nonce=()=>randomBytes(16).toString('hex');
const requestId=(id,kind)=>'vessel-v1-'+id+'-'+kind;
const stable=new Set(['done','unknown','cancelled','rejected']);
function outside(parent,child){
  const normalize=process.platform==='darwin'?p=>p.normalize('NFC').toLowerCase():p=>p;
  const rest=path.relative(normalize(parent),normalize(child));
  return rest==='..'||rest.startsWith('..'+path.sep)||path.isAbsolute(rest);
}
function publicWorkspace(root,owner){
  const project=workspace(root);
  const directory=project.root;
  const home=fs.realpathSync(os.homedir());
  const stat=fs.statSync(directory);
  check(!process.getuid||stat.uid===process.getuid(),'denied');
  check(outside(directory,home),'private');
  // An explicit native profile may have any name. Never accept it as the
  // execution workspace, its ancestor or a nested subdirectory.
  if(owner)check(outside(directory,owner.root)&&outside(owner.root,directory),'private');
  for(const dir of ['.local','.cache','Library','AppData']){
    check(outside(path.join(home,dir),directory),'private');
  }
  for(let at=directory;at!==path.dirname(at);at=path.dirname(at)){
    if(process.platform==='darwin'&&at==='/private'&&directory.startsWith('/private/var/'))continue;
    const name=path.basename(at).normalize('NFKC');
    check(!/(?:private[-_]?(?:repos?|projects?)|^private$|^git-priv$|台下|私有|■■|^\.(?:ssh|aws|git|gnupg|config|crush-runtime|codex|claude|gemini|zcode|dsh|kube|azure)$)/iu.test(name),'private');
    try{
      fs.lstatSync(path.join(at,'.crush-private'));
      throw new Fault('private');
    }catch(error){if(error.code!=='ENOENT')throw new Fault('private');}
    if(at===home)break;
  }
  return project;
}
function safePrompt(text,limit=8192){
  check(typeof text==='string'&&text.trim()&&text.isWellFormed()&&Buffer.byteLength(text)<=limit&&
    !/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff]/u.test(text));
}

// An operator on the execution device can check the existing journal while
// the vessel is unavailable. No transport, credential or engine is opened.
async function localReceipt({catalog,source,root,publicOnly,id}){
  check(publicOnly===true&&['codex','claude'].includes(source)&&typeof id==='string'&&/^[a-f0-9]{32}$/.test(id),'invalid');
  const meta=catalog.find(e=>e.source===source);
  check(meta,'disabled');
  const owner=identity(meta);
  const project=publicWorkspace(root,owner);
  const runtime=new Runtime({root:project.root,catalog,allow:[source],notify:()=>false,
    driver:()=>{throw new Fault('denied');}});
  async function get(kind){
    try{
      const receipt=await runtime.dispatch('operation/get',{source,requestId:requestId(id,kind)},local);
      check(receipt.kind===kind&&(stable.has(receipt.status)||['pending','reviewed'].includes(receipt.status)),'state');
      return receipt;
    }catch(error){
      if(error.kind==='missing')return null;
      if(error.kind==='conflict')throw new Fault('missing');
      throw error;
    }
  }
  try{
    const creation=await get('create')||await get('resume');
    check(creation,'missing');
    const turn=await get('send');
    check(!turn||turn.key===creation.key,'state');
    verifyBinding(meta,owner,project);
    check(publicWorkspace(project.root,owner).project===project.project,'mismatch');
    return {id,source,creation:creation.status,turn:turn?.status??null,
      ...(creation.key?{key:checkKey(creation.key)}:{})};
  }finally{await runtime.shutdown();}
}

class Receiver {
  #runtime;
  #meta;
  #owner;
  #project;
  #delivery;
  #workflow;
  #route;
  #worker;
  #post;
  #job;
  #current;
  #busy;
  #closing;
  #stopping=false;
  #lastCheck=0;
  #ready=false;
  #offer;
  #emit;
  constructor({root,route,publicOnly,catalog,driver,post,delivery,workflow,emit=()=>{}}){
    check(publicOnly===true&&typeof post==='function','denied');
    only(route,['from','to','project','repo','source']);
    this.#route=Object.freeze(runRoute(route));
    check(!workflow||!delivery,'denied');
    this.#workflow=workflow;
    this.#post=post;
    this.#emit=emit;
    const {source}=this.#route;
    this.#meta=catalog.find(e=>e.source===source);
    check(this.#meta,'disabled');
    this.#owner=identity(this.#meta);
    this.#project=publicWorkspace(root,this.#owner);
    if(delivery){
      check(digest(delivery.route)===digest(this.#route)&&/^[0-9a-f]{32}$/.test(delivery.stream),'mismatch');
      delivery.current();
      this.#delivery=delivery;
    }
    this.#worker=Object.freeze({instance:nonce(),scope:digest(['public-v1',scope(this.#owner,this.#project,false),this.#route,
      ...(workflow?.tests?[workflow.tests.sha256]:[])]),
      ...(delivery?{stream:delivery.stream}:{})});
    this.#runtime=new Runtime({root:this.#project.root,allow:[source],catalog,driver,
      notify:event=>{
        const job=this.#current;
        if(job?.used&&event.type==='message'&&event.turn===requestId(job.id,'send')&&event.key===job.key){
          if(job.message)delivery.collect(event);
          else workflow?.collect(event);
        }
        return false;
      },permit:options=>this.#authorize(options),
      ...(workflow?{beforeTurn:()=>{
        check(!this.#stopping&&this.#current?.used,'denied');
        workflow.start(this.#current.id);
      }}:{})});
  }
  #verify(){
    this.#delivery?.current();
    this.#workflow?.current();
    verifyBinding(this.#meta,this.#owner,this.#project);
    check(publicWorkspace(this.#project.root,this.#owner).project===this.#project.project,'mismatch');
  }
  #call(method,params){
    return this.#runtime.dispatch(method,{source:this.#route.source,...params},local);
  }
  #request(op,parameters={}){
    const {proof,...fields}=parameters;
    return this.#post({op:this.#workflow?'workflow':'run',route:this.#route,
      action:{op,worker:this.#worker,...fields},...(proof?{proof}:{})});
  }
  async #authorize({source,requestId:turn,text}){
    const job=this.#current;
    check(!this.#stopping&&job&&!job.used&&source===this.#route.source&&
      turn===requestId(job.id,'send')&&job.hash===digest(text),'denied');
    this.#verify();
    this.#workflow?.check();
    job.used=true;
    const start=performance.now(),wall=Date.now();
    const result=receipt(await this.#request('start',{id:job.id,...(job.message?{text}:{})}),job.id);
    check(result.status==='running'&&!this.#stopping&&this.#current===job&&performance.now()-start<5500&&
      Date.now()>=wall&&Date.now()-wall<5500,'denied');
    this.#verify();
  }
  async #operation(id,kind){
    try{
      const row=await this.#call('operation/get',{requestId:requestId(id,kind)});
      check(row.kind===kind,'conflict');
      return row;
    }catch(error){if(error.kind==='missing')return null;throw error;}
  }
  async #outcome(id){
    // Check the durable turn first. A create acknowledgement is not a turn.
    const sent=await this.#operation(id,'send');
    if(sent)return sent.status==='pending'?null:stable.has(sent.status)?sent.status:'unknown';
    const opened=await this.#operation(id,'create')||await this.#operation(id,'resume');
    return opened?.status==='pending'?null:opened?.status==='rejected'?'rejected':'unknown';
  }
  async #finish(id,status){
    if(status===null)return;
    const proof=status==='done'?this.#workflow?.proof(id,this.#worker):null;
    if(this.#workflow&&status==='done'&&!proof)status='unknown';
    const answer=status==='done'?this.#delivery?.answer(id):null;
    const row=receipt(await this.#request('finish',{id,status,...(answer?{answer}:{}),...(proof?{proof}:{})}),id);
    check(row.status===status,'mismatch');
    this.#emit({event:'receipt',id,status});
  }
  async #process(next){
    const {id,status}=next;
    if(status!=='queued')return this.#finish(id,await this.#outcome(id));
    // A vessel restored from an older backup cannot recreate local work.
    const prior=await this.#operation(id,'send')||await this.#operation(id,'create')||await this.#operation(id,'resume');
    if(this.#stopping)return;
    this.#verify();
    const job=await this.#request('claim',{id});
    only(job,this.#workflow?['receipt','text','ticket']:this.#delivery?['receipt','text','message']:['receipt','text']);
    check(receipt(job.receipt,id).status==='preparing','mismatch');
    if(prior)return this.#finish(id,'unknown');
    const message=Object.hasOwn(job,'message');
    check(message!==Object.hasOwn(job,'text'),'invalid');
    let key,refused=false;
    try{
      check(!this.#stopping,'denied');
      this.#verify();
      const {text,previous:parent}=message?this.#delivery.accept(id,this.#offer,job.message)
        :this.#workflow?{text:this.#workflow.open(job.ticket,job.text)}:job;
      safePrompt(text,this.#workflow?65536:8192);
      this.#current={id,hash:digest(text),used:false,message};
      let previous;
      if(parent){
        const row=await this.#operation(parent,'send');
        check(row?.status==='done'&&row.key,'mismatch');
        previous=checkKey(row.key);
      }
      const opened=previous?await this.#call('session/resume',{requestId:requestId(id,'resume'),key:previous})
        :await this.#call('session/create',{requestId:requestId(id,'create')});
      check(opened.status==='done'&&!opened.duplicate&&opened.key,'conflict');
      this.#current.key=key=opened.key;
      this.#workflow?.bind(id,key);
      check(!this.#stopping&&(!previous||previous===key),'denied');
      const turn=await this.#call('turn/send',{key,requestId:requestId(id,'send'),text,write:false});
      if(turn.status==='done'&&!turn.duplicate){
        if(message){this.#verify();this.#delivery.complete(id,this.#project);}
        if(this.#workflow)await this.#workflow.complete(id,key,this.#worker);
      }
    }catch(error){
      // The workflow barrier cannot be crossed until the exact checkout
      // passes validation and this job has requested start authorization.
      if(this.#workflow&&!this.#current?.used)refused=true;
      // Only the local journal can decide whether execution crossed the dispatch
      // boundary. Never transmit exception strings, login details or driver output.
      if(['login','disabled','unavailable','integrity'].includes(error?.kind))this.#lastCheck=0;
    }finally{
      this.#current=undefined;
      this.#delivery?.reset();
      if(this.#workflow)await this.#workflow.reset();
      if(key)await this.#runtime.dispatch('session/close',{key},local).catch(()=>{});
    }
    await this.#finish(id,refused?'rejected':await this.#outcome(id));
  }
  async #pump(){
    this.#verify();
    if(!this.#job&&(!this.#lastCheck||performance.now()-this.#lastCheck>=30_000)){
      const info=await this.#call('adapter/inspect',{}).catch(()=>null);
      this.#ready=!!(info?.auth==='confirmed'&&info.available&&info.capabilities.create&&info.capabilities.send);
      this.#lastCheck=performance.now();
    }
    if(this.#stopping)return;
    const result=await this.#request('pulse',{ready:this.#ready,...(this.#offer?{previous:this.#offer}:{})});
    only(result,['offer','next']);
    check(typeof result.offer==='string'&&/^[a-f0-9]{64}$/.test(result.offer),'invalid');
    if(this.#offer)check(this.#offer===result.offer,'stale');
    this.#offer=result.offer;
    const next=result.next===null?null:receipt(result.next);
    if(next)check(['queued','preparing','running'].includes(next.status)&&
      (this.#ready||next.status!=='queued'),'invalid');
    if(!this.#stopping&&!this.#job&&next){
      const started=this.#process(next);
      this.#job=started.catch(()=>{this.#emit({event:'reconcile',id:next.id});})
        .finally(()=>{this.#job=undefined;});
    }
    return {ready:this.#ready,busy:!!this.#job};
  }
  tick(){
    check(!this.#stopping,'disabled');
    if(!this.#busy)this.#busy=this.#pump().finally(()=>{this.#busy=undefined;});
    return this.#busy;
  }
  async idle(){await this.#busy;await this.#job;}
  stop(){
    if(!this.#closing){
      this.#stopping=true;
      this.#closing=(async()=>{
        try{
          await this.#busy?.catch(()=>{});
          // Withdraw admission now, even if a native turn will run for hours.
          // A final receipt that cannot be delivered is queried on the next start.
          if(this.#offer&&this.#job)await this.#request('pulse',{ready:false,previous:this.#offer}).catch(()=>{});
          await this.#job;
          if(this.#offer)await this.#request('stop');
        }finally{try{await this.#runtime.shutdown();}finally{this.#delivery?.close();this.#workflow?.close();}}
      })();
    }
    return this.#closing;
  }
}
module.exports={Receiver,localReceipt,publicWorkspace,requestId};
