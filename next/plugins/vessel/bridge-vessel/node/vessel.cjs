'use strict';
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const http = require('node:http');
const https = require('node:https');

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

function connect() {
  const {base,auth}=binding();
  // Fixed routes only. No redirects, cookies, proxies or caller-provided hosts.
  return (route, method='GET', body) => new Promise((resolve,reject)=>{
    const transport=base.protocol==='https:'?https:http;
    const req=transport.request(new URL(route,base),{method,agent:false,
      headers:{Authorization:'Bearer '+auth,'X-Bridge':'1',Accept:'application/json',
        ...(body ? {'Content-Type':'application/json','Content-Length':Buffer.byteLength(body)} : {})}},response=>{
      const fail=(code)=>{response.destroy();reject(Error(code));};
      if (response.statusCode!==200) return fail(response.statusCode===404?'unsupported':'denied');
      const data=[];let size=0;
      response.on('data',buf=>{
        if((size+=buf.length)>524288) return fail('invalid');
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
    if(snapshot?.schema!=='bridge.workspace/1'||!/^\d+\.\d+\.\d+$/.test(snapshot.version)||!valid(snapshot.current))throw Error('invalid');
    const peers=devices(snapshot.devices);
    if(pulse)return {status:'online',peers:peers.length,version:snapshot.version};
    const rows=normalize(snapshot.projects);
    const device={version:snapshot.version,count:rows.length,peers:platform==='darwin'?[]:peers,online:peers.length};
    return {status:platform==='darwin'?'summary':'verified',projects:platform==='darwin'?[]:rows,device};
  } catch(e) {
    const status=e.code==='ENOENT'?'missing':['denied','timeout','unsupported','connection'].includes(e.message)?e.message:'unavailable';
    return empty(status);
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
module.exports={read,handle,normalize,origin,share,seatFingerprint,onlineDevices};
