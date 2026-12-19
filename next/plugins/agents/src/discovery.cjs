
'use strict';
const {spawn}=require('node:child_process');
const fs=require('node:fs');
const os=require('node:os');
const path=require('node:path');
const {environment}=require('./resolve.cjs');

// ACP 1 returns either the legacy list or one or more groups of select options.
// A DSH provider/model pair is an opaque ID. Preserve it, including both quotes.
const text=(v,n)=>typeof v==='string' && v.length<=n && v.trim() && !/[\x00-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/.test(v);
function catalog(result) {
  const found=new Map();
  function add(id,label,group) {
    if (!text(id,256)||id==='default'||found.size>=200||found.has(id)) return;
    if (!/^[a-z0-9][a-z0-9+._:/-]*$/i.test(id)) {
      let pair;
      try {pair=JSON.parse(id);} catch {return;}
      if (!Array.isArray(pair)||pair.length!==2||
          !pair.every(s=>typeof s==='string'&&/^[a-z0-9][a-z0-9+._:/-]{0,105}$/i.test(s))) return;
      if (!label) label=pair[1];
    }
    const name=text(label,150)?label.trim():id.slice(0,150);
    found.set(id,{id,name,...(text(group,112)?{group:group.trim()}:{})});
  }
  const models=result?.models?.availableModels;
  if (Array.isArray(models)) for(const m of models) add(m?.modelId,m?.name);
  if (Array.isArray(result?.configOptions)) for (const opt of result.configOptions) {
    if (!(opt?.category==='model' || opt?.id==='model') || !Array.isArray(opt.options)) continue;
    for (const row of opt.options) {
      if (Array.isArray(row?.options)) for (const child of row.options) add(child?.value,child?.name,row.name);
      else add(row?.value,row?.name);
    }
  }
  return [...found.values()];
}

function probeEnvironment(program,root,isolated,engine) {
  const env={...environment(program,isolated?undefined:engine),NO_BROWSER:'1',DO_NOT_TRACK:'1',CI:'true',GEMINI_TELEMETRY_ENABLED:'false'};
  if (isolated) {
    Object.assign(env,{HOME:root,USERPROFILE:root,TMPDIR:root,TEMP:root,TMP:root,
      DSH_HOME:path.join(root,'.dsh'),GEMINI_CLI_HOME:root,
      XDG_CONFIG_HOME:path.join(root,'.config'),XDG_CACHE_HOME:path.join(root,'.cache'),
      XDG_DATA_HOME:path.join(root,'.local','share'),APPDATA:path.join(root,'AppData','Roaming'),
      LOCALAPPDATA:path.join(root,'AppData','Local')});
    for(const key of ['HOMEDRIVE','HOMEPATH','XDG_RUNTIME_DIR','DBUS_SESSION_BUS_ADDRESS']) delete env[key];
  }
  return env;
}

// DSH's model selector is attached to session/new. First prove in a clean
// home that this exact CLI can redirect the session log to a temporary root.
// No prompt, tool call or personal chat is part of discovery.
function hasRedirectedLog(root,depth=0) {
  if (depth>4) return false;
  return fs.readdirSync(root,{withFileTypes:true}).slice(0,64).some(item=>
    item.isDirectory()?hasRedirectedLog(path.join(root,item.name),depth+1):
      item.isFile()&&/^session(?:\.v\d+)?\.jsonl(?:\.zstd?)?$/.test(item.name));
}
async function handshake(command,args,{engine,isolated=false,timeout=5800,network,temporaryLog=false,capabilitiesOnly=false}={}) {
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'crush-engine-'));
  try {
    const argv=[...command.args,...args];
    const scratch=path.join(root,'sessions'),work=path.join(root,'workspace');
    fs.mkdirSync(work,{mode:0o700});
    if (temporaryLog) {
      fs.mkdirSync(scratch,{mode:0o700});
      const patch=path.join(root,'catalog.yml');
      fs.writeFileSync(patch,'- id: session-persistence-jsonl\n  config:\n    root: '+JSON.stringify(scratch)+'\n',
        {flag:'wx',mode:0o600});
      argv.push('--patch',patch);
    }
    const status=await new Promise(resolve=>{
      const p=spawn(command.program,argv,{cwd:work,env:{...probeEnvironment(command.program,root,isolated,engine?.id),...network},
        stdio:['pipe','pipe','ignore'],windowsHide:true,shell:false});
      let buffer='',state=1,total=0,result,stopping=false,resumeMethod;
      const timer=setTimeout(()=>finish({timedOut:true}),timeout);
      let escalation,settle;
      function finish(report) {
        if (stopping) return;
        stopping=true;result=report.ready && engine && !isolated ? {...report,resumeMethod} : report;
        p.stdin.end();
        escalation=setTimeout(()=>{if(p.exitCode===null&&p.signalCode===null)p.kill('SIGKILL');},400);
        escalation.unref();
      }
      function send(id,method,params) {
        if (!stopping && p.stdin.writable)
          p.stdin.write(JSON.stringify({jsonrpc:'2.0',id,method,params})+'\n');
      }
      p.on('error',()=>finish({}));
      p.stdin.on('error',()=>finish({}));
      p.stdout.on('error',()=>finish({}));
      p.once('close',()=>{clearTimeout(timer);clearTimeout(escalation);clearTimeout(settle);resolve(result||{});});
      p.stdout.setEncoding('utf8');
      p.stdout.on('data',chunk=>{
        if (stopping) return;
        total+=Buffer.byteLength(chunk);
        if (total>1024*1024) return finish({});
        buffer+=chunk;
        let index;
        while (!stopping && (index=buffer.indexOf('\n'))>=0) {
          const line=buffer.slice(0,index);
          buffer=buffer.slice(index+1);
          let reply;
          try {reply=JSON.parse(line);} catch {continue;}
          if (reply?.jsonrpc!=='2.0'||reply.method || reply.id!==state) continue;
          if (reply.error) return finish({loginRequired:reply.error.code===-32000});
          const data=reply.result;
          if (state===1) {
            if (data?.protocolVersion!==1) return finish({});
            const resume=data.agentCapabilities?.sessionCapabilities?.resume;
            resumeMethod=resume && typeof resume==='object' && !Array.isArray(resume) ? 'session/resume'
              : data.agentCapabilities?.loadSession===true ? 'session/load' : null;
            if (capabilitiesOnly) return finish({ready:true});
            if (isolated || temporaryLog) {
              state=2;
              // The account catalogue loads asynchronously after initialize.
              const open=()=>send(2,'session/new',{cwd:work,mcpServers:[]});
              if(temporaryLog&&!isolated)settle=setTimeout(open,1250);
              else open();
            } else if (data.agentCapabilities?.sessionCapabilities?.list) {
              state=3;send(3,'session/list',{cwd:work});
            } else return finish({ready:true});
          } else if (state===2) {
            return finish(data?.sessionId ? {ready:true,models:catalog(data)} : {});
          } else {
            // Session rows can contain personal metadata. Discard all of them.
            return finish({ready:true,listed:Array.isArray(data?.sessions)});
          }
        }
      });
      send(1,'initialize',{protocolVersion:1,clientCapabilities:{},clientInfo:{name:'crush',version:engine?.version || '0.5.11'}});
    });
    if (temporaryLog) status.redirected=hasRedirectedLog(scratch);
    return status;
  } finally {fs.rmSync(root,{recursive:true,force:true,maxRetries:2});}
}
function deepSeekModels(rows) {
  return rows.flatMap(row=>{
    let pair;
    try {pair=JSON.parse(row.id);}catch{return [];}
    if(!Array.isArray(pair)||pair.length!==2||!['deepseek-account','deepseek-official'].includes(pair[0])||
       !/^deepseek-[a-z0-9._-]{1,90}$/i.test(pair[1]))return [];
    const member=pair[0]==='deepseek-account';
    const group=member?'桌面登录':'API';
    const label=pair[1].split('-').map(part=>part==='deepseek'?'DeepSeek':part[0]?.toUpperCase()+part.slice(1)).join(' ');
    return [{id:row.id,name:label+' · '+group,group,
      description:member?'沿用 DeepSeek 本机登录':'需要单独配置 API 密钥，可能按量计费'}];
  }).sort((a,b)=>Number(b.group==='桌面登录')-Number(a.group==='桌面登录')||
    Number(/flash/i.test(b.id))-Number(/flash/i.test(a.id)));
}
module.exports={catalog,handshake,probeEnvironment,deepSeekModels};
