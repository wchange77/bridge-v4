'use strict';
// Local, explicitly selected CLI only. No provider environment, pairing codes,
// terminal injection, transcript access, shell command or remote selector.
const fs=require('node:fs'),path=require('node:path');
const {execFile}=require('node:child_process');
const {check,digest,Fault}=require('../../packages/protocol/index.cjs');

const required={
  'worktree current':[],
  'orchestration run-show':['id'],
  'orchestration task-create':['run','from','spec'],
  'orchestration task-list':['run'],
  'orchestration dispatch':['run','task','to','from','dry-run'],
  'orchestration dispatch-show':['task'],
};
function schema(data){
  check(data?.schemaVersion===1&&Number.isInteger(data.commandCount)&&data.commandCount>0&&
    data.commandCount<=2000&&Array.isArray(data.commands)&&data.commandCount===data.commands.length,'unsupported');
  for(const [name,flags] of Object.entries(required)){
    const rows=data.commands.filter(x=>x.command===name);
    check(rows.length===1&&rows[0].argumentMode==='parsed'&&Array.isArray(rows[0].flags)&&
      ['json',...flags].every(k=>rows[0].flags.includes(k))&&
      !/retired|deprecated/i.test(rows[0].summary),'unsupported');
  }
  return {schema:1,commands:data.commandCount};
}
function executable(file){
  check(typeof file==='string'&&path.isAbsolute(file)&&!/^[/\\]{2}/.test(file)&&
    !/[\x00-\x1f\x7f]/.test(file)&&!/\.(bat|cmd|ps1)$/i.test(file),'denied');
  const real=fs.realpathSync(file);
  const s=fs.lstatSync(real,{bigint:true});
  check(s.isFile()&&(!process.getuid||([0n,BigInt(process.getuid())].includes(s.uid)&&!(s.mode&0o002n))),'denied');
  return {real,stamp:digest([real,s.dev,s.ino,s.mtimeNs,s.size,s.ctimeNs].map(String))};
}
function program({binary,entry},root){
  const bin=executable(binary);
  const cli=entry?executable(entry):null;
  if(cli)check(path.basename(cli.real)==='index.js'&&path.basename(path.dirname(cli.real))==='cli','denied');
  const env={LANG:'C.UTF-8',PATH:process.platform==='win32'?
    path.join(process.env.SystemRoot,'System32'):'/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin'};
  for(const key of ['HOME','USERPROFILE','APPDATA','LOCALAPPDATA','SystemRoot','WINDIR','TEMP','TMP','TMPDIR'])
    if(process.env[key])env[key]=process.env[key];
  if(cli)env.ELECTRON_RUN_AS_NODE='1';
  const send=async(name,flags=[])=>{
    check(name==='agent-context'||Object.hasOwn(required,name),'unsupported');
    check(executable(binary).stamp===bin.stamp&&(!cli||executable(entry).stamp===cli.stamp),'integrity');
    const args=[...(cli?[cli.real]:[]),...name.split(' '),...flags,'--json'];
    return new Promise((resolve,reject)=>{
      execFile(bin.real,args,{cwd:root,env,encoding:'utf8',shell:false,windowsHide:true,
        timeout:8000,killSignal:'SIGKILL',maxBuffer:1024*1024},(error,out)=>{
        if(error){reject(new Fault(error.killed?'timeout':'unavailable'));return;}
        try{
          const row=JSON.parse(out);
          if(name==='agent-context')return resolve(schema(row));
          check(row?.ok===true&&row.result&&typeof row.result==='object'&&
            typeof row._meta?.runtimeId==='string'&&/^[a-zA-Z0-9_.:-]{1,160}$/.test(row._meta.runtimeId),'mismatch');
          resolve({data:row.result,runtime:digest(row._meta.runtimeId)});
        }catch(e){reject(e instanceof Fault?e:new Fault('invalid'));}
      });
    });
  };
  return {send,stamp:digest([bin.stamp,cli?.stamp??null])};
}
module.exports={program,schema};
