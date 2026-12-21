'use strict';
const {randomUUID}=require('node:crypto');
const {VERSION,Fault,check,only,id,checkKey,digest}=require('../../packages/protocol/index.cjs');
const {Approvals,assertLocal,exposure,writeMode}=require('../../packages/permissions/index.cjs');
const {Journal,DRAFT_LIMIT}=require('../../packages/session-core/index.cjs');
const {identity,workspace,verifyBinding,scope}=require('../../packages/session-core/identity.cjs');
const {Registry}=require('../../packages/plugin-sdk/index.cjs');
const {AgentAdapter}=require('../../packages/agent-core/index.cjs');

function selection(text){
  check(typeof text==='string'&&text.trim().length>0&&Buffer.byteLength(text)<=65536&&!text.includes('\0'));
  return Array.from(text).length;
}

class Runtime{
  #sessions=new Map();
  #proposals=new Map();
  #draftWrites;
  #attachment=0;
  #authorized=new Map();
  #owners=new Map();
  #starting=0;
  #closed=false;
  #permit;
  #beforeTurn;
  constructor({catalog,driver,root,allow,notify,allowWrite=false,privateWorkspace=false,permit,beforeTurn}){
    // Installed only by an in-process consumer, never deserialized from RPC.
    if(beforeTurn!==undefined){
      check(typeof beforeTurn==='function'&&!privateWorkspace,'denied');
      this.#beforeTurn=beforeTurn;
    }
    this.project=workspace(root);
    this.isPrivate=privateWorkspace;
    this.allowWrite=allowWrite;
    this.notify=notify;
    // Only a trusted, locally started consumer can install a dispatch barrier.
    // It is never selected through JSON-RPC or an engine response.
    if(permit!==undefined){
      check(typeof permit==='function'&&!allowWrite&&!privateWorkspace&&allow.length===1&&
        ['codex','claude'].includes(allow[0]),'denied');
      this.#permit=permit;
    }
    this.approvals=new Approvals(event=>{
      // A native process may ask after stop() cancelled the previous prompts.
      // Approvals.offer treats a failed authorization check as a denial.
      this.#verifyApproval(this.#active(event.key));
      return notify(event);
    });
    this.registry=new Registry(catalog,allow,meta=>new AgentAdapter({
      meta,driver:driver(meta,this.project),journal:this.journal,project:this.project,
      approvals:this.approvals,notify,allowWrite,
    }));
    for(const source of allow){
      if(exposure(source).private)check(privateWorkspace,'private');
      this.#authorized.set(source,this.registry.get(source));
    }
    this.journal=new Journal();
  }
  #context(source,receipt=false){
    const meta=receipt?this.#authorized.get(id(source)):this.registry.get(source);
    check(meta&&(receipt||this.registry.enabled(source)),'disabled');
    const visibility=exposure(source,{privateWorkspace:this.isPrivate});
    check(!visibility.private||this.isPrivate,'private');
    const owner=this.#owners.get(source)??identity(meta);
    verifyBinding(meta,owner,this.project);
    this.#owners.set(source,owner);
    return {meta,owner,visibility,bound:scope(owner,this.project,visibility.private)};
  }
  #active(key){
    const session=this.#sessions.get(checkKey(key));
    check(session&&!session.closing,'missing');
    return session;
  }
  #verify(session){
    check(!this.#closed&&this.registry.enabled(session.meta.source)&&!session.closing,'disabled');
    verifyBinding(session.meta,session.owner,this.project);
  }
  #verifyApproval(session){
    check(!this.#closed&&!session.closing&&!session.lost&&
      this.registry.permitsApproval(session.meta),'disabled');
    check(session.busy,'stale');
    verifyBinding(session.meta,session.owner,this.project);
  }
  #forget(key){
    for(const [token,proposal]of this.#proposals){
      if(proposal.from===key||proposal.to===key){
        clearTimeout(proposal.timer);this.#proposals.delete(token);
      }
    }
  }
  async #close(session){
    if(session.closing)return session.closing;
    const {adapter,channel,key,release}=session;
    this.#forget(key);
    this.approvals.cancel(key);
    session.closing=Promise.resolve().then(()=>adapter.close(channel)).finally(()=>{
      try{this.journal.release(key);}
      finally{this.#sessions.delete(key);release();}
    });
    return session.closing;
  }
  async #inspect(source){
    if(exposure(source).private)check(this.isPrivate,'private');
    const {meta,owner}=this.#context(source);
    const ref=this.registry.retain(source);
    try{
      const report=await ref.adapter.diagnostics();
      check(this.registry.enabled(source),'disabled');
      verifyBinding(meta,owner,this.project);
      return report;
    }finally{ref.release();}
  }
  async #open(kind,p){
    only(p,kind==='create'?['source','requestId']:['source','requestId','key']);
    const {source,requestId}=p;
    const ctx=this.#context(source);
    const resume=kind==='resume';
    const original=resume?checkKey(p.key):null;
    const signature=digest([id(requestId),kind,ctx.bound,original]);
    const duplicate=this.journal.find(requestId,ctx.bound,signature);
    if(duplicate)return duplicate;
    check(this.#sessions.size+this.#starting<24,'overflow');
    const {adapter,release}=this.registry.retain(source);
    this.#starting++;
    let key,channel,unpin,pending=false,retained=false,sent=false;
    const beforeOpen=()=>{
      check(!this.#closed&&this.registry.enabled(source),'disabled');
      verifyBinding(ctx.meta,ctx.owner,this.project);
      sent=true;
    };
    try{
      let native;
      if(resume){
        native=this.journal.resolve(original,ctx.bound).native;
        key=this.journal.claim(ctx.owner,this.project,native,ctx.visibility.private);
        check(key===original,'mismatch');
      }else unpin=this.journal.pin(this.project);
      const record=this.journal.begin({requestId,bound:ctx.bound,kind,key:original,signature});
      if(record.duplicate)return record;
      pending=true;
      const reserved=resume&&this.journal.resolve(key,ctx.bound).firstMessagePending===true;
      channel=await (resume?adapter.resumeSession(native,{reserved,beforeOpen}):adapter.createSession(beforeOpen));
      check(!this.#closed&&this.registry.enabled(source),'disabled');
      verifyBinding(ctx.meta,ctx.owner,this.project);
      if(resume)check(channel.native===native,'mismatch');
      else key=this.journal.claim(ctx.owner,this.project,channel.native,ctx.visibility.private,
        {reserved:channel.reserved===true,fresh:true});
      const session={...ctx,key,adapter,channel,release,busy:false,closing:null};
      check(!this.#sessions.has(key),'occupied');
      const result=this.journal.finish(requestId,'done',key);
      pending=false;
      this.#sessions.set(key,session);retained=true;
      channel.onGone=()=>{
        this.approvals.cancel(key);
        session.lost=true;
        if(!session.busy)void this.#close(session).catch(()=>{});
        this.notify({type:'disconnected',key});
      };
      return result;
    }catch(error){
      const unknown=!!channel||(!resume&&sent&&['disconnected','timeout','invalid','overflow','mismatch','unknown'].includes(error?.kind));
      if(pending&&!this.#closed)this.journal.finish(requestId,unknown?'unknown':'rejected');
      throw unknown?new Fault('unknown'):error;
    }finally{
      this.#starting--;
      unpin?.();
      if(!retained){
        try{
          if(channel)await adapter.close(channel);
          if(key&&!this.#closed)this.journal.release(key);
        }finally{release();}
      }
    }
  }
  async #send(p,kind='send',confirm,draftHash){
    only(p,['source','key','requestId','text','write','model']);
    const {source,key,requestId,text,write=false,model}=p;
    check(typeof text==='string'&&text.trim().length>0&&!text.includes('\0')&&Buffer.byteLength(text)<=256*1024);
    check(typeof write==='boolean'&&(model===undefined||(typeof model==='string'&&model.length<=180)));
    const {bound}=this.#context(source);
    const signature=draftHash??digest([id(requestId),kind,bound,checkKey(key),text,write,model??null]);
    const duplicate=this.journal.find(requestId,bound,signature);
    if(draftHash)check(duplicate?.status==='draft'&&duplicate.key===key,'stale');
    else if(duplicate)return duplicate;
    const s=this.#active(key);
    this.#verify(s);
    check(s.meta.source===source&&s.bound===bound,'mismatch');
    check(!s.busy,'occupied');
    writeMode({source,allowWrite:this.allowWrite,write});
    const operation=this.journal.begin({requestId,bound,kind,key,signature,draft:!!draftHash});
    if(operation.duplicate)return operation;
    s.busy=true;
    let unknown=false,dispatched=false;
    try{
      const permit=this.#permit?async()=>{
        this.#verify(s);
        check(kind==='send'&&!write&&model===undefined,'denied');
        await this.#permit({source,requestId,text});
      }:undefined;
      const status=await s.adapter.send(s.channel,{key,requestId,text,write,model,permit,strict:!!this.#beforeTurn,beforeDispatch:()=>{
        this.#verify(s);
        confirm?.();
        this.#beforeTurn?.({source,key,requestId,text,write});
        if(s.channel.reserved){
          this.journal.consumeReservation(key);
          s.channel.reserved=false;
        }
        dispatched=true;
      }});
      return this.journal.finish(requestId,status);
    }catch(error){
      unknown=dispatched||error?.kind==='unknown';
      if(!this.#closed)this.journal.finish(requestId,unknown?'unknown':'rejected');
      throw unknown?new Fault('unknown'):error;
    }finally{
      s.busy=false;
      if(unknown||s.lost||!this.registry.enabled(source)||s.closing||this.#closed)await this.#close(s);
    }
  }
  async #stop(source,action){
    const result=this.registry.stop(source,action);
    for(const s of this.#sessions.values()){
      if(s.meta.source!==source)continue;
      this.#forget(s.key);
      this.approvals.cancel(s.key);
      if(!s.busy)await this.#close(s);
    }
    return this.registry.list().find(e=>e.source===source)?.active?result:{status:action==='remove'?'removed':'disabled'};
  }
  // Keep only reservation metadata for this turn of the event loop. No text,
  // approval or driver action is retained. A different method is a barrier.
  #saveDraft(item,receipt){
    return new Promise((resolve,reject)=>{
      const pending=this.#draftWrites??=[];
      pending.push({item,receipt,resolve,reject});
      if(pending.length===1)queueMicrotask(()=>{
        if(this.#draftWrites===pending)this.#flushDrafts();
      });
      if(pending.length===DRAFT_LIMIT)this.#flushDrafts();
    });
  }
  #flushDrafts(){
    const pending=this.#draftWrites;
    if(!pending)return;
    this.#draftWrites=undefined;
    try{
      const results=this.journal.saveDrafts(pending.map(row=>row.item),index=>{
        const {item,receipt}=pending[index];
        // The profile may have changed while waiting for the database lock.
        check(this.#context(receipt.from).bound===item.fromBound&&
          this.#context(receipt.to).bound===item.bound,'mismatch');
      });
      for(const [index,result]of results.entries()){
        const row=pending[index];
        if(result instanceof Fault)row.reject(result);
        else row.resolve({...result,...row.receipt});
      }
    }catch(error){
      for(const row of pending)row.reject(error);
    }
  }
  #draft(p,save){
    only(p,['source','target','from','to','text','requestId']);
    const {source,target,from,to,text,requestId}=p;
    const a=this.#context(source),b=this.#context(target);
    check(a.visibility.handoff&&b.visibility.handoff,'private');
    check(source!==target,'denied');
    const characters=selection(text);
    const hash=digest(['handoff-draft-v1',id(requestId),a.bound,checkKey(from),b.bound,checkKey(to),text]);
    if(save){
      return this.#saveDraft({requestId,from,fromBound:a.bound,key:to,bound:b.bound,signature:hash},
        {requestId,hash,from:source,to:target,characters});
    }
    const record=this.journal.find(requestId,b.bound,hash);
    check(record?.status==='draft'&&record.kind==='handoff'&&record.key===to,'stale');
    return this.#prepare({from,to,text},{requestId,hash,expires:record.expires});
  }
  #prepare(p,draft){
    only(p,['from','to','text']);
    const {from,to,text}=p;
    const a=this.#active(from),b=this.#active(to);
    this.#verify(a);this.#verify(b);
    check(a.visibility.handoff&&b.visibility.handoff,'private');
    check(a.meta.source!==b.meta.source&&!a.busy&&!b.busy,'denied');
    const characters=selection(text);
    check(this.#proposals.size<8,'overflow');
    const now=Date.now(),expires=Math.min(now+90000,draft?.expires??Infinity);
    check(expires>now,'stale');
    const token=randomUUID(),hash=draft?.hash??digest([from,to,text]);
    const timer=setTimeout(()=>this.#proposals.delete(token),expires-now);timer.unref();
    this.#proposals.set(token,{from,to,text,hash,timer,expires,draft});
    return {token,hash,from:a.meta.source,to:b.meta.source,characters,expires,
      ...(draft?{requestId:draft.requestId}:{})};
  }
  #handoff(p){
    only(p,['token','hash','confirmed','requestId']);
    const item=this.#proposals.get(id(p.token));
    check(item&&Date.now()<item.expires,'stale');
    check(p.confirmed===true&&item.hash===p.hash&&(!item.draft||item.draft.requestId===p.requestId),'denied');
    this.#proposals.delete(p.token);clearTimeout(item.timer);
    const source=this.#active(item.from),target=this.#active(item.to),attachment=this.#attachment;
    this.#verify(source);this.#verify(target);
    return this.#send({key:target.key,source:target.meta.source,requestId:p.requestId,text:item.text},'handoff',()=>{
      check(attachment===this.#attachment&&this.#active(item.from)===source&&!source.busy&&Date.now()<item.expires,'stale');
      this.#verify(source);
    },item.draft?.hash);
  }
  async dispatch(method,p,context){
    assertLocal(context);
    check(!this.#closed,'disconnected');
    if(method!=='handoff/save')this.#flushDrafts();
    switch(method){
      case 'runtime/list':
        only(p,[]);return {protocol:VERSION,private:this.isPrivate,adapters:this.registry.list()};
      case 'runtime/plugins':
        only(p,[]);return {protocol:VERSION,plugins:this.registry.describe()};
      case 'runtime/status':
        only(p,[]);return {sessions:this.#sessions.size,starting:this.#starting,approvals:this.approvals.pending,
          projectBusy:this.journal.projectBusy(this.project)};
      case 'adapter/inspect':only(p,['source']);return this.#inspect(p.source);
      case 'adapter/enable':only(p,['source']);return this.registry.enable(p.source);
      case 'adapter/disable':case 'adapter/remove':
        only(p,['source']);return this.#stop(p.source,method.split('/')[1]);
      case 'session/create':return this.#open('create',p);
      case 'session/resume':return this.#open('resume',p);
      case 'session/list':{
        only(p,['source','limit','before']);
        const {bound}=this.#context(p.source,true);
        if(!this.registry.enabled(p.source))return {sessions:this.journal.list(bound,{limit:p.limit,before:p.before})};
        const ref=this.registry.retain(p.source);
        try{return {sessions:ref.adapter.listSessions(bound,{limit:p.limit,before:p.before})};}
        finally{ref.release();}
      }
      case 'session/close':{
        only(p,['key']);const session=this.#active(p.key);
        check(!session.busy,'occupied');
        await this.#close(session);
        return {status:'closed'};
      }
      case 'operation/get':{
        only(p,['source','requestId']);
        const record=this.journal.find(p.requestId,this.#context(p.source,true).bound);
        check(record,'missing');return record;
      }
      case 'session/review':{
        only(p,['source','key','confirmed','updated']);
        const {bound,meta,owner}=this.#context(p.source);
        check(this.registry.enabled(p.source),'disabled');
        check(Number.isSafeInteger(p.updated),'invalid');
        return this.journal.review(p.key,bound,p.confirmed,p.updated,()=>verifyBinding(meta,owner,this.project));
      }
      case 'turn/send':return this.#send(p);
      case 'turn/interrupt':{
        only(p,['key','turn']);const s=this.#active(p.key);
        await s.adapter.interrupt(s.channel,id(p.turn));return {status:'interrupting'};
      }
      case 'approval/decide':{
        only(p,['key','turn','token','allow']);const s=this.#active(p.key);
        try{this.#verifyApproval(s);}
        catch(error){this.approvals.cancel(s.key);throw error;}
        return s.adapter.approve(s.channel,p,()=>this.#verifyApproval(s));
      }
      case 'handoff/save':return this.#draft(p,true);
      case 'handoff/restore':return this.#draft(p,false);
      case 'handoff/discard':{
        only(p,['source','requestId']);
        return this.journal.discardDraft(p.requestId,this.#context(p.source,true).bound);
      }
      case 'handoff/prepare':return this.#prepare(p);
      case 'handoff/confirm':return this.#handoff(p);
      case 'handoff/cancel':{
        only(p,['token']);const proposal=this.#proposals.get(id(p.token));
        check(proposal,'stale');clearTimeout(proposal.timer);this.#proposals.delete(p.token);
        return {status:'cancelled'};
      }
      default:throw new Fault('unsupported');
    }
  }
  detach(){
    this.#attachment++;
    const pending=this.#draftWrites;
    this.#draftWrites=undefined;
    if(pending)for(const row of pending)row.reject(new Fault('disconnected'));
    this.approvals.cancel();
    for(const item of this.#proposals.values())clearTimeout(item.timer);
    this.#proposals.clear();
  }
  async shutdown(){
    if(this.#closed)return;
    this.#closed=true;this.detach();
    await Promise.allSettled([...this.#sessions.values()].map(s=>this.#close(s)));
    this.journal.close();
  }
}
module.exports={Runtime};
