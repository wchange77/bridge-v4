'use strict';
// Generate a standalone diagnostic from the production plugin. The native
// executable must be supplied explicitly. No profile or account is imported.
const {createRequire}=require('node:module');
const path=require('node:path');

async function probe(){
  const fs=require('node:fs'),os=require('node:os'),path=require('node:path');
  const assert=require('node:assert/strict');
  const program=process.env.TEST_CODEX;
  if(!program||!path.isAbsolute(program)||!/^codex(?:\.exe)?$/i.test(path.basename(program)))throw Error('TEST_CODEX required');
  const root=fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(),'crush-logged-out-')));
  try{
    const original={};
    for(const k of ['SystemRoot','WINDIR','OS','PATHEXT','ComSpec','PROCESSOR_ARCHITECTURE']){
      if(process.env[k])original[k]=process.env[k];
    }
    const profile=path.join(root,'empty-profile');
    fs.mkdirSync(profile);
    process.env.HOME=root;
    process.env.USERPROFILE=root;
    process.env={...original,PATH:[path.dirname(program),path.dirname(process.execPath),
      process.platform==='win32'?path.join(original.SystemRoot,'System32'):'/usr/bin'].join(path.delimiter),
      HOME:root,USERPROFILE:root,CODEX_HOME:profile,TMPDIR:root,TEMP:root,TMP:root,
      APPDATA:root,LOCALAPPDATA:root,XDG_CONFIG_HOME:root,LANG:'en_US.UTF-8'};
    process.chdir(root);
    assert.equal(os.homedir()===root||fs.realpathSync(os.homedir())===root,true);
    const driver=require('./engine.cjs');
    const {locate}=require('./resolve.cjs');
    const cmd=locate('codex');
    assert.equal(fs.realpathSync(cmd.program),fs.realpathSync(program));
    assert.deepEqual(cmd.args,[]);
    const {report,command}=await driver.detect();
    assert.equal(command,undefined);
    assert.equal(report.available,false);
    assert.equal(report.reason,'sign-in-required');
    assert.equal(report.models,undefined);
    assert.equal(report.resumeMethod,undefined);
    assert.equal(await driver.canResume(cmd),true);
    console.log('CRUSH_QA_OK signed-out rejected and thread/resume schema verified',process.platform);
  }finally{
    process.chdir(path.dirname(root));
    fs.rmSync(root,{recursive:true,force:true,maxRetries:6,retryDelay:80});
  }
}
async function build(){
  const dir=path.resolve(__dirname,'../.work/cindy-100');
  const esbuild=createRequire(path.join(dir,'package.json'))('esbuild');
  const contents='('+probe.toString()+')().catch(e=>{console.log("CRUSH_QA_FAIL",e.code||e.name,e.stack?.match(/(?:probe|test)\\.cjs:\\d+/)?.[0]);process.exitCode=1})';
  const result=await esbuild.build({stdin:{contents,resolveDir:path.resolve(__dirname,'../plugins/agents/bridge-codex/node')},
    platform:'node',target:'node22',bundle:true,format:'cjs',write:false,legalComments:'none'});
  return result.outputFiles[0].text;
}
if(require.main===module) build().then(s=>process.stdout.write(s));
module.exports={build};
