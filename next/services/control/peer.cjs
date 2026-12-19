'use strict';
const {check,only}=require('../../packages/protocol/index.cjs');
const {exchangeKeys,Cipher,routes,nonce,id,key,flag}=require('./crypto.cjs');
const {Direct}=require('./direct.cjs');
const limit=(host,direct)=>(host?448:64)*1024*(direct?1:1.5);

class Peer{
  #send;
  #keys;
  #pair;
  #cipher;
  #address;
  #direct;
  #state;
  #open=false;
  #accepted=false;
  #closed=false;
  #closing;
  #busy=false;
  #row;
  #files;
  #identity;
  #peer;
  #host;
  #target;
  #current;
  constructor(send,row,{files=false,target,address,current=()=>true}={}){
    this.#row=routes({routes:[structuredClone(row)]})[0];
    this.#current=current;
    this.#send=send;
    const {route,grant,side,busy,offer}=this.#row;
    this.#host=side==='host';
    this.#files=files;
    this.#address=address;
    check(flag(files)&&(!files||row.files),'denied');
    if(this.#host){
      check(!busy,'occupied');
      this.#target=target??nonce();
      check(id(this.#target));
    }else{
      check(offer&&!!address===offer.direct&&(!files||offer.files),'denied');
      this.#target=offer.target;
      if(target!==undefined)check(target===this.#target,'mismatch');
    }
    this.#pair=exchangeKeys();
    this.#identity={op:'control',route,grant,link:this.#host?nonce():offer.link,key:this.#pair.hex};
  }
  get status(){
    check(!this.#closed,'disconnected');
    return {target:this.#target,host:this.#host,source:this.#row.route.source,files:this.#files,
      direct:!!this.#address,code:this.#keys?.code??null,confirmed:!!this.#state?.confirmed,
      active:!!this.#state?.active};
  }
  get available(){
    return !this.#closed&&!!this.#state?.active&&!this.#state.pending&&
      (!this.#address||this.#direct?.available===true);
  }
  #check(){
    check(!this.#closed&&this.#current(),'denied');
  }
  async #request(action){
    this.#check();
    check(!this.#busy,'occupied');
    this.#busy=true;
    try{
      const result=await this.#send({...this.#identity,action});
      this.#check();
      only(result,['link','target','peer','files','direct','confirmed','active','pending','packet']);
      const {link,target,peer,files,direct,confirmed,active,pending,packet}=result;
      check(link===this.#identity.link&&target===this.#target&&direct===!!this.#address&&
        flag(files)&&(!files||this.#files)&&flag(confirmed)&&flag(active)&&flag(pending)&&
        (!this.#state?.active||active)&&confirmed===this.#accepted&&(!active||confirmed)&&
        (!pending||active&&!direct)&&(!packet||action.op==='exchange'&&active&&!direct),'denied');
      if(peer===null){
        check(this.#host&&!this.#peer&&!active&&!confirmed&&files===this.#files,'denied');
      }else{
        check(key(peer)&&(this.#host||peer===this.#row.offer.host)&&
          (!this.#peer||this.#peer===peer&&this.#files===files)&&
          (this.#host||this.#files===files),'denied');
        if(!this.#peer){
          this.#peer=peer;
          this.#files=files;
          const {route,grant,key:own}=this.#identity;
          const host=this.#host?own:peer, viewer=this.#host?peer:own;
          this.#keys=this.#pair.derive(peer,[route,grant,link,target,host,viewer,files,direct]);
          this.#pair=null;
          this.#cipher=new Cipher(this.#keys,this.#host,direct);
        }
      }
      this.#state=result;
      if(!active)return null;
      if(direct&&!this.#direct)this.#direct=new Direct(this.#address,this.#keys.direct,this.#host);
      return packet;
    }catch(error){
      this.close();
      throw error;
    }finally{this.#busy=false;}
  }
  async start(){
    check(!this.#open,'occupied');
    this.#open=true;
    const files=this.#files;
    await this.#request(this.#host?{op:'open',target:this.#target,files,direct:!!this.#address}:
      {op:'join',host:this.#row.offer.host,files});
    return this.status;
  }
  async confirm(code){
    check(!this.#busy&&!this.#accepted&&this.#keys&&code===this.#keys.code,'denied');
    this.#accepted=true;
    await this.#request({op:'confirm',peer:this.#peer});
    return this.status;
  }
  async exchange(message=null){
    check(!this.#busy&&this.#state,'occupied');
    this.#check();
    try{
      const writable=this.available;
      check(message===null||writable,'occupied');
      const packet=message===null?null:this.#cipher.seal(message);
      if(packet)check(packet.body.length<=limit(this.#host,!!this.#address),'overflow');
      const reply=await this.#request({op:'exchange',packet:this.#address?null:packet});
      this.#check();
      const incoming=this.#direct?this.#direct.exchange(packet):reply;
      return incoming?this.#cipher.open(incoming,limit(!this.#host,!!this.#address)):null;
    }catch(error){
      this.close();
      throw error;
    }
  }
  close(){
    if(this.#closed)return this.#closing;
    this.#closed=true;
    // Disable local traffic synchronously. Both the transport and Station
    // can see the same error, so share one bounded close request.
    this.#closing=this.#open?Promise.resolve()
      .then(()=>this.#send({...this.#identity,action:{op:'close'}}))
      .then(()=>{},()=>{}):Promise.resolve();
    this.#cipher?.destroy();
    this.#keys?.clear();
    this.#pair=this.#keys=this.#state=null;
    this.#direct?.close();
    return this.#closing;
  }
}
module.exports={Peer};
