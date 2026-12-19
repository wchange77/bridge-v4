'use strict';
const {randomUUID}=require('node:crypto');
const {Peer}=require('./peer.cjs');
const {negotiated}=require('./capabilities.cjs');
const {check,Fault,nativeId,turnOutcome}=require('../protocol/index.cjs');
const {CANCELLED,writeMode}=require('../permissions/index.cjs');

class AgentAdapter{
  #probe;
  constructor({meta,driver,journal,project,approvals,notify,allowWrite=false}){
    Object.assign(this,{meta,driver,journal,project,approvals,notify,allowWrite});
  }
  async #info(){
    if(!this.#probe){
      this.#probe=Promise.resolve().then(()=>this.driver.inspect()).then(info=>{
        check(info.source===this.meta.source&&info.transport===this.meta.transport,'integrity');
        return info;
      }).finally(()=>{this.#probe=undefined;});
    }
    return this.#probe;
  }
  async discover(){
    const info=await this.#info();
    return info.installed?[{source:info.source,version:info.version,transport:info.transport}]:[];
  }
  async inspectAuth(){return (await this.#info()).auth;}
  async listModels(){return (await this.#info()).models;}
  async capabilities(){return (await this.#info()).capabilities;}
  async diagnostics(){
    const info=await this.#info();
    return {...info,capabilities:{...info.capabilities,workspaceWrite:this.allowWrite&&info.capabilities.workspaceWrite}};
  }
  listSessions(bound,args){return this.journal.list(bound,args);}
  createSession(beforeOpen){return this.#open(undefined,false,beforeOpen);}
  resumeSession(native,{reserved=false,beforeOpen}={}){
    return this.#open(nativeId(native),reserved,beforeOpen);
  }
  async #open(native,reserved,beforeOpen){
    const info=await this.#info();
    check(info.auth!=='required','login');
    check(info.available&&info.capabilities.create,'unavailable');
    if(native)check(info.capabilities.resume,'unsupported');
    const channel={native,turn:null,peer:null,version:info.version,first:!native||reserved};
    if(this.meta.transport==='native-cli'){
      check(this.meta.source==='claude'&&info.auth==='confirmed','unavailable');
      channel.native=native??randomUUID();
      channel.reserved=channel.first;
      return channel;
    }
    check(['app-server','acp'].includes(this.meta.transport),'unsupported');
    const peer=new Peer(this.driver.open(info.version),{
      notify:(method,p)=>{
        const turn=channel.turn;
        if(!turn||turn.cancelled||method!=='session/update'||p?.sessionId!==channel.native)return;
        const u=p.update;
        if(u?.sessionUpdate==='agent_message_chunk'&&u.content?.type==='text'&&typeof u.content.text==='string'){
          check(Buffer.byteLength(u.content.text)<=1024*1024,'overflow');
          this.notify({type:'message',key:turn.key,turn:turn.id,text:u.content.text});
        }
      },
      respond:p=>{
        const turn=channel.turn;
        if(!turn?.dispatched||turn.cancelled)return CANCELLED;
        return this.approvals.offer({key:turn.key,turn:turn.id,native:channel.native,write:turn.write},p);
      },
      gone:()=>channel.onGone?.(),
    });
    channel.peer=peer;
    try{
      const init=await peer.request('initialize',{protocolVersion:1,clientInfo:{name:'crush-local-runtime',version:this.meta.version},clientCapabilities:{}});
      check(init.protocolVersion===1,'unsupported');
      const draft=native&&reserved&&this.meta.source==='zcode';
      check(!draft||info.version==='0.18.0','unsupported');
      const method=native&&!draft?negotiated(info.capabilities.resume,init):'session/new';
      check(method,'unsupported');
      beforeOpen?.();
      const ref=draft?{deferredId:native}:native?{sessionId:native}:{};
      const result=await peer.request(method,{cwd:this.project.root,mcpServers:[],...ref});
      if(draft)check(result.sessionId===native&&result.firstMessagePending===true,'mismatch');
      if(this.meta.source==='zcode')channel.reserved=(!native||!!draft)&&result.firstMessagePending===true;
      if(native)check(result.sessionId===undefined||result.sessionId===native,'mismatch');
      channel.native=native??nativeId(result.sessionId);
      channel.methods={mode:result.modes?.currentModeId,options:result.configOptions};
      check(peer.available,'disconnected');
      return channel;
    }catch(error){await peer.close();throw error;}
  }
  async send(channel,{key,requestId,text,write,model,permit,strict=false,beforeDispatch}){
    check(!channel.turn,'occupied');
    const turn={key,id:requestId,write:!!write,cancelled:false,dispatched:false};
    channel.turn=turn;
    try{
      const mode=writeMode({source:this.meta.source,allowWrite:this.allowWrite,write});
      const cli=this.meta.transport==='native-cli';
      const info=await this.#info();
      check(info.auth!=='required','login');
      check(info.available&&info.version===channel.version,'unavailable');
      if(permit)check(info.auth==='confirmed'&&!write,'denied');
      if(strict)check(info.auth==='confirmed'&&(!write||info.capabilities.workspaceWrite),'denied');
      if(model!==undefined)check(info.capabilities.modelSelection&&info.models.some(row=>row.id===model),'unsupported');
      if(turn.cancelled)return 'cancelled';
      if(cli){
        check(this.meta.source==='claude'&&info.auth==='confirmed','unavailable');
        const peer=new Peer(this.driver.open());
        channel.peer=peer;
        try{
          if(permit){
            await permit();
            if(turn.cancelled)return 'cancelled';
          }
          beforeDispatch();
          turn.dispatched=true;
          const reply=await peer.request('turn/start',{sessionId:channel.native,text,first:channel.first},0);
          check(reply.sessionId===channel.native&&typeof reply.text==='string'&&reply.stopReason==='end_turn','mismatch');
          channel.first=false;
          if(!turn.cancelled)this.notify({type:'message',key,turn:requestId,text:reply.text});
          return 'done';
        }finally{await peer.close();channel.peer=null;}
      }
      const peer=channel.peer,sessionId=channel.native;
      check(peer?.available,'disconnected');
      if(this.meta.source==='codex'){
        // Reapply the file policy before every turn, including after a writable one.
        await peer.request('session/set_mode',{sessionId,modeId:mode});
        if(model!==undefined){
          const result=await peer.request('session/set_config_option',{sessionId,configId:'model',value:model});
          check(result.configOptions?.some(row=>row.id==='model'&&row.currentValue===model),'mismatch');
        }
      }
      if(turn.cancelled)return 'cancelled';
      if(permit){
        await permit();
        if(turn.cancelled)return 'cancelled';
        check(peer.available,'disconnected');
      }
      beforeDispatch();
      turn.dispatched=true;
      const result=await peer.request('session/prompt',{sessionId,prompt:[{type:'text',text}]},0);
      const outcome=turnOutcome(result);
      // A truncation or refusal cannot be used as a complete review.
      if(strict&&outcome==='done')check(result?.stopReason==='end_turn','unknown');
      check(outcome!=='unknown','unknown');
      return outcome;
    }catch(error){
      if(turn.dispatched)throw new Fault('unknown');
      throw error;
    }finally{
      this.approvals.cancel(key,requestId);
      clearTimeout(turn.abortTimer);
      channel.turn=null;
    }
  }
  async interrupt(channel,requestId){
    const turn=channel.turn;
    check(turn&&turn.id===requestId,'stale');
    if(turn.cancelled)return;
    turn.cancelled=true;
    this.approvals.cancel(turn.key,turn.id);
    if(!turn.dispatched)return;
    if(this.meta.transport==='native-cli'){
      await channel.peer?.terminate();
      return;
    }
    channel.peer.notify('session/cancel',{sessionId:channel.native});
    turn.abortTimer=setTimeout(()=>{if(channel.turn===turn)void channel.peer.close();},16000);
    turn.abortTimer.unref();
  }
  approve(channel,decision,verifyBinding){
    const turn=channel.turn;
    check(turn&&!turn.cancelled&&turn.id===decision.turn&&turn.key===decision.key,'stale');
    return this.approvals.decide(decision,async()=>{
      // Do not reuse an inspection that may predate the permission prompt.
      const info=await this.driver.inspect();
      check(info.source===this.meta.source&&info.transport===this.meta.transport,'integrity');
      check(info.auth!=='required','login');
      check(info.auth==='confirmed'&&info.available&&info.capabilities.approval&&info.version===channel.version,'unavailable');
      check(channel.turn===turn&&!turn.cancelled,'stale');
      verifyBinding();
    });
  }
  async close(channel){
    if(channel.turn)this.approvals.cancel(channel.turn.key,channel.turn.id);
    channel.onGone=undefined;
    await channel.peer?.close();
  }
}
module.exports={AgentAdapter};
