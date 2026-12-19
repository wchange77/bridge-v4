'use strict';
const fs=require('node:fs');
const os=require('node:os');
const path=require('node:path');
const {spawn,spawnSync}=require('node:child_process');
function fixture(t){
  const home=fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(),'crush-test-')));
  const workspace=path.join(home,'work tree');
  const bin=path.join(home,'.local','bin');
  const state=path.join(home,'.crush-runtime');
  const env={HOME:home,USERPROFILE:home,APPDATA:home,LOCALAPPDATA:home,XDG_CONFIG_HOME:home,
    LANG:'en_US.UTF-8',TEMP:home,TMP:home,TMPDIR:home,
    PATH:[bin,path.dirname(process.execPath),process.platform==='win32'?path.join(process.env.SystemRoot,'System32'):'/usr/bin'].join(path.delimiter)};
  for(const key of ['SystemRoot','SystemDrive','WINDIR','OS','ComSpec','PATHEXT','PROCESSOR_ARCHITECTURE']){
    if(process.env[key])env[key]=process.env[key];
  }
  for(const dir of [workspace,bin])fs.mkdirSync(dir,{mode:0o700,recursive:true});
  const children=[];
  t.after(async()=>{
    for(const p of children)if(p.exitCode===null&&p.signalCode===null){
      const exit=require('node:events').once(p,'exit');p.kill('SIGKILL');await exit;
    }
    fs.rmSync(home,{recursive:true,force:true,maxRetries:10,retryDelay:80});
  });
  function run(script,args=[],extra={}){
    return spawnSync(process.execPath,['-e',script,...args],{env:{...env,...extra},cwd:workspace,encoding:'utf8',timeout:13000});
  }
  function child(args,extra={}){
    const p=spawn(process.execPath,args,{env:{...env,...extra},cwd:workspace,stdio:'pipe'});
    children.push(p);
    return p;
  }
  function executable(name,text){
    fs.writeFileSync(path.join(bin,name),'#!'+process.execPath+'\n'+text,{mode:0o700,flag:'wx'});
  }
  return {home,workspace,bin,state,env,run,child,executable};
}
module.exports={fixture};
