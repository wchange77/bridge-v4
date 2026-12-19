'use strict';
const {randomUUID}=require('node:crypto');
const {Fault,check,object,id,checkKey}=require('../protocol/index.cjs');

function exposure(source,{platform=process.platform,privateWorkspace=false}={}){
  const restricted=privateWorkspace||(platform==='darwin'&&source==='deepseek');
  return Object.freeze({local:true,private:restricted,share:false,remote:false,handoff:!restricted});
}
function assertLocal(context){
  check(context?.origin==='local'&&context?.authorized===true,'denied');
}
function writeMode({source,allowWrite,write}){
  if(!write)return 'default';
  check(write===true&&allowWrite===true&&source==='codex','denied');
  return 'acceptEdits';
}
const CANCELLED=Object.freeze({outcome:Object.freeze({outcome:'cancelled'})});

// Only single-use, fully described decisions from the active native turn.
// The prompt itself is never stored in the receipt ledger.
class Approvals {
  #open=new Map();
  constructor(notify,{timeout=90000}={}){
    this.notify=notify;
    this.timeout=timeout;
  }
  offer(binding,params){
    const {key,turn,native,write}=binding;
    if(!write||params?.sessionId!==native||!Array.isArray(params.options))return Promise.resolve(CANCELLED);
    const tool=params.toolCall;
    if(!object(tool)||typeof tool.title!=='string'||!tool.title.trim()||tool.title.length>12000||
      /[\x00\x1b\u202a-\u202e\u2066-\u2069]/u.test(tool.title)||!['edit','execute'].includes(tool.kind))return Promise.resolve(CANCELLED);
    if(typeof tool.toolCallId!=='string'||!/^[A-Za-z0-9][\w.-]{0,127}$/.test(tool.toolCallId))return Promise.resolve(CANCELLED);
    const allow=params.options.filter(o=>o?.kind==='allow_once');
    if(allow.length!==1||!/^[-\w.]{1,80}$/.test(allow[0].optionId)||typeof allow[0].optionId!=='string'||
       params.options.filter(o=>o?.optionId===allow[0].optionId).length!==1||
       this.#open.size>=32)return Promise.resolve(CANCELLED);
    const token=randomUUID();
    return new Promise(resolve=>{
      const finish=ok=>{
        const entry=this.#open.get(token);
        if(!entry)return;
        this.#open.delete(token);clearTimeout(entry.timer);
        resolve(ok?{outcome:{outcome:'selected',optionId:allow[0].optionId}}:CANCELLED);
      };
      const timer=setTimeout(()=>finish(false),this.timeout);
      this.#open.set(token,{key,turn,finish,timer});
      try{
        if(this.notify({type:'approval',token,key,turn,title:tool.title,kind:tool.kind})===false)finish(false);
      }catch{finish(false);}
    });
  }
  decide({token,key,turn,allow},verify){
    const entry=this.#open.get(id(token));
    if(!entry||checkKey(key)!==entry.key||id(turn)!==entry.turn)throw new Fault('stale');
    check(typeof allow==='boolean');
    if(allow&&entry.checking)throw new Fault('stale');
    if(allow&&verify){
      entry.checking=true;
      // Denials, timeouts, interrupts and revocation may still close this
      // exact ticket during the async check. Never reopen or replace it.
      return Promise.resolve().then(verify).then(()=>{
        if(this.#open.get(token)!==entry)throw new Fault('stale');
        entry.finish(true);
        return {status:'allowed-once'};
      },error=>{
        entry.finish(false);
        throw error;
      });
    }
    entry.finish(allow);
    return {status:allow?'allowed-once':'denied'};
  }
  cancel(key,turn){
    for(const entry of this.#open.values()){
      if((!key||key===entry.key)&&(!turn||turn===entry.turn))entry.finish(false);
    }
  }
  get pending(){return this.#open.size;}
}
module.exports={exposure,assertLocal,writeMode,Approvals,CANCELLED};
