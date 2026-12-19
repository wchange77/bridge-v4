'use strict';
const {check,only,Fault,digest}=require('../../packages/protocol/index.cjs');
const {receipt}=require('../../plugins/vessel/bridge-vessel/node/vessel.cjs');
const {channels,nonce,validId,validHash,publicText}=require('./room.cjs');
const {Ledger}=require('./ledger.cjs');
const {SharedView}=require('../../packages/plugin-sdk/shared-view.cjs');
const manifest=require('./manifest.json');

const roles=['view','read','send'];
const pending=new Set(['queued','preparing','running','unknown']);
const eventPattern=/^[a-zA-Z0-9_.:-]{1,192}$/;
function codeOf(error){
  const code=error?.kind??error?.message;
  return ['invalid','stale','denied','connection','timeout','unavailable','mismatch','private','integrity','overflow',
    'unknown','cancelled','conflict','occupied','missing','state','disabled','unsupported','transport'].includes(code)
    ?code:'unavailable';
}
function checkedReceipt(data,id){
  try{return receipt(data,id);}catch{throw new Fault('integrity');}
}
function validCursor(value){return Number.isSafeInteger(value)&&value>=0;}
function active(lease){
  return lease.until>Date.now()&&lease.created<=Date.now()&&lease.disposed!==true;
}
class Gateway{
  #room;
  #post;
  #ledger;
  #status;
  #epoch;
  #closed=false;
  #drafts=new Map();
  #submitting=new Map();
  #unverified=new WeakMap();
  #leases=new Set();
  #timer;
  constructor(room,post){
    room.current();
    check(typeof post==='function');
    this.#room=room;
    this.#post=post;
    this.#status=new SharedView(manifest,{
      id:'crush-messages',capability:'query-receipt',
      authenticate:lease=>{
        this.assert(lease);
        return ['desktop','mobile'].includes(lease.via)?lease.via:'im';
      },
      load:()=>this.#head(),project:(lease,head)=>this.#state(lease,head),
    });
    this.#ledger=new Ledger();
    this.#timer=setInterval(()=>this.#prune(),10000);
    this.#timer.unref();
  }
  #prune(){
    for(const [key,d] of this.#drafts)if(!active(d)||!active(d.lease))this.#drafts.delete(key);
    for(const lease of this.#leases)if(!active(lease))void this.revoke(lease);
  }
  #live(){
    check(!this.#closed,'disabled');
    this.#room.current();
  }
  async #request(action){
    this.#live();
    const write=action.op==='post'||action.op==='cancel';
    if(write)this.#status.invalidate();
    try{
      const data=await this.#post({op:'run',route:this.#room.route,action});
      this.#live();
      return data;
    }finally{if(write)this.#status.invalidate();}
  }
  #scope(data){
    check(data?.stream===this.#room.stream&&validHash(data.epoch),'integrity');
    check(!this.#epoch||this.#epoch===data.epoch,'stale');
    this.#epoch=data.epoch;
  }
  async #head(){
    const data=await this.#request({op:'stream',stream:this.#room.stream});
    this.#scope(data);
    check((data.offer===null||validHash(data.offer))&&(data.previous===null||validId(data.previous)),'integrity');
    const hold=data.hold===null?null:checkedReceipt(data.hold);
    check(!hold||(pending.has(hold.status)&&data.previous===null),'integrity');
    return {hold,offer:data.offer,previous:data.previous};
  }
  async start(){await this.#head();return this;}
  grant({via,actor,role,ttl=3600000}){
    this.#live();
    this.#prune();
    check(this.#epoch&&this.#leases.size<64&&channels.includes(via)&&roles.includes(role)&&validHash(actor),'denied');
    check(Number.isInteger(ttl)&&ttl>0&&ttl<=24*3600000);
    const created=Date.now();
    const lease=Object.freeze({via,actor,role,created,until:created+ttl});
    this.#status.detach();
    this.#leases.add(lease);
    if(role==='send')this.#unverified.set(lease,new Set());
    return lease;
  }
  assert(lease){
    this.#live();
    check(this.#leases.has(lease)&&active(lease),'denied');
  }
  epochFor(lease){this.assert(lease);return this.#epoch;}
  async revoke(lease){
    if(!this.#leases.delete(lease))return 'closed';
    for(const [ticket,d] of this.#drafts)if(d.lease===lease)this.#drafts.delete(ticket);
    if(lease.role!=='send')return 'closed';
    // A post can reach the vessel after this queue lookup. Revoke access
    // immediately, but never report a clean disconnect for an unseen post.
    const unseen=new Set(this.#unverified.get(lease));
    try{
      const {hold}=await this.#head();
      if(!hold||!this.#ledger.owns(hold.id,lease.actor,this.#epoch))
        return unseen.size?'unconfirmed':'closed';
      unseen.delete(hold.id);
      const queued=['queued','preparing'].includes(hold.status);
      if(queued)await this.#cancel(hold.id);
      if(unseen.size)return 'unconfirmed';
      return queued?'cancelled':'dispatched';
    }catch{return 'unconfirmed';}
  }
  #version(lease){return digest(['crush-view',this.#room.stream,this.#epoch,lease.role]);}
  #state(lease,head){
    const {project,repo,source,to}=this.#room.route;
    return {version:this.#version(lease),project,repo,source,to,
      role:lease.role,online:!!head.offer,hold:head.hold,previous:head.previous};
  }
  #unpack(item,lease,id){
    const row=checkedReceipt(item?.receipt,id);
    check(validCursor(item.cursor)&&item.cursor>0&&(item.previous===null||validId(item.previous)),'integrity');
    const view={...row,cursor:item.cursor};
    if(lease.role==='view')return view;
    const ctx={id:row.id,epoch:this.#epoch,previous:item.previous,copy:item.copy};
    const data=this.#room.openMessage(ctx);
    let answer=null;
    if(item.answer!==null){
      check(row.status==='done'&&data.reply,'integrity');
      answer=this.#room.openAnswer(ctx,item.answer);
    }
    this.#unverified.get(lease)?.delete(row.id);
    const cancel=lease.role==='send'&&['queued','preparing'].includes(row.status)&&
      this.#ledger.owns(row.id,lease.actor,this.#epoch);
    return {...view,via:data.via,text:data.text,answer,...(cancel?{cancel:true}:{})};
  }
  async #sync(lease,input,current){
    only(input,['op','after','version']);
    check(validCursor(input.after));
    const verify=this.#status.guard(lease,current);
    const state=await this.#status.read(lease,current);
    check(input.version===state.version||(input.after===0&&input.version===undefined),'stale');
    verify();
    const data=await this.#request({op:'sync',stream:this.#room.stream,after:input.after});
    verify();
    this.#scope(data);
    check(Array.isArray(data.items)&&data.items.length<=12&&typeof data.more==='boolean'&&
      (!data.more||data.items.length===12),'integrity');
    let after=input.after;
    const seen=new Set();
    const items=data.items.map(item=>{
      const result=this.#unpack(item,lease);
      check(result.cursor>after&&!seen.has(result.id),'integrity');
      seen.add(result.id);
      after=result.cursor;
      return result;
    });
    return {state,items,after,more:data.more};
  }
  async #get(lease,id){
    check(validId(id));
    const pending=this.#submitting.get(id);
    if(pending){
      await pending.catch(()=>{});
      this.assert(lease);
    }
    const data=await this.#request({op:'letter',stream:this.#room.stream,id});
    this.assert(lease);
    this.#scope(data);
    return this.#unpack(data.item,lease,id);
  }
  async #known(lease,id){
    try{
      const {status}=await this.#get(lease,id);
      return {id,status,duplicate:true};
    }catch(error){
      this.assert(lease);
      if(['stale','integrity'].includes(codeOf(error)))throw error;
      if(codeOf(error)==='denied')await this.#head();
      return {id,status:'unconfirmed',duplicate:true};
    }
  }
  async #preview(lease,input){
    only(input,['op','event','text','reply','version','previous']);
    check(typeof input.event==='string'&&eventPattern.test(input.event)&&typeof input.reply==='boolean');
    const text=publicText(input.text);
    const id=this.#room.tag('event',lease.via,lease.actor,input.event).slice(0,32);
    const signature=this.#room.tag('payload',text,input.reply);
    if(this.#ledger.sent(id,lease.actor,this.#epoch,signature))return this.#known(lease,id);
    const head=await this.#head();
    this.assert(lease);
    const state=this.#state(lease,head);
    if(input.version!==undefined||input.previous!==undefined)
      check(input.version===state.version&&input.previous===head.previous,'stale');
    check(head.offer,'unavailable');
    check(!head.hold,head.hold?.status==='unknown'?'unknown':'occupied');
    this.#prune();
    for(const draft of this.#drafts.values()){
      if(draft.id!==id)continue;
      check(draft.signature===signature&&draft.lease===lease&&draft.offer===head.offer&&
        draft.previous===head.previous,'conflict');
      return {...draft.preview};
    }
    check(this.#drafts.size<64,'overflow');
    const ticket=nonce(),created=Date.now();
    const preview={id,ticket,until:Math.min(lease.until,created+120000),state,reply:input.reply};
    this.#drafts.set(ticket,{lease,created,until:preview.until,preview,signature,text,id,offer:head.offer,
      reply:input.reply,previous:head.previous});
    return {...preview};
  }
  async #cancel(id){
    const result=checkedReceipt(await this.#request({op:'cancel',id}),id);
    check(result.status==='cancelled','mismatch');
    return result;
  }
  async #confirm(lease,input,current){
    only(input,['op','ticket','id']);
    const {id,ticket}=input;
    check(validId(ticket)&&validId(id));
    if(this.#ledger.sent(id,lease.actor,this.#epoch))return this.#known(lease,id);
    const draft=this.#drafts.get(ticket);
    check(draft&&draft.id===id&&draft.lease===lease&&active(draft),'stale');
    const head=await this.#head();
    this.assert(lease);
    if(this.#ledger.sent(id,lease.actor,this.#epoch))return this.#known(lease,id);
    check(current()&&active(draft)&&this.#drafts.get(ticket)===draft&&head.offer===draft.offer&&!head.hold&&
      head.previous===draft.previous,'stale');
    const {text,signature,previous,offer,reply}=draft;
    const ctx={id,epoch:this.#epoch,previous};
    const copy=this.#room.sealMessage(ctx,{via:lease.via,reply,text});
    this.#drafts.delete(ticket);
    if(!this.#ledger.reserve(id,lease.actor,this.#epoch,signature))return this.#known(lease,id);
    try{
      this.assert(lease);
      check(current(),'stale');
      this.#unverified.get(lease).add(id);
      const attempt=this.#request({op:'post',stream:this.#room.stream,...ctx,offer,text,copy});
      this.#submitting.set(id,attempt);
      const sent=await attempt;
      check(typeof sent?.duplicate==='boolean','integrity');
      const record=checkedReceipt(sent.receipt,id);
      this.#unverified.get(lease).delete(id);
      return {id,status:record.status,duplicate:sent.duplicate};
    }catch(error){
      if(['denied','stale','private','invalid','integrity'].includes(codeOf(error)))throw error;
      return this.#known(lease,id);
    }finally{
      this.#submitting.delete(id);
      if(!this.#closed&&(!active(lease)||!this.#leases.has(lease)||!current()))await this.#cancel(id).catch(()=>{});
    }
  }
  async call(lease,input,connected=()=>true){
    const current=()=>{try{return connected()===true;}catch{return false;}};
    this.assert(lease);
    check(current(),'stale');
    let data;
    switch(input?.op){
      case 'state':only(input,['op']);data=await this.#status.read(lease,current);break;
      case 'sync':data=await this.#sync(lease,input,current);break;
      case 'get':
        only(input,['op','id','version']);
        if(input.version!==undefined)check(input.version===this.#version(lease),'stale');
        data=await this.#get(lease,input.id);
        break;
      default:{
        check(lease.role==='send','denied');
        if(input?.op==='preview')data=await this.#preview(lease,input);
        else if(input?.op==='confirm')data=await this.#confirm(lease,input,current);
        else if(input?.op==='discard'){
          only(input,['op','ticket']);
          check(this.#drafts.get(input.ticket)?.lease===lease,'stale');
          this.#drafts.delete(input.ticket);
          data={discarded:true};
        }else if(input?.op==='cancel'){
          only(input,['op','id']);
          check(validId(input.id)&&this.#ledger.owns(input.id,lease.actor,this.#epoch),'denied');
          const row=await this.#get(lease,input.id);
          this.assert(lease);
          check(current()&&['queued','preparing'].includes(row.status),'stale');
          data=await this.#cancel(input.id);
        }else throw new Fault('invalid');
      }
    }
    this.assert(lease);
    check(current(),'stale');
    return data;
  }
  close(){
    if(this.#closed)return;
    this.#closed=true;
    this.#status.close();
    clearInterval(this.#timer);
    this.#leases.clear();
    this.#drafts.clear();
    this.#submitting.clear();
    this.#ledger.close();
  }
}
module.exports={Gateway,roles,codeOf};
