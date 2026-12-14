'use strict';
const {createInterface} = require('node:readline');
const {locate} = require('./resolve.cjs');

function detect() {
  const found=name=>Boolean(locate(name));
  const cage=locate('claude-cage');
  const reclaude=found('reclaude');
  const claude=found('claude');
  const ffsb=found('ffsb');
  return [
    { id:'cage', title:'Claude Cage', detected:!!cage, command:cage ?
      (cage.program.endsWith('/Cage.app/Contents/Resources/cage')? '"/Applications/Cage.app/Contents/Resources/cage" claude'
        :/\\resources\\cage\.exe$/i.test(cage.program) ? '& "$env:LOCALAPPDATA\\Programs\\Cage\\resources\\cage.exe" claude':'claude-cage claude'):'',
      detail:'在原隔离环境核对独占、连接和项目，再使用原始入口。' },
    { id:'reclaude', title:'ReClaude', detected:reclaude, command:reclaude?'reclaude cli':'',
      detail:'沿用已绑定的上游环境。不会打开新登录或切换账号。' },
    { id:'claude', title:'Claude Code', detected:claude, command:claude?'claude':'',
      detail:'已安装与已登录分开判断。请使用原生终端。' },
    { id:'ffsb', title:'FFSB · 连接条件', detected:ffsb, command:'',
      detail:ffsb&&claude?'先在 FFSB 确认连接状态，再使用上面的 Claude Code。':'只检查程序入口，不推断线路状态。' },
  ];
}

createInterface({input:process.stdin,terminal:false}).on('line',line=>{
  let id=null;
  const send=data=>process.stdout.write(JSON.stringify({jsonrpc:'2.0',id,...data})+'\n');
  try{
    const row=JSON.parse(line);
    if(row?.jsonrpc!=='2.0'|| !(Number.isSafeInteger(row.id)||typeof row.id==='string'))
      return send({error:{code:-32600,message:'Invalid request'}});
    id=row.id;
    if(row.method!=='claude/detect')return send({error:{code:-32601,message:'Unknown method'}});
    if(row.params!=null&&(Array.isArray(row.params)||typeof row.params!=='object'||Object.keys(row.params).length))
      return send({error:{code:-32602,message:'No parameters allowed'}});
    return send({result:detect()});
  }catch{send({error:{code:-32603,message:'Detection failed'}})}
});
