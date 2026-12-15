'use strict';
const { execFile } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { locate,environment } = require('./resolve.cjs');
const engine = require('./spec.json');

function status(available,reason,message) {
  return available ? {id:engine.id,available} : {id:engine.id,available,reason,message};
}

function bundledDsh(command,help) {
  if (!/DeepSeek Harness profile/.test(help)) return false;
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
    const env={...environment(command.program),GEMINI_CLI_HOME:home,NO_BROWSER:'1'};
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

async function detect(options={}) {
  if (engine.id === 'dsh' && process.platform === 'darwin')
    return {report:status(false,'not-supported','此适配器不接入 Mac 上的 DeepSeek 环境。')};
  const command = locate(engine.id);
  if (!command) return {report:status(false,'not-installed','未找到本机原生命令，请先检查安装。')};
  let canList=false;
  const supported = await new Promise(resolve => {
    execFile(command.program,[...command.args,'--help'],{
      env:environment(command.program),timeout:10000,killSignal:'SIGKILL',encoding:'utf8',maxBuffer:262144,windowsHide:true,shell:false
    }, (err,out,stderr)=>{
      const help = (out+' '+stderr).replace(/\x1b\[[\d;]*m/g,'');
      if (err) return resolve(false);
      // Profile-based DSH installs ship the ACP app but do not expose an "acp" subcommand.
      if (engine.id === 'dsh' && help.includes('--profile') && bundledDsh(command, help)) {
        command.args.push('--profile');
        return resolve(true);
      }
      canList=engine.id==='gemini' && /(?:^|\s)--list-models(?:\s|$)/m.test(help);
      const listed = engine.id === 'gemini' ? /(?:^|\s)--acp(?:\s|$)/m.test(help)
        : /^\s*acp(?:\s|$)/mi.test(help);
      resolve(listed);
    }).stdin?.end();
  });
  if (supported && canList && !options.forLaunch) {
    const models=await geminiModels(command).catch(()=>[]);
    if (models.length) return {command,report:{...status(true),models,message:'CLI 内置目录 · 会话开始时确认授权和模型'}};
  }
  return supported ? {command,report:status(true)}
    : {report:status(false,'protocol-unconfirmed','未能从本机命令帮助确认 ACP，请核对版本与运行环境。')};
}
module.exports={detect,engine};
