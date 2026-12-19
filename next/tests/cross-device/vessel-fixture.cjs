'use strict';
// For the isolated tests only. No installed applications or real device profiles.
const fs=require('node:fs');
const path=require('node:path');
const http=require('node:http');
const {spawn,spawnSync}=require('node:child_process');
const {createHash,randomBytes}=require('node:crypto');
const {once}=require('node:events');
const {createInterface}=require('node:readline');
const assert=require('node:assert/strict');
const {setTimeout:delay}=require('node:timers/promises');
const {fixture}=require('../fixture.cjs');
const {codex,claude}=require('../native/driver-fixtures.cjs');

const binary='/opt/bridge';
const cli='/bundle/vessel.cjs';
const sha=v=>createHash('sha256').update(v).digest('hex');
const nonce=()=>randomBytes(16).toString('hex');
const token=()=> 'bvl_'+randomBytes(32).toString('base64url');
const route={from:'laptop',to:'workstation',project:'demo',repo:'demo',source:'codex'};
const worker={instance:nonce(),scope:sha('synthetic public workspace')};
const flags=r=>Object.entries(r).flatMap(([key,value])=>['--'+key,value]);
function write(file,data){
  fs.mkdirSync(path.dirname(file),{recursive:true,mode:0o700});
  const tmp=file+'.'+nonce();
  fs.writeFileSync(tmp,JSON.stringify(data),{flag:'wx',mode:0o600});
  fs.renameSync(tmp,file);
}
async function until(check,label='fixture',ms=15000){
  const end=Date.now()+ms;
  do{
    const value=await check();
    if(value)return value;
    await delay(40);
  }while(Date.now()<end);
  throw Error('timed out: '+label);
}
function syntheticCodex(){
  const body=codex.toString()
    .replace("const threadId='thread-001';","const threadId='thread-'+require('node:crypto').randomUUID();")
    .replace("if(text==='slow')",String.raw`if(text==='hold'){
      const timer=setInterval(()=>{
        if(!fs.existsSync(home+'/release'))return;
        clearInterval(timer);complete();
      },20);
      return;
    }
    if(text==='slow')`);
  assert(body.includes("home+'/release'")&&body.includes("'thread-'+require('node:crypto').randomUUID()"));
  return '('+body+')()';
}
function native(peer){
  peer.executable('codex',syntheticCodex());
  peer.executable('claude','('+claude.toString()+')()');
}
function calls(peer){
  try{return fs.readFileSync(path.join(peer.home,'calls'),'utf8').trim().split('\n');}
  catch(error){if(error.code==='ENOENT')return [];throw error;}
}
function turns(peer){
  return calls(peer).filter(row=>row.startsWith('turn/start ')).length;
}
function invoke(peer,args,prompt){
  const res=spawnSync(process.execPath,[cli,...args],{cwd:peer.workspace,env:peer.env,
    input:prompt,timeout:12000,maxBuffer:500000,encoding:'utf8'});
  if(res.error||!res.stdout)throw Error('no client response: '+args[0]);
  const body=JSON.parse(res.stdout);
  if(res.status!==0&&!body.error)throw Error('client exited: '+args[0]);
  return body;
}
function bind(peer,endpoint,token){
  write(path.join(peer.home,'.local/share/work.bridge.desktop/vessel-session.json'),{endpoint,token});
}
function manual(port,secret,body,headers={},query='',service='runs'){
  assert(['runs','control'].includes(service));
  const text=typeof body==='string'?body:JSON.stringify(body);
  return new Promise((resolve,reject)=>{
    const req=http.request({host:'127.0.0.1',port,agent:false,method:'POST',path:'/api/vessel/'+service+query,
      headers:{Authorization:'Bearer '+secret,'X-Bridge':'1','Content-Type':'application/json',...headers}},res=>{
      const chunks=[];
      res.on('data',chunk=>chunks.push(chunk));
      res.on('error',reject);
      res.on('end',()=>{try{
        const json=JSON.parse(Buffer.concat(chunks));
        if(res.statusCode===200){
          assert.equal(json.schema,'crush.'+service+'/1');
          assert.equal(res.headers['cache-control'],'no-store');
        }
        const reason=res.statusCode===503&&json.error?.includes('出站凭据熔断')?'egress':undefined;
        resolve({code:res.statusCode,body:json.data,...(reason?{reason}:{})});
      }catch{reject(Error('invalid vessel reply: '+res.statusCode));}});
    });
    req.setTimeout(6000,()=>req.destroy(Error('timeout')));
    req.on('error',()=>reject(Error('vessel offline')));
    req.end(text);
  });
}
async function fleet(t,routes=[route],install=native){
  assert.equal(process.env.CRUSH_ISOLATED_VESSEL,'1');
  const vessel=fixture(t),sender=fixture(t),receiver=fixture(t);
  const directory=path.join(vessel.home,'service');
  const config=path.join(directory,'config.json'),policy=path.join(directory,'vessel-runs.json');
  const members=path.join(directory,'members/members.json'),sessions=path.join(directory,'members/sessions.json');
  const accounts={alice:{role:'member',status:'active'},outsider:{role:'owner',status:'active'}};
  const registry={version:1,members:accounts,projects:{demo:{repo:'demo',added:10}},
    grants:{alice:{demo:'handback'}}};
  const permissions={schema:'crush.run-policy/1',generation:1,routes:routes.map(route=>({member:'alice',route}))};
  write(config,{bind:'127.0.0.1',vessel_host_health:false,vessel_git_root:path.join(vessel.home,'git'),
    vessel_shared_root:path.join(vessel.home,'shared')});
  write(members,registry);
  write(policy,permissions);
  const credentials={},links={sessions:{},tokens:{}};
  function enroll(device,member='alice',alias=device){
    const secret=token(),key=sha(secret);
    links.tokens[key]={id:key.slice(0,12),member,device,created:Date.now()/1000-5,exp:Date.now()/1000+3600};
    credentials[alias]=secret;
    write(sessions,links);
  }
  for(const device of new Set(routes.flatMap(r=>[r.from,r.to])))enroll(device);
  enroll(routes[0].from,'outsider','other');
  let server,port=0;
  async function stop(signal='SIGTERM'){
    if(!server||server.exitCode!==null||server.signalCode!==null)return;
    const closed=once(server,'close');server.kill(signal);await closed;
  }
  t.after(()=>stop('SIGKILL'));
  async function start(){
    const p=spawn(binary,['--app',vessel.workspace,'--state',directory,'--profile','vessel','--port',String(port)],
      {cwd:vessel.workspace,env:vessel.env,stdio:['ignore','ignore','pipe']});
    server=p;
    let started;
    createInterface({input:p.stderr}).on('line',line=>{
      const match=line.match(/http:\/\/127\.0\.0\.1:(\d+)/);
      if(match)started=Number(match[1]);
    });
    await until(()=>{
      if(p.exitCode!==null)throw Error('vessel failed to start');
      return started;
    },'vessel launch');
    if(port)assert.equal(started,port);
    port=started;
  }
  await start();
  const endpoint='http://127.0.0.1:'+port;
  bind(sender,endpoint,credentials[routes[0].from]);
  bind(receiver,endpoint,credentials[routes[0].to]);
  install(receiver);
  function request(device,action,r=routes[0],headers={},query=''){
    return manual(port,credentials[device]||'missing',action.op==='list'?action:{op:'run',route:r,action},headers,query);
  }
  async function ok(...args){
    const {code,body}=await request(...args);
    assert.equal(code,200,'operation '+args[1].op+' / '+code);
    return body;
  }
  return {sender,receiver,vessel,endpoint,port,directory,config,registry,members,sessions,credentials,permissions,
    links,policy,ok,request,start,stop,enroll};
}

function daemon(f,r=route){
  const p=f.receiver.child([cli,'work',...flags(r),'--public','--workspace',f.receiver.workspace]);
  const events=[];
  p.stderr.resume();
  createInterface({input:p.stdout}).on('line',line=>events.push(JSON.parse(line)));
  const find=(event,state)=>events.find(e=>e.event===event&&(!state||e.state===state));
  async function online(){
    await until(()=>{
      if(p.exitCode!==null||find('worker','recovery-only'))throw Error('worker not ready: '+JSON.stringify(events));
      return find('worker','online');
    },'ready');
  }
  return {p,events,find,online,async stop(){
    if(p.exitCode!==null||p.signalCode!==null)return;
    const done=once(p,'exit');p.kill('SIGINT');await done;
  }};
}
module.exports={syntheticCodex,fleet,nonce,sha,route,worker,manual,until,calls,turns,write,flags,daemon,invoke,bind};

function controlled(f,mode='normal',r=route){
  const p=f.receiver.child(['/qa/tests/cross-device/vessel-step.cjs',mode,JSON.stringify(r)]);
  const events=[];
  p.stderr.resume();
  createInterface({input:p.stdout}).on('line',line=>events.push(JSON.parse(line)));
  const find=event=>events.find(e=>e.event===event);
  async function step(){
    const index=events.length;
    p.stdin.write('tick\n');
    return until(()=>{
      if(p.exitCode!==null)throw Error('controlled worker exited');
      return events.slice(index).find(e=>e.event==='step');
    },'step '+mode);
  }
  return {events,p,find,step,async stop(){
    if(p.exitCode!==null||p.signalCode!==null)return;
    const done=once(p,'exit');p.stdin.end('stop\n');await done;
  }};
}
module.exports.controlled=controlled;
