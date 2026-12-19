'use strict';
// A suite is trusted local operator code. Neither the project nor a chat,
// a plugin or a remote ticket supplies the suite, executable or arguments.
const fs=require('node:fs');
const path=require('node:path');
const {pathToFileURL}=require('node:url');
const {spawn}=require('node:child_process');
const {createHash}=require('node:crypto');
const {performance}=require('node:perf_hooks');
const {check,digest,only}=require('../../packages/protocol/index.cjs');

const command='node:test-v1';
const reporter=path.join(__dirname,'reporter.mjs');
const limit=30000,skew=60000,lifetime=600000;
const validHash=s=>typeof s==='string'&&/^[a-f0-9]{64}$/.test(s)&&!/^0+$/.test(s);
const validId=s=>typeof s==='string'&&/^[a-f0-9]{32}$/.test(s);
const trusted=new WeakSet(),minted=new WeakSet();
function configure(root,config){
  if(config===undefined)return;
  only(config,['file','sha256']);
  const {file,sha256}=config;
  check(typeof file==='string'&&path.isAbsolute(file)&&file.endsWith('.test.cjs')&&validHash(sha256),'denied');
  const distance=path.relative(fs.realpathSync(root),fs.realpathSync(file));
  check(distance==='..'||distance.startsWith('..'+path.sep)||path.isAbsolute(distance),'denied');
  const pinned=Object.freeze({file,sha256});
  readSuite(pinned);
  trusted.add(pinned);
  return pinned;
}
function readSuite({file,sha256}){
  const s=fs.lstatSync(file);
  check(s.isFile()&&s.nlink===1&&s.size>0&&s.size<=256*1024&&
    (!process.getuid||(s.uid===process.getuid()&&!(s.mode&0o022))),'denied');
  const code=fs.readFileSync(file);
  check(code.length===s.size&&createHash('sha256').update(code).digest('hex')===sha256,'integrity');
  return code;
}

// Feed the exact pinned bytes on stdin. No shell, inherited model environment,
// write, child-process or native-addon privileges. This is not a sandbox for
// hostile code. The operator must trust the suite and its dependencies.
function launch(root,code){
  const env={LANG:'C'};
  for(const key of ['SystemRoot','WINDIR'])if(process.env[key])env[key]=process.env[key];
  const args=['--no-warnings','--permission','--allow-fs-read=.','--allow-fs-read='+reporter,
    '--test-reporter='+pathToFileURL(reporter).href,'--input-type=commonjs','-'];
  return new Promise((resolve,reject)=>{
    const job=spawn(process.execPath,args,{cwd:root,env,windowsHide:true,shell:false,
      stdio:['pipe','pipe','pipe','pipe'],timeout:limit,killSignal:'SIGKILL'});
    const outputs=[createHash('sha256'),createHash('sha256')];
    let invalid=false,size=0,packet='';
    function abort(){invalid=true;job.kill('SIGKILL');}
    job.once('error',reject);
    for(const stream of job.stdio)stream.on('error',abort);
    for(const [i,stream] of [job.stdout,job.stderr].entries()){
      stream.on('data',chunk=>{
        size+=chunk.length;
        if(size>1024*1024)abort();
        else outputs[i].update(chunk);
      });
    }
    job.stdio[3].setEncoding('utf8').on('data',chunk=>{
      if(packet.length+chunk.length>1024)abort();
      else packet+=chunk;
    });
    job.once('close',(exitCode,signal)=>{
      try{
        check(!invalid&&signal===null&&exitCode===0,'denied');
        const row=only(JSON.parse(packet),['ok','passed','results']);
        check(row.ok===true&&Number.isSafeInteger(row.passed)&&row.passed>0&&validHash(row.results),'denied');
        const artifact=digest(['workflow-artifact-v1',packet,...outputs.map(h=>h.digest('hex'))]);
        resolve({exitCode,passed:row.passed,artifact});
      }catch(error){reject(error);}
    });
    job.stdin.end(code);
  });
}
// Called synchronously at the same one-shot dispatch barrier as the native
// turn. In particular a reconnect, a model message and a receipt lookup
// cannot start any process. The only await follows spawn().
async function execute({config,root,spec,requestId,checkProject}){
  check(spec.role==='verify'&&trusted.has(config),'missing');
  const code=readSuite(config);
  checkProject();
  const started=Date.now(),clock=performance.now();
  const result=await launch(root,code);
  const finished=Date.now();
  check(finished>=started&&finished-started<=limit&&performance.now()-clock<=limit,'timeout');
  checkProject();
  readSuite(config);
  const value=Object.freeze({run:spec.run,task:spec.task,attempt:requestId,head:spec.head,
    command,suite:config.sha256,started,finished,...result});
  minted.add(value);
  return value;
}

function fingerprint(e,p){
  return digest(['crush-workflow-test-v1',e.run,e.task,e.attempt,e.head,p.actor,p.session,p.decision,
    e.command,e.suite,e.started,e.finished,e.exitCode,e.passed,e.artifact,e.report]);
}
function attach(value,report,p){
  check(minted.delete(value),'denied');
  const execution={...value,report};
  return {...p,execution,digest:fingerprint(execution,p)};
}
function validate(e,p){
  only(e,['run','task','attempt','head','command','suite','started','finished','exitCode','passed','artifact','report']);
  check(p.decision==='pass'&&[e.run,e.task,e.attempt].every(validId)&&new Set([e.run,e.task,e.attempt]).size===3&&
    e.head===p.head&&e.command===command&&[e.suite,e.artifact,e.report].every(validHash)&&
    Number.isSafeInteger(e.started)&&Number.isSafeInteger(e.finished)&&e.started>0&&
    e.finished>=e.started&&e.finished-e.started<=limit&&e.exitCode===0&&
    Number.isSafeInteger(e.passed)&&e.passed>0&&e.passed<=1000000&&p.digest===fingerprint(e,p),'mismatch');
  return {...e};
}
function matches(p,spec,attempt,at,received){
  try{
    const e=validate(p.execution,p);
    return spec.role==='verify'&&e.run===spec.run&&e.task===spec.task&&e.head===spec.head&&
      e.attempt===attempt&&Number.isSafeInteger(at)&&Number.isSafeInteger(received)&&
      received>=at&&e.started>=at-skew&&e.finished<=received+skew&&received-e.finished<=lifetime;
  }catch{return false;}
}
module.exports={configure,execute,attach,validate,matches};
