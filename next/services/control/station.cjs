'use strict';
const {check,only}=require('../../packages/protocol/index.cjs');
const {lstatSync,realpathSync}=require('node:fs');
const {join}=require('node:path');
const os=require('node:os');
const {nonce,id,key,flag,routes}=require('./crypto.cjs');
const {controlLink}=require('../../plugins/vessel/bridge-vessel/node/vessel.cjs');
const {Peer}=require('./peer.cjs');
const {Transfer,validName}=require('./transfer.cjs');
const {HostGate,ViewerGate,FRESH,clock,fresh}=require('./guard.cjs');

// Metadata only. A dangling link or unreadable marker also prevents use.
function publicOwner({home=os.homedir(),platform=process.platform,env=process.env,project}={}){
  const blocked=['.crush-private'];
  if(platform==='darwin'){
    if(Object.hasOwn(env,'DSH_HOME')||Object.hasOwn(env,'DEEPSEEK_HOME'))return false;
    blocked.push('.dsh','.deepseek','.deepseek-harness');
  }
  const absent=path=>{
    try{lstatSync(path);return false;}
    catch(error){return error.code==='ENOENT';}
  };
  if(!blocked.every(name=>absent(join(home,name))))return false;
  if(project===undefined)return true;
  if(!validName(project))return false;
  try{
    let current=realpathSync(home);
    for(const segment of ['Crush Public',project]){
      current=join(current,segment);
      if(absent(current))break;
      const info=lstatSync(current);
      if(!info.isDirectory()||info.isSymbolicLink()||realpathSync(current)!==current||
        process.getuid&&(info.uid!==process.getuid()||(info.mode&0o022)!==0)||
        !absent(join(current,'.crush-private')))return false;
    }
    return true;
  }catch{return false;}
}

function codeOf(error){
  const code=error?.kind??error?.message;
  return ['denied','invalid','private','stale','disconnected','timeout','occupied','mismatch','unsupported',
    'overflow','connection','transport','integrity','inactive','disabled'].includes(code)?code:'unavailable';
}

class Station{
  #connect;
  #listen;
  #dial;
  #closed=false;
  #closing;
  #operation=false;
  #call;
  #session;
  #now;
  #timer;
  constructor({connect=controlLink,listen,dial,now=clock}={}){
    check(!listen||!dial);
    this.#connect=connect;
    this.#listen=listen;
    this.#dial=dial;
    this.#now=now;
  }
  #forget(){
    const s=this.#session;
    if(!s)return this.#closing??Promise.resolve();
    this.#session=null;
    clearTimeout(this.#timer);
    s.gate.pause();
    s.files.close();
    this.#closing=s.peer.close().finally(()=>{this.#closing=undefined;});
    return this.#closing;
  }
  close(){
    this.#closed=true;
    return this.#forget();
  }
  #current(){
    return !this.#closed&&!!this.#call?.()&&publicOwner({project:this.#session?.project});
  }
  async #list(link){
    return routes(await link({op:'list'}));
  }
  #refresh(s){
    check(this.#session===s&&this.#current(),'denied');
    clearTimeout(this.#timer);
    s.last=this.#now();
    this.#timer=setTimeout(()=>this.#forget(),s.peer.status.active?2800:9000);
    this.#timer.unref();
  }
  #result(s,extra={}){
    this.#refresh(s);
    const {peer,gate,files}=s;
    const {active,host}=peer.status;
    return {id:s.id,...peer.status,writable:peer.available,armed:gate.armed,until:gate.until,
      arming:!host&&gate.arming,release:host&&gate.release,transfer:active?files.status:null,...extra};
  }
  async #begin(input){
    only(input,['op','grant','offer','target','files']);
    check(key(input.grant)&&flag(input.files)&&(input.offer===null||id(input.offer))&&
      (input.target===undefined||id(input.target)));
    check(!this.#session,'occupied');
    const link=this.#connect();
    const row=(await this.#list(link)).find(r=>r.grant===input.grant);
    check(row&&this.#current(),'denied');
    check(publicOwner({project:row.route.project}),'private');
    const host=row.side==='host';
    check(host?input.offer===null:row.offer?.link===input.offer,'stale');
    check(host?!this.#dial:!this.#listen,'mismatch');
    const peer=new Peer(link,row,{files:input.files,target:input.target,
      address:host?this.#listen:this.#dial,current:()=>this.#current()&&this.#session?.peer===peer});
    const gate=host?new HostGate(row.route.source,this.#now):new ViewerGate(row.route.source,this.#now);
    const session={id:nonce(),peer,gate,files:new Transfer(),project:row.route.project};
    this.#session=session;
    await peer.start();
    return this.#result(session);
  }
  async #tick(s,input){
    const {peer,gate,files}=s;
    const start=this.#now();
    const {active,host}=peer.status;
    only(input,host?['op','id','frame','captured','pause']:['op','id','shown','action','events']);
    let data=null,transfer=null;
    const canSend=peer.available;
    if(host){
      if(input.pause===true)gate.pause();
      if(input.frame!==undefined){
        check(canSend&&!input.pause,'stale');
        data=gate.publish(input.frame,input.captured);
      }
    }else{
      if(input.action==='release')gate.pause();
      if(canSend){
        data=gate.feedback(input.action==='release'?{}:input);
      }else check(!input.events?.length&&input.action!=='arm','stale');
    }
    if(canSend&&peer.status.files)transfer=files.next();
    const result=await peer.exchange(data||transfer?{data,transfer,version:1}:null);
    const now=this.#now();
    check(this.#current()&&this.#session===s,'denied');
    if(active||peer.status.active)check(fresh(start,now),'timeout');
    const extra={events:[],sample:null};
    if(result!==null){
      only(result,['data','transfer','version']);
      check(result.version===1&&peer.status.active&&(result.data||result.transfer),'denied');
      if(result.transfer!==null){
        check(peer.status.files,'denied');
        files.receive(result.transfer);
      }
      if(result.data!==null){
        if(host)extra.events=gate.receive(result.data);
        else extra.sample=gate.receive(result.data);
      }
    }
    if(host&&!gate.armed)extra.events=[];
    return this.#result(s,extra);
  }
  async call(input,current=()=>true){
    check(!this.#closed&&current(),'denied');
    if(input?.op==='stop'){
      only(input,['op','id']);
      check(id(input.id)&&this.#session?.id===input.id,'stale');
      await this.#forget();
      return {closed:true};
    }
    if(!publicOwner({project:this.#session?.project})){
      await this.#forget();
      check(false,'private');
    }
    check(!this.#operation,'occupied');
    this.#operation=true;
    this.#call=current;
    let owns=false;
    try{
      if(input?.op==='list'){
        only(input,['op']);
        const rows=await this.#list(this.#connect());
        check(this.#current(),'denied');
        return {routes:rows,mode:this.#listen?'listen':this.#dial?'dial':'relay'};
      }
      if(input?.op==='begin'){
        check(!this.#session&&!this.#closing,'occupied');
        owns=true;
        return await this.#begin(input);
      }
      const s=this.#session;
      check(id(input?.id)&&s?.id===input.id,'stale');
      owns=true;
      const now=this.#now(),limit=s.peer.status.active?2800:9000;
      check(['wall','mono'].every(k=>now[k]>=s.last[k]&&now[k]-s.last[k]<limit),'timeout');
      if(input.op==='confirm'){
        only(input,['op','id','code']);
        await s.peer.confirm(input.code);
        return this.#result(s);
      }
      if(input.op==='file'){
        only(input,['op','id','file']);
        check(s.peer.status.active&&s.peer.status.files,'denied');
        // Make a fresh authorization round trip before presenting file data.
        const result=await this.#tick(s,{op:'tick',id:s.id});
        check(this.#current()&&this.#session===s,'denied');
        // The file dialog invalidates presentation. A collected file and a full
        // frame together can exceed the local IPC limit, and must never arm input.
        result.sample=null;
        result.file=s.files.local(input.file);
        result.transfer=s.files.status;
        return result;
      }
      check(input.op==='tick');
      return await this.#tick(s,input);
    }catch(error){
      if(owns)await this.#forget();
      throw error;
    }finally{
      this.#operation=false;
      this.#call=null;
    }
  }
}
module.exports={Station,codeOf,FRESH,publicOwner};
