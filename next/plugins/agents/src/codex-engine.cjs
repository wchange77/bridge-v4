'use strict';
// The native CLI owns the login and the conversation store. Never read auth.json,
// connect to a daemon socket, or hand the user profile to the host's provider.
const { execFile } = require('node:child_process');
const { open } = require('node:fs/promises');
const { constants } = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { locate, environment } = require('./resolve.cjs');
const engine = require('./spec.json');
const effortIds = new Set(['minimal','low','medium','high','xhigh','max']);
const idPattern = /^[A-Za-z0-9][a-zA-Z0-9._-]{0,99}$/;
const maxBytes = 8*1024*1024;

function catalog(rows, live=false) {
  if (!Array.isArray(rows) || rows.length>1024) return [];
  const models=new Map();
  for (const row of rows) {
    if (!row || (live ? row.hidden===true : row.visibility!=='list' || row.supported_in_api!==true)) continue;
    const id=live ? (row.model || row.id) : row.slug;
    if (typeof id!=='string' || !idPattern.test(id) || models.has(id) || id==='default') continue;
    const label=live ? row.displayName : row.display_name;
    const shown=typeof label==='string' && !/[\x00-\x1f\x7f-\x9f]/.test(label) && label.length<110 && label.trim();
    const name=(shown || id).replace(/^gpt-(\d+(?:\.\d+)?)-astra$/i,'GPT-$1 Astra');
    const choices=live ? row.supportedReasoningEfforts : row.supported_reasoning_levels;
    const efforts=Array.isArray(choices) ? [...new Set(choices.map(x=>x?.reasoningEffort || x?.effort).filter(v=>effortIds.has(v)))] : [];
    const def=live ? row.defaultReasoningEffort : row.default_reasoning_level;
    const size=row.context_window;
    const description=Number.isSafeInteger(size) && size>=1024 && size<=100000000 ? Math.round(size/1000)+'K · 本机默认上下文' : '';
    models.set(id,{id,name,...(description?{description}:{}),...(efforts.length?{efforts}:{}),
      ...(efforts.includes(def)?{defaultEffort:def}:{})});
    if (models.size>=200) break;
  }
  return [...models.values()];
}

async function metadata(home=os.homedir(),now=Date.now()) {
  let fd;
  try {
    const file=path.join(home,'.codex','models_cache.json');
    const info=await require('node:fs/promises').lstat(file);
    if (!info.isFile() || info.size<2 || info.size>maxBytes) return null;
    if (process.getuid && (info.uid!==process.getuid() || (info.mode&0o002))) return null;
    fd=await open(file,constants.O_RDONLY | (constants.O_NOFOLLOW||0));
    const live=await fd.stat();
    if (!live.isFile() || info.dev!==live.dev || info.ino!==live.ino || info.size!==live.size) return null;
    const data=Buffer.alloc(info.size+1);
    if ((await fd.read(data,0,data.length,0)).bytesRead!==info.size) return null;
    const parsed=JSON.parse(data.toString('utf8',0,info.size));
    const at=typeof parsed?.fetched_at==='string'?Date.parse(parsed.fetched_at):NaN;
    if (!Number.isFinite(at) || now-at>86400000 || at>now+60000) return null;
    const models=catalog(parsed?.models);
    return models.length?{models,at}:null;
  } catch { return null; }
  finally { if(fd) await fd.close().catch(()=>{}); }
}
function probe(cmd,args,limit=8192) {
  return new Promise(resolve=>{
    const p=execFile(cmd.program,[...cmd.args,...args],{env:environment(cmd.program),cwd:os.homedir(),
      timeout:5400,killSignal:'SIGKILL',encoding:'utf8',maxBuffer:limit,shell:false,windowsHide:true},
      (err,out,stderr)=>resolve({ok:!err,out,stderr}));
    p.stdin?.on('error',()=>{});
    p.stdin?.end();
  });
}
async function modelsFor(cmd) {
  const cached=await metadata();
  if (cached) return {models:cached.models,source:'本机目录 · '+new Date(cached.at).toISOString()};
  // Bundled metadata works offline, and must not be described as account access.
  try {
    const r=await probe(cmd,['debug','models','--bundled'],maxBytes);
    const raw=r.ok && JSON.parse(r.out);
    const models=catalog(raw?.models ?? raw);
    if (models.length) return {models,source:'CLI 内置目录 · 连接时复核'};
  } catch {}
  return {models:[],source:'建立会话时获取模型'};
}
async function detect() {
  const command=locate('codex');
  const unavailable=(reason,message)=>({report:{id:engine.id,available:false,reason,message}});
  if (!command) return unavailable('not-installed','未找到 Codex CLI');
  const [login,version]=await Promise.all([probe(command,['login','status']),probe(command,['--version'])]);
  const confirmed=version.ok && /\bcodex(?:-cli)?\s+(\d+\.\d+\.\d+(?:[-.]\w+)*)/i.exec(version.out);
  if (!confirmed) return unavailable('protocol-unconfirmed','请检查本机 Codex CLI 版本');
  // This text can include masked account information. Only transfer a fixed state.
  const reply=(login.out+' '+login.stderr).replace(/\x1b\[[\d;]*m/g,'');
  if (/\bnot (?:logged|signed) in\b|未登录/i.test(reply)) return unavailable('sign-in-required','请在本机 Codex CLI 登录，随后刷新');
  if (!login.ok || !/\b(?:logged|signed) in\b|已登录/i.test(reply)) return unavailable('login-unconfirmed','暂时无法确认 Codex 登录状态');
  const {models,source}=await modelsFor(command);
  return {command,report:{id:engine.id,available:true,version:confirmed[1],reason:'signed-in',
    message:'已登录 · '+source,models,modes:['default','acceptEdits'],defaultMode:'default'}};
}
module.exports={detect,engine,catalog,metadata,modelsFor};
