'use strict';
const { execFile } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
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
async function detect() {
  if (engine.id === 'dsh' && process.platform === 'darwin')
    return {report:status(false,'not-supported','此适配器不接入 Mac 上的 DeepSeek 环境。')};
  const command = locate(engine.id);
  if (!command) return {report:status(false,'not-installed','未找到本机原生命令，请先检查安装。')};
  const supported = await new Promise(resolve => {
    execFile(command.program,[...command.args,'--help'],{
      env:environment(),timeout:10000,killSignal:'SIGKILL',encoding:'utf8',maxBuffer:262144,windowsHide:true,shell:false
    }, (err,out,stderr)=>{
      const help = (out+' '+stderr).replace(/\x1b\[[\d;]*m/g,'');
      if (err) return resolve(false);
      // Profile-based DSH installs ship the ACP app but do not expose an "acp" subcommand.
      if (engine.id === 'dsh' && help.includes('--profile') && bundledDsh(command, help)) {
        command.args.push('--profile');
        return resolve(true);
      }
      const listed = engine.id === 'gemini' ? /(?:^|\s)--acp(?:\s|$)/m.test(help)
        : /^\s*acp(?:\s|$)/mi.test(help);
      resolve(listed);
    }).stdin?.end();
  });
  return supported ? {command,report:status(true)}
    : {report:status(false,'protocol-unconfirmed','未能从本机命令帮助确认 ACP，请核对版本与运行环境。')};
}
module.exports={detect,engine};
