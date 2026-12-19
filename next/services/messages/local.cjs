'use strict';
const {check,only,digest}=require('../../packages/protocol/index.cjs');
const {gatewayCall}=require('../../plugins/vessel/bridge-vessel/node/vessel.cjs');
const {Inbox,supported}=require('./inbox.cjs');
const {codeOf}=require('./gateway.cjs');
const {LocalPort}=require('../vessel/port.cjs');

class Local{
  #port;
  #desktop;
  #gateway;
  #room;
  #role;
  constructor(gateway,room,{desktop,im=[]}={}){
    this.#gateway=gateway;
    this.#room=room;
    this.#role=desktop;
    if(desktop)check(['view','read','send'].includes(desktop));
    if(im.length)this.inbox=new Inbox(gateway,room,im);
    check(desktop||this.inbox,'disabled');
    this.#port=new LocalPort('messages',async(kind,input,current,at)=>{
      let result;
      if(kind==='desktop'){
        check(this.#role,'disabled');
        if(!this.#desktop||this.#desktop.until<=at)
          this.#desktop=this.#gateway.grant({via:'desktop',role:this.#role,actor:this.#room.tag('local','desktop')});
        result=await this.#gateway.call(this.#desktop,input,current);
      }else{
        check(this.inbox,'disabled');
        result=await this.inbox.receive(kind,input,current);
      }
      return result;
    },codeOf);
  }
  listen(){return this.#port.listen();}
  async close(){
    await this.#port.close();
    this.inbox?.close();
  }
}

// A trusted, already authenticated plugin supplies the identity and routes
// the response through the same private message event. No account secrets
// or platform API calls are accepted here.
async function pluginEvent(via,data){
  only(data,['connection','chat','sender','topic','event','text','direct']);
  check(supported.includes(via)&&data.direct===true,'denied');
  const parts=[data.connection,data.chat,data.sender,data.topic??'',data.event];
  check(parts.every((x,i)=>typeof x==='string'&&x.length<=512&&(i===3||x.trim())&&!/[\0-\x1f\x7f]/.test(x)));
  check(typeof data.text==='string'&&data.text.isWellFormed()&&Buffer.byteLength(data.text)<=8192);
  const principal=digest(['crush-plugin-identity',via,...parts.slice(0,4)]);
  return gatewayCall('plugin',{via,principal,event:digest(['delivery',principal,data.event]),text:data.text},()=>true);
}
module.exports={Local,pluginEvent};
