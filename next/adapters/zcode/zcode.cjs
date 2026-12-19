'use strict';
// Local ZCode Protocol v1 over NDJSON. Never use --prompt, --continue, a
// desktop socket, a credential broker, or platform-specific login storage.
const {execFile,spawn}=require('node:child_process');
const fs=require('node:fs'),path=require('node:path'),os=require('node:os');
const {randomUUID}=require('node:crypto');
const {environment,locate}=require('./resolve.cjs');
const {check,object,only,frames,line,request,Fault,errorBody,nativeId}=require('./packages/protocol/index.cjs');
const {capabilities}=require('./packages/agent-core/capabilities.cjs');
const meta=require('./adapter.json');
const deliveryKind='desktop-continuous';
const safeRevision=value=>Number.isSafeInteger(value)&&value>=0;
const send=m=>process.stdout.write(line({jsonrpc:'2.0',...m}));
const live=new Set();
let stopped=false,wire,session,turn,opening=false;
const empty=value=>Array.isArray(value)&&value.length===0;
// Host preferences are static denials. No client storage, environment, provider
// state or user selections are returned to an app-server callback.
const preferences=Object.freeze({
  additionalDirectories:[],nativeSearchEnhancementsEnabled:false,toolSearchMode:'off',
  agentAlwaysBackgroundEnabled:false,subagentRuntimeConfigEnabled:false,appControlEnabled:false,
  memoryEnabled:false,askUserQuestionAutoResolutionEnabled:false,
});

class Native {
  constructor(command,env,cwd){
    check(!stopped,'disconnected');
    this.pending=new Map();
    this.proc=spawn(command.program,[...command.args,'app-server'],{
      env,cwd,stdio:['pipe','pipe','ignore'],shell:false,windowsHide:true,
    });
    const proc=this.proc;
    live.add(this);
    this.finished=new Promise(resolve=>proc.once('close',()=>{
      live.delete(this);this.close();resolve();
    }));
    proc.once('error',()=>this.close());
    proc.stdin.on('error',()=>this.close());
    frames(proc.stdout,m=>this.consume(m),()=>this.close(),16*1024*1024);
    proc.stdout.once('end',()=>this.close());
  }
  consume(m){
    if(this.closed)return;
    if(m.method!==undefined){
      if(m.id!=null){
        const p=m.params;
        if(this.root&&object(p)&&['session/requestRuntimePreferences','session/readReplyLanguage'].includes(m.method)){
          const id=nativeId(p.sessionId);
          check((!this.id||this.id===id)&&(!p.directorySessionId||p.directorySessionId===id),'mismatch');
          if(p.workspace!==undefined){
            check(p.workspace?.workspacePath===this.root&&p.workspace?.workspaceKey===this.root&&
              !p.workspace.remoteSessionId&&!p.workspace.workspaceIdentity,'mismatch');
          }
          let result;
          if(m.method==='session/requestRuntimePreferences'){
            check(['runtime-materialization','user-execution'].includes(p.scope),'unsupported');
            if(p.scope==='runtime-materialization')this.materialized=true;
            this.id=id;
            result=preferences;
          }else{
            check(this.id===id,'mismatch');
            result={language:null};
          }
          this.proc.stdin.write(line({id:m.id,result}));
          return;
        }
        // Local text mode grants no command, browser, key, or MCP request.
        this.proc.stdin.write(line({id:m.id,error:{code:-32601,message:'Unsupported interaction'}}));
        this.close();return;
      }
      if(m.method==='session/event')this.event?.(m.params);
      return;
    }
    const pending=this.pending.get(m.id);
    if(!pending)return;
    clearTimeout(pending.timer);this.pending.delete(m.id);
    if(m.error||!object(m.result))pending.reject(new Fault('unavailable'));
    else pending.resolve(m.result);
  }
  call(method,params,timeout=18000){
    check(!this.closed&&!stopped&&this.proc.stdin.writable,'disconnected');
    check(this.pending.size<4,'overflow');
    const id=randomUUID();
    return new Promise((resolve,reject)=>{
      const timer=setTimeout(()=>this.close(new Fault('timeout')),timeout);
      this.pending.set(id,{resolve,reject,timer});
      this.proc.stdin.write(line({id,method,params}));
    });
  }
  async negotiate(){
    const info=await this.call('runtime/capabilities',{},12000);
    check(info.sessionLifecycleWorkspace===true&&info.sessionWorkspaceRouting===true&&
      info.independentPlanState===true,'unsupported');
  }
  close(error=new Fault('disconnected')){
    if(this.closed)return this.finished;
    this.closed=true;
    for(const item of this.pending.values()){clearTimeout(item.timer);item.reject(error);}
    this.pending.clear();
    this.lost?.(error);
    const p=this.proc;
    p.stdin.end();
    const kill=signal=>{if(p.exitCode===null&&p.signalCode===null)p.kill(signal);};
    setTimeout(()=>kill('SIGTERM'),900).unref();setTimeout(()=>kill('SIGKILL'),2400).unref();
    return this.finished;
  }
}

function profile(command){
  const home=process.env.ZCODE_HOME,base=process.env.ZCODE_DATA_BASE_DIR;
  check(typeof base==='string'&&path.isAbsolute(base)&&home===path.join(base,'.zcode'),'mismatch');
  return {...environment(command.program,'zcode'),ZCODE_HOME:home,ZCODE_DATA_BASE_DIR:base};
}
async function inspect(){
  const command=locate('zcode');
  const result=(reason,version)=>capabilities(meta,{id:'zcode',version,reason,available:reason==='protocol-ready',
    ...(reason==='protocol-ready'?{resumeMethod:'session/resume'}:{})});
  if(!command)return result('not-installed');
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'crush-zcode-probe-'));
  let probe;
  try{
    const env={...environment(command.program,'zcode'),HOME:root,USERPROFILE:root,
      APPDATA:root,LOCALAPPDATA:root,TMPDIR:root,TMP:root,TEMP:root,
      XDG_CONFIG_HOME:root,XDG_CACHE_HOME:root,XDG_DATA_HOME:root,ZCODE_DATA_BASE_DIR:root,ZCODE_HOME:path.join(root,'.zcode')};
    const version=await new Promise(resolve=>{
      const proc=execFile(command.program,[...command.args,'--version'],{
        env,cwd:root,shell:false,windowsHide:true,timeout:6000,maxBuffer:65536,killSignal:'SIGKILL',
      },(error,out)=>resolve(!error&&/^(?:zcode(?:-cli)?\s+)?v?(\d+\.\d+\.\d+[-.\w]*)$/i.exec(out.trim())?.[1]));
      proc.stdin?.on('error',()=>{});proc.stdin?.end();
    });
    if(!version)return result('protocol-unconfirmed');
    probe=new Native(command,env,root);
    await probe.negotiate();
    return result('protocol-ready',version);
  }catch{return result('protocol-unconfirmed');}
  finally{
    await probe?.close();
    fs.rmSync(root,{recursive:true,force:true,maxRetries:4,retryDelay:60});
  }
}

function snapshot(data,expected,workspace,mode='plan'){
  const s=data?.session,view=data?.projection,run=data?.runtime;
  check(data?.protocol?.name==='ZCode Protocol'&&data.protocol.version===1,'unsupported');
  const id=nativeId(s?.sessionId);
  check((expected===undefined||id===expected)&&s.sessionKind==='interactive'&&!s.parentSessionId&&
    s.workspace?.workspacePath===workspace&&s.workspace.workspaceKey===workspace&&
    !s.workspace.remoteSessionId&&!s.workspace.workspaceIdentity,'mismatch');
  check(s.mode===mode&&view?.mode===mode&&data.settings?.mode?.current===mode&&
    (data.settings.permission?.mode===mode||(mode==='plan'&&data.settings.permission?.mode===undefined)),'denied');
  check(['idle','completed'].includes(s.status)&&['idle','completed'].includes(view.status)&&
    !s.target&&!view.target&&!view.currentTurnId&&!run?.activeTurnId&&empty(view.pendingPermissions)&&
    empty(view.activeToolCalls)&&empty(view.backgroundJobs)&&empty(run?.pendingRequestIds),'occupied');
  check(safeRevision(run.stateRevision),'unsupported');
  return {id,revision:run.stateRevision};
}

async function open(method,p){
  check(!opening&&!wire&&!turn,'occupied');
  check(typeof p.cwd==='string'&&fs.realpathSync(p.cwd)===fs.realpathSync(process.cwd())&&empty(p.mcpServers),'mismatch');
  const resume=method==='session/resume';
  const deferred=!resume&&process.env.CRUSH_ZCODE_VERSION==='0.18.0';
  check(p.deferredId===undefined||deferred,'unsupported');
  const id=resume?nativeId(p.sessionId):p.deferredId===undefined?undefined:nativeId(p.deferredId);
  const command=locate('zcode');check(command,'unavailable');
  opening=true;
  try{
    const child=new Native(command,profile(command),os.homedir());
    wire=child;
    await child.negotiate();
    const root=fs.realpathSync(p.cwd);
    child.root=root;child.id=id;
    const data=await child.call(resume?'session/resume':'session/create',{
      workspace:{workspacePath:root,workspaceKey:root},additionalDirectories:[],mcpServers:[],
      toolAllowlist:['crush-no-tools-'+randomUUID()],offPeakToolEnabled:false,dynamicWorkflowEnabled:false,
      ...(id?{sessionId:id}:{}),
      ...(!resume?{mode:'plan',titleGenerationEnabled:false}:{}),
      ...(deferred?{persistence:'deferred'}:{}),
    });
    // CLI 0.18.0 separates the plan flag from its base permission mode.
    // Require the observed handshake and a revision-checked plan transition.
    // The allowlist above remains empty of actual tools in either wire format.
    const normalized=process.env.CRUSH_ZCODE_VERSION==='0.18.0'&&child.materialized&&data.session?.mode==='build';
    const mode=normalized?'build':'plan';
    const binding=snapshot(data,child.id,root,mode);
    child.id=binding.id;
    if(normalized){
      const result=await child.call('session/setMode',{sessionId:binding.id,mode:'plan',expectedRevision:binding.revision});
      check(snapshot(result,binding.id,root,mode).revision>binding.revision,'denied');
    }
    const sub=await child.call('session/subscribe',{sessionId:binding.id,deliveryKind,includeSnapshot:false});
    check(sub.sessionId===binding.id&&safeRevision(sub.eventSeq)&&empty(sub.events),'mismatch');
    session={id:binding.id,root,mode,last:sub.eventSeq};
    child.event=event;
    child.lost=error=>{turn?.reject?.(error);process.exitCode=1;process.stdin.pause();};
    check(!child.closed,'disconnected');
    return {sessionId:session.id,...(deferred?{firstMessagePending:true}:{})};
  }catch(error){
    await wire?.close();wire=undefined;session=undefined;throw error;
  }finally{opening=false;}
}

function event(e){
  if(e?.sessionId!==session?.id||!session||!turn?.sent)return;
  check(safeRevision(e.seq),'invalid');
  if(e.seq<=session.last)return;
  session.last=e.seq;
  const p=e.payload;
  if(e.type==='turn.started'){
    check(!turn.native&&p?.inputId===turn.inputId&&(p.queryId===undefined||p.queryId===turn.inputId),'mismatch');
    turn.native=nativeId(e.turnId);
  }
  if(['tool.updated','permission.requested','userInput.requested','session.closed'].includes(e.type))
    throw new Fault('denied');
  if(!['turn.completed','turn.failed'].includes(e.type))return;
  check(turn.native&&e.turnId===turn.native,'mismatch');
  if(e.type==='turn.failed'){
    if(turn.cancelled&&/^(aborted|cancelled|interrupted)$/i.test(p?.error?.code))turn.resolve(null);
    else turn.reject(new Fault('unknown'));
    return;
  }
  check(p?.toolCallCount===0&&typeof p.response==='string'&&Buffer.byteLength(p.response)<=1024*1024,'unknown');
  turn.resolve(p.response);
}

async function prompt(p){
  check(!turn,'occupied');
  check(Array.isArray(p.prompt)&&p.prompt.length===1&&p.prompt[0]?.type==='text');
  const content=p.prompt[0].text;
  check(typeof content==='string'&&content.trim()&&!content.includes('\0')&&Buffer.byteLength(content)<=256*1024);
  const sessionId=session.id,inputId=randomUUID();
  const current=turn={inputId,sent:false,cancelled:false};
  try{
    const state=await wire.call('session/read',{sessionId,deliveryKind,contentProfile:'index',messageLimit:1});
    const {revision}=snapshot(state,sessionId,session.root,session.mode);
    if(current.cancelled)return {stopReason:'cancelled'};
    const done=new Promise((resolve,reject)=>Object.assign(current,{resolve,reject}));
    current.sent=true;
    // Either frame can arrive first. Success requires both the matching
    // accepted receipt and the matching terminal event, not an ACK alone.
    const [,text]=await Promise.all([
      wire.call('session/send',{sessionId,content,inputId,queryId:inputId,expectedRevision:revision}).then(ack=>{
        check(ack.sessionId===sessionId&&ack.accepted===true&&safeRevision(ack.stateRevision),'unknown');
      }),done,
    ]);
    if(text===null)return {stopReason:'cancelled'};
    if(text)send({method:'session/update',params:{sessionId,update:{
      sessionUpdate:'agent_message_chunk',content:{type:'text',text},
    }}});
    return {stopReason:'end_turn'};
  }finally{turn=undefined;}
}
async function invoke(msg){
  if(msg.method==='session/cancel'&&msg.id==null){
    if(turn&&session&&msg.params?.sessionId===session.id){
      turn.cancelled=true;
      if(turn.sent)await wire.call('session/stop',{sessionId:session.id},8000);
    }
    return;
  }
  request(msg);
  const p=msg.params??{};
  if(msg.method==='engine/inspect'){only(p,[]);return inspect();}
  if(msg.method==='initialize')return {protocolVersion:1,agentCapabilities:{sessionCapabilities:{resume:{}}}};
  if(msg.method==='session/new'||msg.method==='session/resume')return open(msg.method,p);
  check(msg.method==='session/prompt','unsupported');
  check(session&&session.id===p.sessionId&&wire&&!wire.closed,'mismatch');
  return prompt(p);
}
function stop(){
  stopped=true;process.stdin.pause();
  for(const child of live){child.lost=undefined;child.close();}
}
if(process.argv.length!==2)process.exitCode=2;
else{
  frames(process.stdin,msg=>{
    void invoke(msg).then(result=>{if(msg.id!=null&&!stopped)send({id:msg.id,result});},error=>{
      if(msg.id!=null&&!stopped)send({id:msg.id,error:errorBody(error)});
      else stop();
    });
  },stop);
  process.stdin.once('end',stop);process.stdout.once('error',stop);
  process.once('SIGTERM',stop);process.once('SIGINT',stop);
}
