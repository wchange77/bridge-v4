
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

function probeEnvironment(program,root,isolated) {
  const env={...environment(program),NO_BROWSER:'1',DO_NOT_TRACK:'1',CI:'true',GEMINI_TELEMETRY_ENABLED:'false'};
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

// Never send a prompt, authenticate, resolve tools, or start a real user session
// while discovering engines. Restrict any model-only session to a clean home.
async function handshake(command,args,{isolated=false,timeout=5800,network}={}) {
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'crush-engine-'));
  try {
    return await new Promise(resolve=>{
      const p=spawn(command.program,[...command.args,...args],{cwd:root,env:{...probeEnvironment(command.program,root,isolated),...network},
        stdio:['pipe','pipe','ignore'],windowsHide:true,shell:false});
      let buffer='',state=1,total=0,result,stopping=false;
      const timer=setTimeout(()=>finish({timedOut:true}),timeout);
      let escalation;
      function finish(report) {
        if (stopping) return;
        stopping=true;result=report;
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
      p.once('close',()=>{clearTimeout(timer);clearTimeout(escalation);resolve(result||{});});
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
            if (isolated) {
              state=2;send(2,'session/new',{cwd:root,mcpServers:[]});
            } else if (data.agentCapabilities?.sessionCapabilities?.list) {
              state=3;send(3,'session/list',{cwd:root});
            } else return finish({ready:true});
          } else if (state===2) {
            return finish(data?.sessionId ? {ready:true,models:catalog(data)} : {});
          } else {
            // Session rows can contain personal metadata. Discard all of them.
            return finish({ready:true,listed:Array.isArray(data?.sessions)});
          }
        }
      });
      send(1,'initialize',{protocolVersion:1,clientCapabilities:{},clientInfo:{name:'crush',version:'0.5.8'}});
    });
  } finally {fs.rmSync(root,{recursive:true,force:true,maxRetries:2});}
}
module.exports={catalog,handshake,probeEnvironment};
