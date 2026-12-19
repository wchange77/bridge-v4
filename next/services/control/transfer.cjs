'use strict';
const {createHash}=require('node:crypto');
const {check,only}=require('../../packages/protocol/index.cjs');
const {id,key,nonce}=require('./crypto.cjs');
const MAX=256*1024,CHUNK=18*1024;
const sha=data=>createHash('sha256').update(data).digest('hex');
function validName(name){
  return typeof name==='string'&&/^[\p{L}\p{N}][\p{L}\p{N} _.-]{0,99}$/u.test(name)&&
    !/(?:\.\.|[ .]$|^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)|private|credential|secret|password|token|id_rsa|id_ed25519|私有|台下)/i.test(name);
}
function decode(data,max){
  check(typeof data==='string'&&data.length<=Math.ceil(max/3)*4);
  const bytes=Buffer.from(data,'base64');
  check(bytes.length>0&&bytes.length<=max&&bytes.toString('base64')===data);
  return bytes;
}

class Transfer{
  #item=null;
  #data=null;
  #out;
  #state;
  #offset=0;
  get status(){
    if(!this.#item)return null;
    return {...this.#item,state:this.#state,offset:this.#offset};
  }
  close(){
    this.#data?.fill(0);
    this.#data=this.#item=this.#out=null;
    this.#offset=0;
  }
  local(input){
    if(input?.op==='offer'){
      only(input,['op','name','data']);
      check(!this.#item&&!this.#out,'occupied');
      check(validName(input.name));
      this.#data=decode(input.data,MAX);
      this.#item={id:nonce(),name:input.name,size:this.#data.length,sha:sha(this.#data)};
      this.#state='offered';
      this.#out={op:'offer',...this.#item};
      return this.status;
    }
    only(input,['op','id']);
    check(id(input.id)&&input.id===this.#item?.id,'stale');
    if(input.op==='cancel'){
      this.close();
      this.#out={op:'cancel',id:input.id};
      return null;
    }
    if(input.op==='accept'){
      check(this.#state==='incoming','denied');
      this.#state='receiving';
      this.#data=Buffer.alloc(this.#item.size);
      this.#out={op:'accept',id:input.id};
      return this.status;
    }
    check(input.op==='collect'&&this.#state==='received','denied');
    const result={...this.#item,data:this.#data.toString('base64')};
    const done=this.#out;
    this.close();
    this.#out=done;
    return result;
  }
  next(){
    if(this.#out){
      const message=this.#out;
      this.#out=null;
      return message;
    }
    if(this.#state!=='sending'||!this.#item)return null;
    const offset=this.#offset;
    const bytes=this.#data.subarray(offset,offset+CHUNK);
    this.#offset+=bytes.length;
    if(this.#offset===this.#item.size)this.#state='checking';
    return {op:'chunk',id:this.#item.id,offset,data:bytes.toString('base64')};
  }
  receive(input){
    check(id(input?.id));
    if(input.op==='offer'){
      only(input,['op','id','sha','name','size']);
      check(validName(input.name)&&Number.isSafeInteger(input.size)&&input.size>0&&input.size<=MAX&&key(input.sha));
      if(this.#item||this.#out){
        if(this.#state==='offered')this.close();
        if(!this.#out)this.#out={op:'cancel',id:input.id};
        return;
      }
      this.#item={id:input.id,name:input.name,size:input.size,sha:input.sha};
      this.#state='incoming';
      return;
    }
    if(input.id!==this.#item?.id)return;
    if(input.op==='chunk'){
      only(input,['op','id','offset','data']);
      check(this.#state==='receiving'&&input.offset===this.#offset,'denied');
      const data=decode(input.data,CHUNK);
      check(data.length===Math.min(CHUNK,this.#data.length-this.#offset));
      data.copy(this.#data,this.#offset);
      this.#offset+=data.length;
      if(this.#offset===this.#data.length){
        check(sha(this.#data)===this.#item.sha,'integrity');
        this.#state='received';
        this.#out={op:'done',id:input.id};
      }
      return;
    }
    only(input,['op','id']);
    if(input.op==='cancel')this.close();
    else if(input.op==='accept'){
      check(this.#state==='offered','denied');
      this.#state='sending';
    }else{
      check(input.op==='done'&&this.#state==='checking','denied');
      this.close();
    }
  }
}
module.exports={Transfer,MAX,CHUNK,validName};
