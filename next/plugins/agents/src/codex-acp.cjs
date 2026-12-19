'use strict';
// A single ACP connection owns exactly one native Codex child and one thread.
// Use stdio only. Never attach to a desktop socket, proxy credentials, or start
// a browser. The engine is entered only after the user starts a local chat.
const { spawn }=require('node:child_process');
const { StringDecoder }=require('node:string_decoder');
const { environment }=require('./resolve.cjs');
const { detect,catalog,engine,inspectLogin }=require('./engine.cjs');
const {identity,verifyProfile}=require('./packages/session-core/identity.cjs');
const adapter=require('./adapter.json');
const { isAbsolute,parse,resolve:resolvePath }=require('node:path');
const {realpath,stat}=require('node:fs/promises');
const { homedir }=require('node:os');

const MAX_LINE=16*1024*1024;
const failure=(message,code=-32603)=>Object.assign(new Error(message),{code});
function lines(stream,receive,broken) {
  const decoder=new StringDecoder('utf8');
  let buffer='';
  stream.on('data',chunk=>{
    buffer+=decoder.write(chunk);
    let end;
    while ((end=buffer.indexOf('\n'))>=0) {
      if (end>MAX_LINE) return broken();
      const line=buffer.slice(0,end).trim();
      buffer=buffer.slice(end+1);
      if (!line) continue;
      try { receive(JSON.parse(line)); } catch { return broken(); }
    }
    if (buffer.length>MAX_LINE) broken();
  });
  stream.on('error',broken);
}

function rpc(write) {
  let serial=0;
  const pending=new Map();
  function request(method,params,timeout=30000) {
    const id=++serial;
    return new Promise((resolve,reject)=>{
      const timer=setTimeout(()=>{pending.delete(id);reject(failure('本机请求超时，请先核对原生会话的执行结果。'));},timeout);
      pending.set(id,{resolve,reject,timer});
      write({id,method,params});
    });
  }
  function accept(msg) {
    const waiter=pending.get(msg.id);
    if (!waiter) return;
    clearTimeout(waiter.timer);pending.delete(msg.id);
    if (msg.error) waiter.reject(failure('本机工具拒绝了请求，请检查登录、模型或工作目录。'));
    else waiter.resolve(msg.result||{});
  }
  function close() {
    for (const entry of pending.values()) {
      clearTimeout(entry.timer);entry.reject(failure('本机工具已断开。'));
    }
    pending.clear();
  }
  return {request,accept,close};
}
const validId=id=>typeof id==='string' && /^[a-z0-9][a-z0-9_-]{0,127}$/i.test(id);
const text=t=>({type:'text',text:t});
function start() {
  if (process.argv.length!==2) { process.exitCode=2;return; }
  let child,thread,opening=false,started=false,closed=false,turn=null;
  let models=[],model,effort,resumable=false;
  let mode='default',workspace,openedAt,loginCommand,profile;
  const modes=[{value:'default',name:'只读'},{value:'acceptEdits',name:'工作区可写'}];
  function policy() {
    return mode==='acceptEdits' ? {type:'workspaceWrite',writableRoots:[workspace],
      networkAccess:false,excludeTmpdirEnvVar:true,excludeSlashTmp:true} : {type:'readOnly',networkAccess:false};
  }
  async function currentWorkspace() {
    if (!workspace || !openedAt) return false;
    const current=await stat(workspace,{bigint:true}).catch(()=>null);
    return !!current && current.isDirectory() && current.ino===openedAt.ino && current.dev===openedAt.dev &&
      (await realpath(workspace).catch(()=>null))===workspace;
  }
  async function verifyAccess() {
    verifyProfile(adapter,profile);
    const state=await inspectLogin(loginCommand);
    if (state==='sign-in-required') throw failure('请在本机 Codex CLI 重新登录。',-32000);
    if (state!=='signed-in') throw failure('暂时无法确认 Codex 登录状态。');
    if (!(await currentWorkspace())) throw failure('项目目录已变化，请重新打开会话。');
    verifyProfile(adapter,profile);
  }
  async function setMode(value) {
    if (!modes.some(m=>m.value===value)) throw failure('不支持该权限。',-32602);
    if (value==='acceptEdits' && (!(await currentWorkspace()) || workspace===parse(workspace).root ||
        workspace===await realpath(homedir()).catch(()=>homedir()))) {
      throw failure('请选择具体项目目录，再启用工作区写入。',-32602);
    }
    if (turn) throw failure('本轮正在生成，请先停止或等待结束。',-32600);
    mode=value;
  }
  const toClient=data=>{if(!closed)process.stdout.write(JSON.stringify({jsonrpc:'2.0',...data})+'\n');};
  const toServer=data=>{if(child?.stdin.writable && !closed)child.stdin.write(JSON.stringify(data)+'\n');};
  const agent=rpc(toServer),client=rpc(toClient);
  const update=data=>toClient({method:'session/update',params:{sessionId:thread,update:data}});
  function shutdown(code=0) {
    if (closed) return;
    closed=true;process.exitCode=code;
    agent.close();client.close();
    if (turn) { const t=turn;turn=null;t.reject(failure('本机 Codex 已断开。')); }
    process.stdin.pause();
    if (child && child.exitCode===null && child.signalCode===null) {
      child.stdin.end();
      setTimeout(()=>child?.kill('SIGTERM'),1000).unref();
      setTimeout(()=>child?.kill('SIGKILL'),2700).unref();
    }
  }
  const broken=()=>shutdown(1);
  function configOptions() {
    const options=models.map(m=>({value:m.id,name:m.name}));
    const selected=models.find(m=>m.id===model);
    if (!selected) return [];
    const result=[{id:'model',name:'模型',category:'model',type:'select',currentValue:model,options}];
    result.push({id:'mode',name:'文件权限',category:'mode',type:'select',currentValue:mode,options:modes});
    if (selected.efforts?.length) result.push({id:'reasoning_effort',name:'推理强度',category:'thought_level',
      type:'select',currentValue:effort||selected.defaultEffort||selected.efforts[0],
      options:selected.efforts.map(value=>({value,name:value}))});
    return result;
  }

  async function approval(msg) {
    const p=msg.params || {};
    // Fail closed on unsupported requests. A single permission has no lasting scope.
    if (msg.method!=='item/commandExecution/requestApproval' && msg.method!=='item/fileChange/requestApproval') {
      toServer({id:msg.id,error:{code:-32601,message:'Unsupported request'}});
      return;
    }
    const current=turn;
    let decision='decline';
    if (current?.id && current.write && !current.cancelled && p.threadId===thread && p.turnId===current.id && typeof p.itemId==='string') {
      const command=msg.method==='item/commandExecution/requestApproval';
      const detail=command ? p.command : current.changes.get(p.itemId);
      // Never present a generic allow button for an unspecified action.
      if (typeof detail==='string' && detail.trim() && detail.length<=12000 && !/[\0\x1b]/.test(detail)) {
        const title=(command?'执行命令 · ':'修改文件 · ')+detail;
        const reply=await client.request('session/request_permission',{sessionId:thread,
          toolCall:{toolCallId:p.itemId,title,kind:command?'execute':'edit',status:'pending',
            content:[{type:'content',content:text(title)}]},
          options:[{optionId:'deny',name:'拒绝',kind:'reject_once'},{optionId:'allow',name:'仅允许这次',kind:'allow_once'}]
        },120000).catch(()=>null);
        if (reply?.outcome?.outcome==='selected' && reply.outcome.optionId==='allow' &&
          current===turn && !current.cancelled) {
          try {
            await verifyAccess();
            if(current===turn && !current.cancelled && !closed)decision='accept';
          } catch { /* Leave the native decision at decline. */ }
        }
      }
    }
    toServer({id:msg.id,result:{decision}});
  }

  function native(msg) {
    if (!msg.method) return agent.accept(msg);
    const p=msg.params,current=turn;
    const turnId=p?.turnId ?? p?.turn?.id;
    // A response and several notifications can share a single stdout chunk.
    // Promise callbacks run later. Never lose the completion or accept an
    // early approval before turn/start has confirmed the exact turn ID.
    if (current?.sent && !current.id && p?.threadId===thread && validId(turnId)) {
      current.earlyBytes+=Buffer.byteLength(JSON.stringify(msg));
      if (current.early.length>=512 || current.earlyBytes>4*1024*1024) return broken();
      current.early.push(msg);
      return;
    }
    if (msg.id!=null) {void approval(msg);return;}
    if (!current?.id || p?.threadId!==thread || current.id!==turnId) return;
    if (msg.method==='turn/completed') {
      turn=null;client.close();
      // The native result wins if completion and interruption cross in flight.
      if (p.turn.status==='interrupted') current.resolve({stopReason:'cancelled'});
      else if (p.turn.status==='completed') current.resolve({stopReason:'end_turn'});
      else current.reject(failure('Codex 未完成本轮，请检查模型权限与网络。'));
      return;
    }
    if (current.cancelled) return;
    if (msg.method==='item/agentMessage/delta' && typeof p.delta==='string' && p.delta) {
      current.streamed.add(p.itemId);
      update({sessionUpdate:'agent_message_chunk',content:text(p.delta)});
    }
    const item=p.item;
    if (!item || !validId(item.id)) return;
    if (msg.method==='item/completed' && item.type==='agentMessage' && !current.streamed.has(item.id) && typeof item.text==='string') {
      current.streamed.add(item.id);
      update({sessionUpdate:'agent_message_chunk',content:text(item.text)});
    }
    if (msg.method==='item/started' && item.type==='fileChange' && Array.isArray(item.changes)) {
      current.changes.set(item.id,item.changes.map(c=>typeof c.path==='string'?c.path:'').filter(Boolean).join('\n'));
    }
    if (item.type==='commandExecution' || item.type==='fileChange') {
      const command=item.type==='commandExecution';
      const title=command?'Codex · 命令':'Codex · 编辑';
      if (msg.method==='item/started') update({sessionUpdate:'tool_call',toolCallId:item.id,
        kind:command?'execute':'edit',title,status:'in_progress'});
      if (msg.method==='item/completed') update({sessionUpdate:'tool_call_update',toolCallId:item.id,
        status:item.status==='completed'?'completed':'failed'});
    }
  }

  async function initialize() {
    if (started) throw failure('已经初始化。',-32600);
    started=true;
    profile=identity(adapter);
    const {command,report}=await detect();
    if (!command) throw failure(report.message,report.reason==='sign-in-required'?-32000:-32603);
    verifyProfile(adapter,profile);
    loginCommand=command;
    resumable=report.resumeMethod==='thread/resume';
    if (closed) throw failure('连接已关闭。');
    child=spawn(command.program,[...command.args,'app-server'],{env:environment(command.program,engine.id),
      cwd:homedir(),windowsHide:true,shell:false,stdio:['pipe','pipe','ignore']});
    child.once('error',broken);child.stdin.on('error',broken);
    child.once('close',()=>{if(!closed)broken();});
    lines(child.stdout,native,broken);
    await agent.request('initialize',{clientInfo:{name:'crush',title:'Crush',version:engine.version}});
    toServer({method:'initialized',params:{}});
    const rows=[];
    let cursor;
    do {
      const data=await agent.request('model/list',{includeHidden:false,limit:100,...(cursor?{cursor}:{})});
      if (!Array.isArray(data.data)) throw failure('无法读取 Codex 模型目录。');
      rows.push(...data.data);
      cursor=data.nextCursor;
      if (!data.data.length) break;
    } while (typeof cursor==='string' && cursor && rows.length<500);
    models=catalog(rows,true);
    if (!models.length) throw failure('当前 Codex 没有可用模型。');
    const primary=rows.find(x=>x?.isDefault && !x.hidden);
    model=models.find(m=>m.id===(primary?.model||primary?.id))?.id || models[0].id;
    return {protocolVersion:1,agentInfo:{name:'crush-codex',version:engine.version},
      agentCapabilities:{loadSession:resumable,promptCapabilities:{image:true},sessionCapabilities:resumable?{resume:{}}:{}},authMethods:[]};
  }
  async function open(method,p) {
    const resume=method!=='session/new';
    if (resume && !resumable) throw failure('当前 Codex 未确认支持原生会话恢复。',-32601);
    if (!models.length || opening || thread || typeof p.cwd!=='string' || !isAbsolute(p.cwd) ||
        (process.platform==='win32' && /^[/\\]{2}/.test(p.cwd)) || (resume && !validId(p.sessionId)))
      throw failure('会话或本机工作目录无效。',-32602);
    opening=true;
    try {
      workspace=await realpath(resolvePath(p.cwd));
      openedAt=await stat(workspace,{bigint:true});
      if (!openedAt.isDirectory()) throw failure('项目目录不存在。',-32602);
      await verifyAccess();
      if (closed) throw failure('连接已关闭。');
      // No command runs during thread creation. Each turn below carries the
      // currently selected policy, including after a resume or a downgrade.
      const result=await agent.request(resume?'thread/resume':'thread/start',{
        ...(resume?{threadId:p.sessionId,excludeTurns:true}:{}),cwd:workspace,approvalPolicy:'on-request',sandbox:'read-only'});
      const id=result.thread?.id;
      if (!validId(id) || (resume && id!==p.sessionId)) throw failure('本机会话标识不符。');
      thread=id;
      if (models.some(m=>m.id===result.model)) model=result.model;
      const picked=models.find(m=>m.id===model);
      effort=picked?.efforts?.includes(result.reasoningEffort)?result.reasoningEffort:picked?.defaultEffort;
      return {sessionId:id,configOptions:configOptions(),modes:{currentModeId:mode,
        availableModes:modes.map(({value,name})=>({id:value,name}))}};
    } finally { opening=false; }
  }

  function interrupt(current) {
    if (current.interrupting || !current.id || turn!==current) return;
    current.interrupting=true;
    void agent.request('turn/interrupt',{threadId:thread,turnId:current.id},9000).catch(()=>{if(turn===current)broken();});
    setTimeout(()=>{if (turn===current) broken();},12000).unref();
  }
  function prompt(p) {
    if (turn || !Array.isArray(p.prompt) || !p.prompt.length) throw failure('本轮输入无效。',-32602);
    const input=p.prompt.map(block=>{
      if (block?.type==='text' && typeof block.text==='string') return text(block.text);
      if (block?.type==='image' && /^image\/(jpeg|png|webp|gif)$/.test(block.mimeType)
        && typeof block.data==='string' && /^[a-zA-Z0-9+/]+=*$/.test(block.data))
        return {type:'image',url:'data:'+block.mimeType+';base64,'+block.data};
      throw failure('当前 Codex 通道支持文字和图片。',-32602);
    });
    return new Promise((resolve,reject)=>{
      const current={id:null,resolve,reject,sent:false,early:[],earlyBytes:0,cancelled:false,
        streamed:new Set(),changes:new Map(),write:mode==='acceptEdits'};
      turn=current;
      void verifyAccess().then(()=>{
        if (closed || current!==turn) return null;
        if (current.cancelled) { turn=null;resolve({stopReason:'cancelled'});return null; }
        current.sent=true;
        return agent.request('turn/start',{threadId:thread,cwd:workspace,model,input,
          sandboxPolicy:policy(),approvalPolicy:'on-request',...(effort?{effort}:{})});
      }).then(r=>{
        if (!r) return;
        if (current!==turn) return;
        if (!validId(r.turn?.id) || (current.id && current.id!==r.turn.id)) throw failure('本机响应与当前轮次不符。');
        current.id=r.turn.id;
        if (current.cancelled) interrupt(current);
        for (const msg of current.early.splice(0)) native(msg);
      }).catch(e=>{if(current===turn){turn=null;reject(e);}});
    });
  }
  async function route(method,p) {
    if (method==='initialize') return initialize();
    if (['session/new','session/load','session/resume'].includes(method)) return open(method,p);
    if (!thread || thread!==p.sessionId) throw failure('会话不匹配。',-32602);
    if (method==='session/set_mode' && !turn) {
      await setMode(p.modeId);
      update({sessionUpdate:'current_mode_update',currentModeId:mode});
      return {};
    }
    if (method==='session/set_config_option' && !turn) {
      const chosen=models.find(m=>m.id===p.value);
      if (p.configId==='mode') await setMode(p.value);
      else if (p.configId==='model' && chosen) {model=chosen.id;effort=chosen.defaultEffort;}
      else if (p.configId==='reasoning_effort' && models.find(m=>m.id===model)?.efforts?.includes(p.value)) effort=p.value;
      else throw failure('该模型或强度当前不可用。',-32602);
      return {configOptions:configOptions()};
    }
    if (method==='session/prompt') return prompt(p);
    if (method==='session/cancel') {
      if (turn) {turn.cancelled=true;client.close();interrupt(turn);}
      return {};
    }
    throw failure('不支持该操作。',-32601);
  }
  lines(process.stdin,msg=>{
    if (msg?.jsonrpc!=='2.0') return;
    if (!msg.method) return client.accept(msg);
    if (msg.id==null && msg.method!=='session/cancel') return;
    void route(msg.method,msg.params||{}).then(result=>{
      if (msg.id!=null) toClient({id:msg.id,result});
    },e=>{
      const known=Number.isInteger(e?.code) && e.code<0;
      if(msg.id!=null) toClient({id:msg.id,error:{code:known?e.code:-32603,message:known?e.message:'本机 Codex 暂不可用。'}});
    });
  },broken);
  process.stdin.once('end',()=>shutdown());
  process.stdout.on('error',broken);
  process.once('SIGINT',()=>shutdown());process.once('SIGTERM',()=>shutdown());
}
start();
