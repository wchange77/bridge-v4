'use strict';
const {check,only,digest}=require('../../packages/protocol/index.cjs');
const {Ledger}=require('./ledger.cjs');

class Delivery{
  #room;
  #ledger;
  #share;
  #active;
  constructor(room,share=false){
    this.#room=room;
    this.#ledger=new Ledger();
    this.#share=share===true;
    this.stream=room.stream;
    this.route=room.route;
    Object.freeze(this);
  }
  current(){this.#room.current();}
  accept(id,offer,input){
    this.current();
    only(input,['stream','epoch','previous','copy','proof']);
    check(input.stream===this.stream,'mismatch');
    const ctx={...input,id};
    const data=this.#room.openMessage(ctx);
    check(input.proof===digest(['crush-letter-v1',id,input.epoch,this.stream,input.previous,offer,data.text,input.copy]),
      'integrity');
    this.#ledger.claim(id,this.stream,input.epoch,input.previous);
    this.#active={ctx,share:data.reply&&this.#share,data:'',size:0};
    return {previous:input.previous,text:data.text};
  }
  collect(event){
    const job=this.#active;
    if(!job?.share||event.type!=='message'||typeof event.text!=='string')return;
    job.size+=Buffer.byteLength(event.text);
    if(job.size>8192){job.share=false;job.data='';return;}
    job.data+=event.text;
  }
  complete(id){
    const job=this.#active;
    if(!job?.share||job.ctx.id!==id||!job.data.trim())return;
    this.current();
    let answer;
    try{answer=this.#room.sealAnswer(job.ctx,job.data);}
    catch{return;}
    this.#ledger.save(id,this.stream,job.ctx.epoch,answer);
  }
  reset(){this.#active=undefined;}
  answer(id){
    this.current();
    return this.#share?this.#ledger.answer(id,this.stream):null;
  }
  close(){this.reset();this.#ledger.close();}
}
module.exports={Delivery};
