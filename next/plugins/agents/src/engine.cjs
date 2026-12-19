'use strict';
const { execFile } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { locate,environment,macEntry,activeProfile } = require('./resolve.cjs');
const {handshake,probeEnvironment,deepSeekModels}=require('./discovery.cjs');
const engine = require('./spec.json');

function status(available,reason,message) {
  return available ? {id:engine.id,available} : {id:engine.id,available,reason,message};
}

function bundledDsh(command,help) {
  if (!/DeepSeek Harness profile/.test(help)) return false;
  if (command.bundle==='deepseek') return true;
  try {
    const entry=fs.realpathSync(command.args[0]||command.program);
    const root=path.resolve(path.dirname(entry),'..');
    const manifest=JSON.parse(fs.readFileSync(path.join(root,'package.json'),'utf8'));
    if (manifest.name!=='@deepseek-ai/dsh' || !manifest.bin?.dsh ||
        fs.realpathSync(path.join(root,manifest.bin.dsh))!==entry) return false;
    const app=path.join(root,'node_modules','@deepseek-ai','dsh-acp-app','package.json');
    return JSON.parse(fs.readFileSync(app,'utf8')).name==='@deepseek-ai/dsh-acp-app';
  } catch {return false;}
}
async function geminiModels(command) {
  // --list-models works without logging in. Isolate it from project hooks,
  // selected accounts and the network-backed sign-in path.
  const home=fs.mkdtempSync(path.join(os.tmpdir(),'crush-gemini-models-'));
  try {
    // A user-installed launcher may resolve its Node executable via HOME.
    // Isolate Gemini CLI's own config root without hiding that launcher.
    const env={...probeEnvironment(command.program,home,false),GEMINI_CLI_HOME:home};
    return await new Promise(resolve=>{
      const child=execFile(command.program,[...command.args,'--list-models','--output-format','json'],{
        env,cwd:home,timeout:6500,killSignal:'SIGKILL',encoding:'utf8',maxBuffer:262144,windowsHide:true,shell:false
      }, (err,out)=>{
        const found=new Map();
        try {
          const list=!err && JSON.parse(out);
          if (Array.isArray(list)) for(const row of list) {
            const id=row?.modelId ?? row?.id;
            if (typeof id!=='string'||!/^(?:auto|gemini-[\w.-]{1,93})$/.test(id)) continue;
            found.set(id,{id,name:id==='auto'?'Auto':id});
            if (found.size===200) break;
          }
        } catch {}
        resolve([...found.values()]);
      });
      child.stdin?.on('error',()=>{});
      child.stdin?.end();
    });
  } finally { fs.rmSync(home,{force:true,recursive:true}); }
}

async function agyModels(command,network) {
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'crush-agy-list-'));
  try {
    return await new Promise(resolve=>{
      const p=execFile(command.program,[...command.args,'models'],{
        env:{...probeEnvironment(command.program,root,false,engine.id),...network},cwd:root,timeout:7800,killSignal:'SIGKILL',
        encoding:'utf8',maxBuffer:128*1024,windowsHide:true,shell:false
      },(error,out)=>{
        const seen=new Map();
        if (!error) for(const row of out.split(/\r?\n/)) {
          const fields=row.split('\t');
          if (fields.length!==2) continue;
          const [id,label]=fields.map(s=>s.trim());
          if (!/^[a-zA-Z0-9][\w+./:-]{0,140}$/.test(id) || id==='default' ||
              !label || label.length>160 || /[\x00-\x1f\x7f-\x9f@<>\u202a-\u202e\u2066-\u2069]/.test(label)) continue;
          seen.set(id,{id,name:label});
          if (seen.size>=200)break;
        }
        resolve([...seen.values()]);
      });
      p.stdin?.on('error',()=>{});p.stdin?.end();
    });
  } finally {fs.rmSync(root,{recursive:true,force:true,maxRetries:2});}
}

async function detect(options={}) {
  const command = locate(engine.id);
  if (!command && engine.id==='gemini' && macEntry('gemini')) {
    return {report:status(false,'desktop-only','已识别 Gemini 桌面版。可在 Crush 内打开 Gemini 网页，或选择 Antigravity 进行原生对话。两者分别授权。')};
  }
  if (!command) return {report:status(false,'not-installed','未找到本机原生命令，请先检查安装。')};
  try { activeProfile(engine.id); } catch { return {report:status(false,'profile-unavailable','本机配置目录不可用，请检查后重新检测。')}; }
  let canList=false,canProbeAgy=false,canRedirect=false;
  const checkHelp = attempt=>new Promise(resolve => {
    const processCheck=execFile(command.program,[...command.args,'--help'],{
      env:environment(command.program,engine.id),cwd:os.tmpdir(),timeout:attempt?3200:7500,killSignal:'SIGKILL',encoding:'utf8',maxBuffer:262144,windowsHide:true,shell:false
    }, (err,out,stderr)=>{
      const help = (out+' '+stderr).replace(/\x1b\[[\d;]*m/g,'');
      // Cold sign-in and OS verification can briefly prevent a process launch.
      // Retry the read-only version check only, never replay a user request.
      if (!attempt && err && (err.killed || err.signal || typeof err.code==='number' ||
          ['ETXTBSY','EAGAIN','EBUSY','EINTR','EMFILE','ENFILE'].includes(err.code)))
        return setTimeout(()=>resolve(checkHelp(1)),350);
      if (err) return resolve(false);
      // Profile-based DSH installs ship the ACP app but do not expose an "acp" subcommand.
      if (engine.id === 'dsh' && help.includes('--profile') && bundledDsh(command, help)) {
        canRedirect=/(?:^|\s)--patch(?:\s|$)/m.test(help);
        command.args.push('--profile');
        return resolve(true);
      }
      canList=engine.id==='gemini' && /(?:^|\s)--list-models(?:\s|$)/m.test(help);
      canProbeAgy=engine.id==='agy' && /^\s*models\s+/mi.test(help) && /Agent Client Protocol/i.test(help);
      const listed = engine.id === 'gemini' ? /(?:^|\s)--acp(?:\s|$)/m.test(help)
        : /^\s*acp(?:\s|$)/mi.test(help);
      resolve(listed);
    });
    processCheck.stdin?.on('error',()=>{});
    processCheck.stdin?.end();
  });
  const supported=await checkHelp(0);
  if (!supported && engine.id==='gemini' && macEntry('gemini'))
    return {report:status(false,'desktop-only','已识别 Gemini 桌面版。现有命令行未确认支持原生对话，可在此窗口使用网页或切换到 Antigravity。')};
  if (supported && engine.id==='gemini' && (canList||options.inspectAuth) && !options.forLaunch) {
    // Older Gemini CLIs advertise --acp without a catalogue. An explicit
    // login challenge still invalidates an already-open conversation.
    const models=canList?await geminiModels(command).catch(()=>[]):[];
    const proof=options.blocked?{}:await handshake(command,engine.argv,
      {engine,capabilitiesOnly:true,network:options.network}).catch(()=>({}));
    if (proof.loginRequired) return {report:status(false,'sign-in-required','请先完成本机 Gemini CLI 授权。')};
    if (models.length) return {command,report:{...status(true),models,resumeMethod:proof.resumeMethod,message:'Gemini CLI 内置候选。登录与桌面、网页分开。个人 Google 登录可使用 Antigravity 或 Gemini 网页。'}};
  }
  if (supported && !options.forLaunch && engine.id==='dsh' && command.args.at(-1)==='--profile') {
    const test=await handshake(command,engine.argv,{engine,isolated:true,temporaryLog:canRedirect,timeout:11000}).catch(()=>({}));
    const prefix=command.bundle==='deepseek'?'DeepSeek 桌面内置接口':'DeepSeek Harness';
    if (!test.ready) return {report:status(false,'protocol-unconfirmed',prefix+' 未能完成本地连接，请重新检测。')};
    if (canRedirect && test.redirected && !options.blocked) {
      const current=await handshake(command,engine.argv,{engine,temporaryLog:true,timeout:8500,network:options.network}).catch(()=>({}));
      if(current.loginRequired) return {report:status(false,'sign-in-required',
        prefix+' 需要重新授权。请在本机检查当前登录和所选模型，API 需要单独配置。')};
      const live=current.ready&&current.redirected?deepSeekModels(current.models||[]):[];
      if(live.some(model=>model.group==='桌面登录')){
        return {command,report:{...status(true),models:live,reason:'desktop-models',resumeMethod:current.resumeMethod,
          message:prefix+' 已找到桌面登录模型。默认优先使用桌面登录，API 选项需要独立配置。'}};
      }
    }
    // The isolated catalogue proves neither a live desktop login nor an API
    // subscription. Preserve opaque IDs, but do not export local profile labels.
    const models=(test.models||[]).map(({id})=>{
      const [known]=deepSeekModels([{id}]);
      if(known?.group==='API')return known;
      let name=id;
      if(id.startsWith('['))name=JSON.parse(id)[1];
      return {id,name,group:'本机候选'};
    });
    return {command,report:{...status(true),models,reason:'protocol-ready',
      message:prefix+' 已连接。内置候选不代表已登录，API 需要单独配置。'}};
  }
  if (supported && canProbeAgy && !options.forLaunch) {
    const origin=command.bundle==='gemini'?'Gemini 桌面内置的 Antigravity':'Antigravity';
    if (options.blocked) return {report:status(false,'network-blocked',origin+' 已安装。请先在「网络巡线」处理连接阻断。')};
    const result=await handshake(command,engine.argv,{engine,timeout:8500,network:options.network}).catch(()=>({}));
    if (result.loginRequired) return {report:status(false,'sign-in-required',
      origin+' 需要 Google 授权。请完成本机登录后重新检测。Gemini 网页使用独立的登录状态。')};
    if (result.listed) {
      const models=await agyModels(command,options.network).catch(()=>[]);
      return {command,report:{...status(true),reason:models.length?'signed-in':'protocol-ready',resumeMethod:result.resumeMethod,
        message:origin+(models.length?' 已登录 · 来自本机实时模型目录':' 已连接，启动会话时确认模型。'),models}};
    }
    return {command,report:{...status(true),reason:'login-unconfirmed',
      message:origin+' 已安装。未能确认登录状态，请检查网络或重新检测。'}};
  }
  return supported ? {command,report:status(true)}
    : {report:status(false,'protocol-unconfirmed','未能从本机命令帮助确认 ACP，请核对版本与运行环境。')};
}
module.exports={detect,engine};
