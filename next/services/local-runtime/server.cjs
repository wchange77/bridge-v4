'use strict';
const {frames,line,request,errorBody,Fault,check,only}=require('../../packages/protocol/index.cjs');
const {Runtime}=require('./runtime.cjs');

const local=Object.freeze({origin:'local',authorized:true});
const MAX_EVENTS=256;
const MAX_BYTES=1024*1024;

// There is a single local controller. Detached updates remain in a bounded
// in-memory buffer. Approval details are never queued for another connection.
class Server{
  #controller;
  #history=[];
  #sequence=0;
  #dropped=0;
  #bytes=0;
  #closing;
  constructor(options){
    this.runtime=new Runtime({...options,notify:event=>this.#publish(event)});
  }
  #publish(event){
    if(event.type==='approval'){
      return this.#controller?.write({method:'runtime/event',params:event})===true;
    }
    const row={...event,sequence:++this.#sequence};
    const bytes=Buffer.byteLength(line(row));
    this.#history.push({row,bytes});
    this.#bytes+=bytes;
    while(this.#history.length>MAX_EVENTS||this.#bytes>MAX_BYTES){
      const oldest=this.#history.shift();
      this.#dropped=oldest.row.sequence;
      this.#bytes-=oldest.bytes;
    }
    return this.#controller?.write({method:'runtime/event',params:row})===true;
  }
  #events(p){
    only(p,['after']);
    const after=p.after??0;
    check(Number.isSafeInteger(after)&&after>=0&&after<=this.#sequence);
    return {events:this.#history.filter(e=>e.row.sequence>after).map(e=>e.row),last:this.#sequence,
      gap:after<this.#dropped};
  }
  connect(input,output,{persistent=false,onDetach}={}){
    if(this.#controller||this.#closing)return false;
    const inflight=new Set();
    let disconnected=false,eof=false;
    let unbind=()=>{};
    const detach=()=>{
      if(disconnected)return;
      disconnected=true;unbind();input.pause();
      if(this.#controller===control){
        this.#controller=undefined;
        this.runtime.detach();
      }
      onDetach?.();
    };
    const write=body=>{
      if(disconnected||output.destroyed||!output.writable||output.writableLength>2*MAX_BYTES){
        detach();return false;
      }
      output.write(line({jsonrpc:'2.0',...body}));
      return true;
    };
    const control={write,detach};
    this.#controller=control;
    const answer=async msg=>{
      let messageId=null,own=false;
      try{
        request(msg);
        messageId=msg.id;
        check(!inflight.has(messageId),'conflict');
        check(inflight.size<48,'overflow');
        inflight.add(messageId);own=true;
        const p=msg.params??{};
        const result=msg.method==='runtime/events'?this.#events(p):
          await this.runtime.dispatch(msg.method,p,local);
        write({id:messageId,result});
      }catch(error){write({id:messageId,error:errorBody(error)});}
      finally{
        if(own)inflight.delete(messageId);
        if(eof&&!inflight.size)detach();
      }
    };
    unbind=frames(input,msg=>{void answer(msg);},e=>{
      write({id:null,error:errorBody(e instanceof Fault?e:new Fault('invalid'))});detach();
    });
    input.once('end',()=>{eof=true;if(persistent||!inflight.size)detach();});
    if(persistent)input.once('close',detach);
    output.once('error',detach);
    return true;
  }
  shutdown(){
    if(!this.#closing){
      this.#controller?.detach();
      this.#closing=this.runtime.shutdown();
      this.#history=[];this.#bytes=0;
    }
    return this.#closing;
  }
}
module.exports={Server};
