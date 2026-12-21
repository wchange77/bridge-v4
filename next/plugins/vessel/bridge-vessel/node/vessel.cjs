'use strict';
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const http = require('node:http');
const https = require('node:https');
const {createHash} = require('node:crypto');

function loadLocal(file, maxBytes, sensitive) {
  if (!path.isAbsolute(file)) throw Error('configuration');
  const stat = fs.lstatSync(file);
  if (!stat.isFile() || stat.isSymbolicLink() || stat.size > maxBytes) throw Error('configuration');
  if (process.getuid && (stat.uid !== process.getuid() || (stat.mode & (sensitive ? 0o077 : 0o022)))) throw Error('permissions');
  const fd=fs.openSync(file, fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW || 0));
  try {
    const current=fs.fstatSync(fd);
    if (current.ino!==stat.ino || current.dev!==stat.dev || current.size>maxBytes) throw Error('changed');
    return fs.readFileSync(fd,'utf8').replace(/^\uFEFF/,'');
  } finally { fs.closeSync(fd); }
}

function origin(input) {
  if (typeof input!=='string' || !/^https?:\/\/[^/?#\\%\s@]+\/?$/.test(input)) throw Error('origin');
  const url=new URL(input);
  const host=url.hostname.replace(/^\[|\]$/g,'');
  const [a,b,c,d]=host.split('.').map(Number);
  const local = net.isIPv4(host) && (
    (a===127 && b===0 && c===0 && d===1) || a===10 || (a===172 && b>=16 && b<=31)
    || (a===192 && b===168) || (a===100 && b>=64 && b<=127)
  );
  const local6=net.isIPv6(host) && (host==='::1' || /^f[cd]/i.test(host));
  if (!local && !local6) throw Error('origin');
  return url;
}

// Only the native component opens the existing per-user device binding. Never expose it via RPC.
function binding() {
  const win=process.platform==='win32';
  const home=os.homedir();
  const state=win ? process.env.LOCALAPPDATA || path.join(home,'AppData','Local')
    : process.platform==='darwin' ? path.join(home,'Library','Application Support')
    : process.env.XDG_DATA_HOME || path.join(home,'.local','share');
  const config=win ? path.join(process.env.APPDATA || path.join(home,'AppData','Roaming'),'Bridge') : path.join(home,'.config','bridge');
  let target, auth;
  try {
    const saved=JSON.parse(loadLocal(path.join(state,'work.bridge.desktop','vessel-session.json'),65536,true));
    target=saved.endpoint;
    auth=saved.token;
  } catch (e) {
    if(e.code!=='ENOENT') throw e;
    target=JSON.parse(loadLocal(path.join(config,'join-bundle.json'),65536,false)).vessel_url;
    auth=loadLocal(path.join(config,'vessel-token'),512,true).trim();
  }
  if(typeof auth!=='string'||!/^bvl_[A-Za-z0-9_-]{32,80}$/.test(auth)) throw Error('configuration');
  return {base:origin(target),auth};
}

function connect({base,auth}=binding()) {
  // Fixed routes only. No redirects, cookies, proxies or caller-provided hosts.
  return (route, method='GET', body) => new Promise((resolve,reject)=>{
    const transport=base.protocol==='https:'?https:http;
    const req=transport.request(new URL(route,base),{method,agent:false,rejectUnauthorized:true,
      headers:{Authorization:'Bearer '+auth,'X-Bridge':'1',Accept:'application/json',
        ...(body ? {'Content-Type':'application/json','Content-Length':Buffer.byteLength(body)} : {})}},response=>{
      const fail=(code)=>{response.destroy();reject(Error(code));};
      if (response.statusCode!==200) return fail(response.statusCode===404?'unsupported':response.statusCode>=500?'connection':'denied');
      const data=[];let size=0;
      response.on('data',buf=>{
        if((size+=buf.length)>(route==='/api/vessel/control'?692224:524288)) return fail('invalid');
        data.push(buf);
      });
      response.on('end',()=>{try{resolve(JSON.parse(Buffer.concat(data).toString('utf8')))}catch{reject(Error('invalid'))}});
      response.on('error',()=>reject(Error('connection')));
    });
    const limit=setTimeout(()=>req.destroy(Error('timeout')),5500);
    req.once('close',()=>clearTimeout(limit));
    req.once('error',e=>reject(Error(e.message==='timeout'?'timeout':'connection')));
    req.end(body);
  });
}

const valid=(s)=>typeof s==='string' && /^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$/.test(s) &&
  !s.includes('..') && !/private|credential|oauth|api_key|access_token|secret_key|passwd/i.test(s);
function normalize(projects) {
  if (!Array.isArray(projects) || projects.length>5000) throw Error('invalid');
  const seen=new Set();
  return projects.map(({project_id,repo,access})=>{
    const parts=typeof repo==='string'?repo.split('/'):[];
    if(!valid(project_id)||seen.has(project_id)||!parts.length||parts.length>2||!parts.every(valid))throw Error('invalid');
    if(access!==undefined && !['ro','handback','owner','merge'].includes(access))throw Error('invalid');
    seen.add(project_id);
    return {project_id,repo,...(access ? {access}: {})};
  });
}
function devices(rows) {
  if(!Array.isArray(rows)||rows.length>4096)throw Error('invalid');
  return rows.map(({name,current,age})=>{
    if(!valid(name)||typeof current!=='boolean'||!Number.isSafeInteger(age)||age<0||age>=95)throw Error('invalid');
    return {name,current,age};
  });
}
function workspaceDevices(snapshot) {
  if(snapshot?.schema!=='bridge.workspace/1'||typeof snapshot.version!=='string'||
    !/^\d+\.\d+\.\d+$/.test(snapshot.version)||!valid(snapshot.current))throw Error('invalid');
  return devices(snapshot.devices);
}
function failure(error) {
  if(error?.code==='ENOENT')return 'missing';
  return ['denied','timeout','unsupported','connection'].includes(error?.message)?error.message:'unavailable';
}
function checkedPresence(snapshot,post) {
  const peers=workspaceDevices(snapshot);
  const self=peers.filter(row=>row.current);
  if(self.length!==1||self[0].name!==snapshot.current||new Set(peers.map(row=>row.name)).size!==peers.length)
    throw Error('invalid');
  // The server timestamps a successful registration with the snapshot clock.
  // A full device table can still contain our earlier visit without renewing it.
  if(post&&self[0].age!==0)throw Error('invalid');
  return peers;
}

// A directory read may refresh the list but cannot register this desktop.
// Keep only an in-memory comparison value, never the original bearer token.
function bindingKey({base,auth}) {
  return createHash('sha256').update(base.href).update('\0').update(auth).digest('hex');
}
function directoryView(key,self,version) {
  const current=()=>{
    try {return bindingKey(binding())===key;} catch {return false;}
  };
  async function read(active) {
    if(!active())throw Error('inactive');
    const now=binding();
    if(bindingKey(now)!==key)throw Error('denied');
    const snapshot=await connect(now)('/api/vessel/workspace','GET');
    if(!active())throw Error('inactive');
    if(!current())throw Error('denied');
    const peers=checkedPresence(snapshot,false);
    if(snapshot.current!==self||snapshot.version!==version)throw Error('invalid');
    return peers;
  }
  return {current,read};
}

// Desktop-only. Keep both requests on one binding. A legacy project list is
// useful for browsing but cannot acknowledge this device's heartbeat.
async function desktopPresence(current,accept) {
  if(typeof current!=='function'||!current())throw Error('inactive');
  try {
    const pinned=binding();
    const request=connect(pinned);
    const stillBound=()=>{
      if(!current())throw Error('inactive');
      const now=binding();
      if(now.base.href!==pinned.base.href||now.auth!==pinned.auth)throw Error('denied');
    };
    const route='/api/vessel/workspace';
    const pulse=await request(route,'POST');
    stillBound();
    const peers=checkedPresence(pulse,true);
    const sample=await request(route,'GET');
    stillBound();
    checkedPresence(sample,false);
    if(sample.current!==pulse.current||sample.version!==pulse.version)throw Error('invalid');
    const count=normalize(sample.projects).length;
    if(typeof accept==='function')accept(directoryView(bindingKey(pinned),pulse.current,pulse.version));
    return {status:'online',verified:true,peers:peers.length,version:pulse.version,count};
  } catch(error) {
    if(!current())throw Error('inactive');
    return {status:failure(error),verified:false};
  }
}
async function read(kind, platform=process.platform, request=null, project) {
  const empty=status=>({status,projects:[]});
  if(!['vessel/list','vessel/check','vessel/pulse','vessel/team'].includes(kind))return empty('unsupported');
  if(platform==='darwin' && ['vessel/list','vessel/team'].includes(kind))return empty('unsupported');
  try {
    const api=request||connect();
    if (kind==='vessel/team') {
      if(!valid(project)) return empty('unavailable');
      const row=(await api('/api/vessel/join-info?project='+encodeURIComponent(project))).projects?.[0];
      if(row?.project_id!==project || !['handback','owner','merge','ro'].includes(row.access))return empty('denied');
      const recipients=row.recipients;
      if(!Array.isArray(recipients)||recipients.length>5000)throw Error('invalid');
      return {status:'team',project,access:row.access,recipients:recipients.map(({member,access})=>{
        if(!valid(member)||!['handback','merge','owner'].includes(access))throw Error('invalid');
        return {member,access};
      })};
    }
    const route='/api/vessel/workspace';
    const pulse=kind==='vessel/pulse';
    let snapshot;
    try {
      snapshot=await api(route,pulse?'POST':'GET');
    } catch(e) {
      // Existing join-info installations expose projects only. Never invent access or presence.
      if(e.message!=='unsupported'||pulse)throw e;
      const who=await api('/api/vessel/link/whoami');
      if(who?.ok!==true || who.who!=='node')throw Error('denied');
      const rows=normalize((await api('/api/vessel/join-info')).projects);
      return {status:platform==='darwin'?'summary':'ok',projects:platform==='darwin'?[]:rows,
        device:{count:rows.length,version:'基础接口',peers:[]}};
    }
    const peers=workspaceDevices(snapshot);
    if(pulse)return {status:'online',peers:peers.length,version:snapshot.version};
    const rows=normalize(snapshot.projects);
    const device={version:snapshot.version,count:rows.length,peers:platform==='darwin'?[]:peers,online:peers.length};
    return {status:platform==='darwin'?'summary':'verified',projects:platform==='darwin'?[]:rows,device};
  } catch(e) {
    return empty(failure(e));
  }
}
async function handle(row, handler=read) {
  const reply=(code,message)=>({jsonrpc:'2.0',id:row?.id??null,error:{code,message}});
  if(row?.jsonrpc!=='2.0'||!(Number.isSafeInteger(row.id)||typeof row.id==='string'))return reply(-32600,'Invalid request');
  if(!['vessel/list','vessel/check','vessel/team'].includes(row.method))return reply(-32601,'Unknown method');
  const params=row.params??{};
  if(Array.isArray(params)||typeof params!=='object'||(row.method==='vessel/team'
    ? Object.keys(params).length!==1||!valid(params.project)
    : Object.keys(params).length!==0))return reply(-32602,'No custom options');
  return {jsonrpc:'2.0',id:row.id,result:await handler(row.method,process.platform,null,params.project)};
}
async function seatFingerprint(request=connect()) {
  const result=await request('/api/vessel/link/whoami');
  if (result?.ok!==true || result.who!=='node' || !valid(result.member) || !valid(result.device)) throw Error('denied');
  return require('node:crypto').createHash('sha256').update(['bridge-share-v1',result.member,result.device].join('\0')).digest('hex');
}

// This interface is only exposed to the trusted desktop. Never accept an URL or run code.
async function share(input, request) {
  try {
    const {op,id,title,note,audience}=input??{};
    const action={op};
    if(!['list','publish','read','reply','finish','reopen','withdraw'].includes(op))throw Error('invalid');
    if(!['list','publish'].includes(op)){
      if(typeof id!=='string'||!/^[a-f0-9]{32}$/.test(id))throw Error('invalid');
      action.id=id;
    }
    if(op==='publish'){
      if(typeof title!=='string'||!title.trim()||title.length>120||typeof audience!=='string'||!/^[a-f0-9]{64}$/.test(audience))throw Error('invalid');
      action.title=title.trim();
      action.audience=audience;
    }
    if(op==='reply'||op==='publish'){
      if(typeof note!=='string'||!note.trim()||note.length>1200)throw Error('invalid');
      action.note=note.trim();
    }
    if(Object.keys(input).some(k=>!Object.hasOwn(action,k)))throw Error('invalid');
    const r=await (request||connect())('/api/vessel/shared-tasks','POST',JSON.stringify(action));
    if(!r?.ok||!r.data)throw Error('invalid');
    return r;
  } catch(e) {
    return {ok:false,error:['timeout','unsupported','invalid','denied'].includes(e.message)?e.message:'unavailable'};
  }
}
async function onlineDevices(request=connect()) {
  const state=await request('/api/vessel/workspace','GET');
  if (state?.schema!=='bridge.workspace/1' || !valid(state.current))throw Error('invalid');
  return devices(state.devices).filter(d=>d.name!==state.current && !d.current && /^[A-Za-z0-9][A-Za-z0-9_-]{0,62}$/.test(d.name))
    .map(d=>d.name);
}

// Only the trusted desktop and the independent vessel client use this link.
// It is deliberately absent from the plugin RPC and BroadcastChannel.
function runLink(){return authorizedLink('runs');}
function controlLink(){return authorizedLink('control');}
function authorizedLink(service){
  const first=binding();
  const {base}=first;
  if(base.protocol!=='https:'&&!['127.0.0.1','[::1]'].includes(base.hostname))throw Error('transport');
  return async payload=>{
    const current=binding();
    if(current.base.href!==first.base.href||current.auth!==first.auth)throw Error('denied');
    const response=await connect(current)('/api/vessel/'+service,'POST',JSON.stringify(payload));
    const latest=binding();
    if(latest.base.href!==first.base.href||latest.auth!==first.auth)throw Error('denied');
    if(response?.schema!=='crush.'+service+'/1'||!response.data||typeof response.data!=='object')throw Error('invalid');
    return response.data;
  };
}

const fields=['from','to','project','repo','source'];
const runId=value=>typeof value==='string'&&/^[a-f0-9]{32}$/.test(value);
const offerId=value=>typeof value==='string'&&/^[a-f0-9]{64}$/.test(value);
function runRoute(input){
  const device=s=>valid(s)&&/^[a-z][a-z0-9_-]{1,31}$/.test(s);
  if(!input||!device(input.from)||!device(input.to)||input.from===input.to||!valid(input.project)||
      input.project.length<2||input.project.length>80||!valid(input.repo)||input.repo.length<2||
      !['codex','claude'].includes(input.source))throw Error('invalid');
  return Object.fromEntries(fields.map(k=>[k,input[k]]));
}
function receipt(input,expected){
  const {id,status,created,updated}=input??{};
  if(!runId(id)||(expected!==undefined&&expected!==id)||
      !['queued','preparing','running','done','cancelled','rejected','unknown','expired'].includes(status)||
      !Number.isSafeInteger(created)||!Number.isSafeInteger(updated)||created<0||updated<created||updated>8640000000000000)
    throw Error('invalid');
  return {id,status,created,updated};
}
function senderRequest(input){
  if(!input||typeof input!=='object'||Array.isArray(input))throw Error('invalid');
  const {op,id,text,offer}=input;
  const keys=names=>{
    if(Object.keys(input).length!==names.length||!names.every(k=>Object.hasOwn(input,k)))throw Error('invalid');
  };
  if(op==='run-list'){keys(['op']);return {op:'list'};}
  if(!['run-recent','run-get','run-submit','run-cancel'].includes(op))throw Error('invalid');
  const route=runRoute(input);
  const action={op:op.slice(4)},allowed=['op',...fields];
  if(op!=='run-recent'){
    if(!runId(id))throw Error('invalid');
    action.id=id;allowed.push('id');
  }
  if(op==='run-submit'){
    if(!offerId(offer)||typeof text!=='string'||!text.trim()||Buffer.byteLength(text)>8192||
        /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff]/u.test(text)||
        !text.isWellFormed())throw Error('invalid');
    Object.assign(action,{text,offer});allowed.push('text','offer');
  }
  keys(allowed);
  return {op:'run',route,action};
}
async function runAction(input,send,confirm){
  try{
    const payload=senderRequest(input);
    const request=send??runLink();
    if(payload.action?.op==='submit'&&(!confirm||await confirm({...payload.route,id:payload.action.id,
        text:payload.action.text,offer:payload.action.offer})!==true))throw Error('cancelled');
    const data=await request(payload);
    if(payload.op==='list'){
      if(!Array.isArray(data?.routes)||data.routes.length>64||data.ttl!==45)throw Error('invalid');
      const seen=new Set();
      const routes=data.routes.map(row=>{
        const route=runRoute(row.route),key=JSON.stringify(route);
        if(seen.has(key)||!['sender','worker'].includes(row.side)||typeof row.online!=='boolean'||
            (row.online?!offerId(row.offer):row.offer!==null))throw Error('invalid');
        seen.add(key);
        return {route,side:row.side,online:row.online,offer:row.offer};
      });
      return {ok:true,data:{routes,ttl:data.ttl}};
    }
    const action=payload.action;
    if(action.op==='recent'){
      if(!Array.isArray(data?.runs)||data.runs.length>50)throw Error('invalid');
      return {ok:true,data:{runs:data.runs.map(item=>receipt(item))}};
    }
    if(action.op==='submit'){
      if(typeof data?.duplicate!=='boolean')throw Error('invalid');
      return {ok:true,data:{duplicate:data.duplicate,receipt:receipt(data.receipt,action.id)}};
    }
    const row=receipt(data,action.id);
    if(action.op==='cancel'&&row.status!=='cancelled')throw Error('invalid');
    return {ok:true,data:row};
  }catch(e){
    return {ok:false,error:['denied','invalid','timeout','cancelled','transport','unsupported','connection'].includes(e.message)
      ?e.message:'unavailable'};
  }
}
// Private process-to-process channel. These methods are not plugin tools.
function packet(key,tag,data,open=false){
  if(typeof key!=='string'||!/^[a-f0-9]{64}$/.test(key))throw Error('invalid');
  const crypto=require('node:crypto');
  const aad=Buffer.from('crush-messages/1/'+tag);
  if(open){
    if(!Buffer.isBuffer(data)||data.length<30)throw Error('invalid');
    const d=crypto.createDecipheriv('aes-256-gcm',Buffer.from(key,'hex'),data.subarray(0,12));
    d.setAAD(aad);
    d.setAuthTag(data.subarray(-16));
    return JSON.parse(Buffer.concat([d.update(data.subarray(12,-16)),d.final()]).toString('utf8'));
  }
  const iv=crypto.randomBytes(12);
  const c=crypto.createCipheriv('aes-256-gcm',Buffer.from(key,'hex'),iv);
  c.setAAD(aad);
  return Buffer.concat([iv,c.update(JSON.stringify(data),'utf8'),c.final(),c.getAuthTag()]);
}

function desktopLink(service){
  const root=path.join(fs.realpathSync(os.homedir()),'.crush-runtime');
  const stat=fs.lstatSync(root);
  if(!stat.isDirectory()||stat.isSymbolicLink()||(process.getuid&&(stat.uid!==process.getuid()||(stat.mode&0o077))))throw Error('denied');
  const active=[];
  for(const file of fs.readdirSync(root)){
    const match=/^(?:control|messages|workflow)-([1-9][0-9]{0,9})-([a-f0-9]{32})\.ipc$/.exec(file);
    if(!file.startsWith(service+'-'))continue;
    if(!match)continue;
    try{process.kill(Number(match[1]),0);}catch(e){if(e.code==='ESRCH')continue;throw Error('denied');}
    const target=path.join(root,file);
    if(fs.lstatSync(target).nlink!==1)throw Error('denied');
    const row=JSON.parse(loadLocal(target,1024,true));
    if(row.version!==1||row.id!==match[2]||row.pid!==Number(match[1])||
      !Number.isInteger(row.port)||row.port<1||row.port>65535||!offerId(row.key))throw Error('invalid');
    active.push(row);
  }
  if(active.length!==1)throw Error('inactive');
  return active[0];
}

async function gatewayCall(kind,input,current){
  if(!['desktop','im','plugin'].includes(kind))throw Error('denied');
  return localCall('messages',kind,input,current);
}
function controlCall(input,current){return localCall('control','control',input,current);}
function workflowCall(input,current){return localCall('workflow','workflow',input,current);}
async function localCall(service,kind,input,current){
  const control=service==='control';
  if(typeof current!=='function'||!current())throw Error('denied');
  const tag=service==='messages'?'':service+'/';
  const link=desktopLink(service),id=require('node:crypto').randomBytes(16).toString('hex');
  const data=packet(link.key,tag+'request',{id,kind,input,now:Date.now()});
  if(data.length>(control?524288:16384))throw Error('invalid');
  const response=await new Promise((resolve,reject)=>{
    const req=http.request({hostname:'127.0.0.1',port:link.port,agent:false,path:'/local',method:'POST',
      headers:{'Content-Type':'application/octet-stream','Content-Length':data.length}},res=>{
      if(res.statusCode!==200){res.destroy();reject(Error('denied'));return;}
      const bytes=[];let length=0;
      res.on('error',()=>reject(Error('connection')));
      res.on('data',chunk=>{
        if((length+=chunk.length)>524288){res.destroy();reject(Error('invalid'));}
        else bytes.push(chunk);
      });
      res.on('end',()=>resolve(Buffer.concat(bytes)));
    });
    const timeout=setTimeout(()=>req.destroy(Error('timeout')),control?6500:18000);
    const watch=setInterval(()=>{try{if(current())return;}catch{}req.destroy(Error('denied'));},100);
    req.on('error',e=>reject(Error(['denied','timeout'].includes(e.message)?e.message:'connection')));
    req.once('close',()=>{clearInterval(watch);clearTimeout(timeout);});
    try{
      if(current()){req.end(data);return;}
    }catch{}
    req.destroy(Error('denied'));
  });
  if(!current())throw Error('denied');
  const after=desktopLink(service);
  if(after.id!==link.id||after.key!==link.key||after.port!==link.port)throw Error('denied');
  const value=packet(link.key,tag+'response/'+id,response,true);
  if(value?.ok!==true)throw Error(typeof value?.error==='string'?value.error:'invalid');
  return value.data;
}
module.exports={read,handle,normalize,origin,share,seatFingerprint,onlineDevices,desktopPresence,runLink,runAction,runRoute,receipt,
  packet,gatewayCall,controlLink,controlCall,workflowCall};
