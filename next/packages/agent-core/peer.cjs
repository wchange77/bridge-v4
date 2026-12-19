'use strict';
const {Fault,check,object,frames,line,fault,errorBody}=require('../protocol/index.cjs');

class Peer{
  #child;
  #pending=new Map();
  #serial=0;
  #closing=false;
  #closed;
  #notify;
  #respond;
  #gone;
  constructor(child,{notify,respond,gone}={}){
    this.#child=child;
    this.#notify=notify;
    this.#respond=respond;
    this.#gone=gone;
    this.#closed=new Promise(resolve=>{
      child.once('close',()=>{
        this.#stop(new Fault('disconnected'));
        resolve();
      });
    });
    const stop=()=>this.#stop(new Fault('disconnected'));
    child.once('error',stop);child.stdin.on('error',stop);child.stderr?.resume();
    frames(child.stdout,m=>this.#accept(m),e=>this.#stop(e),16*1024*1024);
    child.stdout.once('end',stop);
  }
  get available(){return !this.#closing;}
  #stop(error,expected=false){
    if(this.#closing)return;
    this.#closing=true;
    for(const p of this.#pending.values()){clearTimeout(p.timer);p.reject(error);}
    this.#pending.clear();
    const child=this.#child;
    child.stdin.end();
    const kill=signal=>{if(child.exitCode===null&&child.signalCode===null)child.kill(signal);};
    setTimeout(()=>kill('SIGTERM'),2200).unref();
    setTimeout(()=>kill('SIGKILL'),5500).unref();
    if(!expected)this.#gone?.();
  }
  #write(body){
    if(this.#closing||!this.#child.stdin.writable)return false;
    this.#child.stdin.write(line({jsonrpc:'2.0',...body}));
    return true;
  }
  #accept(msg){
    check(msg.jsonrpc==='2.0','invalid');
    if(this.#closing)return;
    if(msg.method!==undefined){
      check(typeof msg.method==='string'&&object(msg.params??{}));
      if(msg.id==null){this.#notify?.(msg.method,msg.params);return;}
      check(Number.isSafeInteger(msg.id)||(typeof msg.id==='string'&&msg.id.length<=128));
      if(!this.#respond||msg.method!=='session/request_permission'){
        this.#write({id:msg.id,error:errorBody(new Fault('unsupported'))});return;
      }
      Promise.resolve(this.#respond(msg.params)).then(result=>this.#write({id:msg.id,result}),
        ()=>this.#write({id:msg.id,error:errorBody(new Fault('denied'))}));
      return;
    }
    const entry=this.#pending.get(msg.id);
    if(!entry)return;
    this.#pending.delete(msg.id);clearTimeout(entry.timer);
    if(msg.error){
      const kind=msg.error?.data?.kind;
      entry.reject(new Fault(typeof kind==='string'?kind:msg.error.code===-32000?'login':'unavailable'));
    }else if(!object(msg.result))entry.reject(new Fault('invalid'));
    else entry.resolve(msg.result);
  }
  notify(method,params){
    check(this.#write({method,params}),'disconnected');
  }
  request(method,params,timeout=45000){
    check(!this.#closing,'disconnected');
    check(this.#pending.size<12,'overflow');
    const id=++this.#serial;
    return new Promise((resolve,reject)=>{
      const timer=timeout?setTimeout(()=>this.#stop(new Fault('timeout')),timeout):undefined;
      this.#pending.set(id,{resolve,reject,timer});
      try{if(!this.#write({id,method,params}))this.#stop(new Fault('disconnected'));}
      catch(error){this.#stop(fault(error));}
    });
  }
  terminate(){
    if(!this.#closing)this.#child.kill('SIGTERM');
    return this.close();
  }
  close(){
    this.#stop(new Fault('disconnected'),true);
    return this.#closed;
  }
}
async function oneShot(child,method,params,timeout){
  const peer=new Peer(child);
  try{return await peer.request(method,params,timeout);}
  finally{await peer.close();}
}
module.exports={Peer,oneShot};
