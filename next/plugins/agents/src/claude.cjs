'use strict';
// Standalone runtime only. The desktop launcher still only discovers programs.
// No shell, credential file, optional launcher or user-provided CLI argument.
const {execFile,spawn}=require('node:child_process');
const {homedir}=require('node:os');
const {locate,environment,activeProfile}=require('./resolve.cjs');
const {frames,request,check,only,line,errorBody,Fault}=require('./packages/protocol/index.cjs');
const {capabilities}=require('./packages/agent-core/capabilities.cjs');
const meta=require('./adapter.json');
const UUID=/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/;
let child,checking,stopped=false;
const output=body=>process.stdout.write(line({jsonrpc:'2.0',...body}));
function run(cmd,args){
  check(!stopped,'disconnected');
  return new Promise(resolve=>{
    const probe=execFile(cmd.program,[...cmd.args,...args],{
      cwd:homedir(),env:environment(cmd.program,'claude'),encoding:'utf8',shell:false,windowsHide:true,
      maxBuffer:192*1024,timeout:7000,killSignal:'SIGKILL',
    },(error,out)=>{
      checking=undefined;
      resolve({ok:!error&&!stopped,out});
    });
    checking=probe;
    probe.stdin?.on('error',()=>{});probe.stdin?.end();
  });
}
async function inspect(){
  const cmd=locate('claude');
  const report=(reason,version)=>capabilities(meta,{id:'claude',reason,version,available:reason==='signed-in'});
  if(!cmd)return {info:report('not-installed')};
  try{activeProfile('claude');}catch{return {info:report('profile-unavailable')};}
  const version=await run(cmd,['--version']);
  const match=version.ok&&/^(\d+\.\d+\.\d+)\s+\(Claude Code\)/i.exec(version.out.trim());
  if(!match)return {info:report('protocol-unconfirmed')};
  const help=await run(cmd,['--help']);
  const required=['--safe-mode','--disable-slash-commands','--permission-mode','dontAsk','--strict-mcp-config',
    '--tools','--print','--verbose','--output-format','stream-json','--session-id','--resume'];
  if(!help.ok||!required.every(flag=>help.out.includes(flag)))return {info:report('protocol-unconfirmed',match[1])};
  const status=await run(cmd,['auth','status','--json']);
  let login;
  try{login=JSON.parse(status.out).loggedIn;}catch{}
  const ok=login===true&&status.ok;
  return {cmd:ok?cmd:null,info:report(ok?'signed-in':login===false?'sign-in-required':'login-unconfirmed',match[1])};
}
function interrupt(){
  if(child&&child.exitCode===null&&child.signalCode===null){
    child.kill('SIGTERM');
    setTimeout(()=>{if(child.exitCode===null&&child.signalCode===null)child.kill('SIGKILL');},1200).unref();
  }
}
async function invoke(message){
  request(message);
  const p=message.params??{};
  if(message.method==='engine/inspect'){only(p,[]);return (await inspect()).info;}
  check(message.method==='turn/start','unsupported');
  only(p,['sessionId','text','first']);
  check(typeof p.sessionId==='string'&&UUID.test(p.sessionId)&&typeof p.first==='boolean'&&
    typeof p.text==='string'&&p.text.trim().length>0&&Buffer.byteLength(p.text)<=256*1024);
  const {cmd,info}=await inspect();
  check(!stopped,'disconnected');
  check(cmd,info.auth==='required'?'login':'unavailable');
  const args=[...cmd.args,'--print','--verbose','--output-format','stream-json','--safe-mode',
    '--disable-slash-commands','--strict-mcp-config','--permission-mode','dontAsk','--tools','',
    p.first?'--session-id':'--resume',p.sessionId];
  return new Promise((resolve,reject)=>{
    let result,failure;
    child=spawn(cmd.program,args,{env:environment(cmd.program,'claude'),shell:false,windowsHide:true,stdio:['pipe','pipe','ignore']});
    const broken=error=>{failure=error;interrupt();};
    child.once('error',()=>reject(new Fault('unavailable')));
    child.stdin.on('error',()=>broken(new Fault('disconnected')));
    frames(child.stdout,row=>{
      if(row.session_id!==undefined)check(row.session_id===p.sessionId,'mismatch');
      if(row.type!=='result')return;
      check(!result&&row.session_id===p.sessionId&&row.is_error===false&&row.subtype==='success'&&
        typeof row.result==='string'&&Buffer.byteLength(row.result)<=1024*1024,'unknown');
      result={sessionId:p.sessionId,text:row.result,stopReason:'end_turn'};
    },broken,4*1024*1024);
    child.once('close',code=>{
      if(!failure&&code===0&&result)resolve(result);
      else reject(failure??new Fault('unknown'));
    });
    child.stdin.end(p.text);
  });
}
if(process.argv.length!==2)process.exitCode=2;
else{
  let started=false;
  const stop=()=>{
    if(stopped)return;
    stopped=true;
    process.exitCode=1;
    checking?.kill('SIGKILL');
    interrupt();process.stdin.pause();
  };
  process.once('SIGTERM',stop);process.once('SIGINT',stop);process.stdout.once('error',stop);
  frames(process.stdin,message=>{
    check(!started);started=true;
    invoke(message).then(result=>{if(!stopped)output({id:message.id,result});},
      e=>{if(!stopped)output({id:message.id,error:errorBody(e)});});
  },stop);
  process.stdin.once('end',()=>{if(checking||child?.exitCode===null)stop();});
}
