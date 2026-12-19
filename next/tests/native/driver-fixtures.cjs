'use strict';
const path=require('node:path');
const fs=require('node:fs');
const {once}=require('node:events');
const {createInterface}=require('node:readline');
const {fixture}=require('../fixture.cjs');
const runtime=path.resolve(__dirname,'../../out/runtime-'+require('../../cindy/version.json').agents+'/runtime.cjs');
const options={skip:process.platform==='win32'?'Requires executable POSIX fixtures':false,timeout:30000};

function codex(){
  const fs=require('node:fs');
  const home=process.env.HOME;
  const arg=process.argv.slice(2);
  if(process.env.UNRELATED||process.env.CLAUDE_CONFIG_DIR||process.env.DSH_HOME||process.env.OPENAI_API_KEY||process.env.NODE_OPTIONS)process.exit(56);
  const emit=row=>console.log(JSON.stringify(row));
  if(arg[0]==='app-server'&&arg[1]==='generate-json-schema'){
    if(home!==process.env.CODEX_HOME||!home.includes('crush-codex-schema-'))process.exit(13);
    const method=fs.existsSync(__dirname+'/unsupported')?'thread/start':'thread/resume';
    const out=arg[3];fs.mkdirSync(out);
    fs.writeFileSync(out+'/ClientRequest.json',JSON.stringify({oneOf:[{properties:{method:{enum:[method]},params:{$ref:'#/definitions/ThreadResumeParams'}}}],
      definitions:{ThreadResumeParams:{required:['threadId'],properties:{threadId:{type:'string'}}}}}));
    return;
  }
  if(arg[0]==='--version')return console.log('codex-cli 0.175.0');
  if(arg.join(' ')==='login status'){
    if(fs.existsSync(home+'/hold-login')){
      fs.writeFileSync(home+'/checking-login','');
      const timer=setInterval(()=>{
        if(!fs.existsSync(home+'/continue-login'))return;
        clearInterval(timer);
        console.log('Logged in using ChatGPT');
      },15);
      return;
    }
    if(fs.existsSync(home+'/login-result'))return console.log(fs.readFileSync(home+'/login-result','utf8'));
    if(fs.existsSync(home+'/logout')){console.log('Not logged in');process.exitCode=1;return;}
    return console.log('Logged in using account fixture-do-not-expose');
  }
  if(arg.join(' ')==='debug models --bundled')return emit({models:['local','alt'].map(slug=>({slug,visibility:'list',supported_in_api:true}))});
  if(arg.length!==1||arg[0]!=='app-server')process.exit(49);
  const record=message=>fs.appendFileSync(home+'/calls',message+'\n');
  const threadId='thread-001';let turnId='';let seq=0;
  const finish=status=>emit({method:'turn/completed',params:{threadId,turn:{id:turnId,status}}});
  require('node:readline').createInterface({input:process.stdin}).on('line',input=>{
    const {id,method,params:p,result}=JSON.parse(input);
    const answer=result=>emit({id,result});
    if(!method&&id===888){record(result.decision);return finish('completed');}
    if(method==='initialize')return answer({});
    if(method==='initialized')return;
    if(method==='model/list')return answer({data:[{model:'local',isDefault:true},{model:'alt'}]});
    if(method==='thread/start'||method==='thread/resume'){
      record(method);
      if(p.sandbox!=='read-only'||p.approvalPolicy!=='on-request'||(method==='thread/resume'&&p.threadId!==threadId))process.exit(20);
      return answer({thread:{id:fs.existsSync(home+'/mismatch')?'other-id':threadId},model:'local'});
    }
    if(method==='turn/interrupt'){
      record('interrupt');answer({});
      return finish(fs.existsSync(home+'/finished-first')?'completed':fs.existsSync(home+'/failed-first')?'failed':'interrupted');
    }
    if(method!=='turn/start')process.exit(40);
    const text=p.input[0].text;
    if(p.threadId!==threadId||p.sandboxPolicy.networkAccess!==false||p.approvalPolicy!=='on-request')process.exit(58);
    if(p.input.length!==1||p.input[0].type!=='text')process.exit(57);
    turnId='turn-'+(++seq);
    const message={threadId,turnId,itemId:'item'};
    record('turn/start '+p.sandboxPolicy.type+' '+p.model);
    if(text==='one-frame'||text==='pre-response'){
      const reply={id,result:{turn:{id:turnId}}};
      const notify=[
        {method:'item/agentMessage/delta',params:{...message,turnId:'foreign-turn',delta:'wrong'}},
        {method:'item/agentMessage/delta',params:{...message,delta:'batched'}},
        {method:'turn/completed',params:{threadId,turn:{id:turnId,status:'completed'}}},
      ];
      const rows=text==='one-frame'?[reply,...notify]:[...notify,reply];
      return process.stdout.write(rows.map(row=>JSON.stringify(row)).join('\n')+'\n');
    }
    answer({turn:{id:turnId}});
    if(text==='wait')return;
    if(text==='burst-events'||text==='burst-bytes'){
      const bytes=text==='burst-bytes',n=bytes?140:300;
      const delta=bytes?'夏'.repeat(3600):'x';
      for(let i=0;i<n;i++)emit({method:'item/agentMessage/delta',params:{...message,delta}});
      return finish('completed');
    }
    if(text==='crash'){console.error('RAW_VENDOR_ERROR');process.exit(21);}
    if(text==='permission'||text==='defer-permission'){
      const request=()=>emit({method:'item/commandExecution/requestApproval',id:888,params:{...message,command:'echo synthetic'}});
      if(text==='permission')return request();
      const timer=setInterval(()=>{
        if(!fs.existsSync(home+'/permission-ready'))return;
        clearInterval(timer);request();
      },20);
      timer.unref();
      return;
    }
    const complete=()=>{
      emit({method:'item/agentMessage/delta',params:{...message,threadId:'other',delta:'other-not-visible'}});
      emit({method:'item/agentMessage/delta',params:{...message,delta:'ok '+p.model}});
      finish('completed');
    };
    if(text==='slow')setTimeout(complete,850);
    else complete();
  });
}
function claude(){
  const fs=require('node:fs'),home=process.env.HOME;
  const arg=process.argv.slice(2);
  if(process.env.CODEX_HOME||process.env.OPENAI_API_KEY||process.env.UNRELATED)process.exit(66);
  if(arg[0]==='--version')return console.log('2.1.341 (Claude Code)');
  if(arg[0]==='--help')return console.log('--safe-mode --disable-slash-commands --permission-mode dontAsk --strict-mcp-config --tools --print --verbose --output-format stream-json --session-id --resume');
  if(arg.join(' ')==='auth status --json')return console.log(JSON.stringify({loggedIn:!fs.existsSync(home+'/claude-logout'),email:'fixture-do-not-expose'}));
  const expected=['--print','--verbose','--output-format','stream-json','--safe-mode','--disable-slash-commands','--strict-mcp-config','--permission-mode','dontAsk','--tools',''];
  if(JSON.stringify(arg.slice(0,-2))!==JSON.stringify(expected)||!['--session-id','--resume'].includes(arg.at(-2)))process.exit(38);
  let text='';process.stdin.setEncoding('utf8');process.stdin.on('data',chunk=>text+=chunk);
  process.stdin.on('end',()=>{
    fs.appendFileSync(home+'/claude-calls',arg.at(-2)+' '+arg.at(-1)+' '+Buffer.byteLength(text)+'\n');
    const session_id=fs.existsSync(home+'/claude-mismatch')?'other':arg.at(-1);
    console.log(JSON.stringify({type:'result',session_id,is_error:false,subtype:'success',result:'claude success'}));
  });
}
function acp(){
  const fs=require('node:fs'),home=process.env.HOME;
  const arg=process.argv.slice(2),flag=/[\\/]gemini(?:\.cjs)?$/.test(process.argv[1])?'--acp':'acp';
  if(process.env.CODEX_HOME||process.env.OPENAI_API_KEY||process.env.UNRELATED)process.exit(66);
  if(arg[0]==='--help')return console.log(flag==='--acp'?
    (fs.existsSync(home+'/legacy-gemini')?' --acp ':' --acp   --list-models '):' acp ');
  if(arg[0]==='--list-models')return console.log(fs.existsSync(home+'/invalid-models')?'invalid':JSON.stringify([{modelId:'gemini-2.5-pro'}]));
  if(arg[0]!==flag)process.exit(50);
  const send=row=>console.log(JSON.stringify({jsonrpc:'2.0',...row}));
  const sessionId='acp-test';
  require('node:readline').createInterface({input:process.stdin}).on('line',data=>{
    const {id,method,params}=JSON.parse(data);
    const answer=result=>send({id,result});
    if(method==='initialize'){
      if(flag==='--acp'&&fs.existsSync(home+'/gemini-signed-out'))
        return send({id,error:{code:-32000,message:'auth required fixture-do-not-expose'}});
      const cap=fs.existsSync(home+'/load')?{loadSession:true}:{sessionCapabilities:{resume:{}}};
      return answer({protocolVersion:1,agentCapabilities:cap});
    }
    fs.appendFileSync(home+'/acp-calls',method+'\n');
    if(method==='session/new'){
      if(fs.existsSync(home+'/drop-open'))process.exit(85);
      answer({sessionId});
      if(fs.existsSync(home+'/bad-idle'))setTimeout(()=>console.log('{'),150);
      return;
    }
    if(method==='session/resume'||method==='session/load'){
      if(params.sessionId!==sessionId)process.exit(82);
      return answer(fs.existsSync(home+'/acp-mismatch')?{sessionId:'foreign'}:{});
    }
    if(method==='session/prompt'){
      send({method:'session/update',params:{sessionId,update:{sessionUpdate:'agent_message_chunk',content:{type:'text',text:'acp success'}}}});
      return answer({stopReason:fs.existsSync(home+'/bad-stop')?'queued':'end_turn'});
    }
    process.exit(55);
  });
}

function client(input,output){
  const events=[],pending=new Map();
  let index=0;
  const lines=createInterface({input});
  const write=row=>output.write(JSON.stringify({jsonrpc:'2.0',...row})+'\n');
  output.on('error',()=>{});
  lines.on('line',s=>{
    const value=JSON.parse(s);
    if(value.method){events.push(value);return;}
    if(pending.has(value.id)){
      const {resolve,reject,timer}=pending.get(value.id);
      clearTimeout(timer);pending.delete(value.id);
      if(value.error)reject(Object.assign(Error(value.error.message),{kind:value.error.data?.kind,code:value.error.code}));
      else resolve(value.result);
    }
  });
  lines.once('close',()=>{
    for(const p of pending.values()){clearTimeout(p.timer);p.reject(Error('client disconnected'));}
    pending.clear();
  });
  function call(method,params={}){
    const id=++index;
    return new Promise((resolve,reject)=>{
      const timer=setTimeout(()=>{pending.delete(id);reject(Error('timeout: '+method));},12000);
      pending.set(id,{resolve,reject,timer});write({id,method,params});
    });
  }
  return {call,write,events};
}

async function until(fn,timeout=6500){
  const end=Date.now()+timeout;
  do{
    const value=await fn();
    if(value)return value;
    await new Promise(resolve=>setTimeout(resolve,35));
  }while(Date.now()<end);
  throw Error('condition timeout');
}
function nativeFixture(t){
  const f=fixture(t);
  f.executable('codex','('+codex.toString()+')()');
  f.executable('claude','('+claude.toString()+')()');
  for(const binary of ['gemini','dsh','agy'])f.executable(binary,'('+acp.toString()+')()');
  function launch(args,extra={}){
    const child=f.child(args,{UNRELATED:'private-marker',OPENAI_API_KEY:'synthetic',...extra});
    let stderr='';
    child.stderr.on('data',chunk=>stderr+=chunk);
    const api=client(child.stdout,child.stdin);
    const exit=once(child,'exit').then(([code])=>code);
    return {...api,child,exit,stderr:()=>stderr,stop(){child.stdin.end();return exit;}};
  }
  function start(args=[],extra={},binary=runtime){
    return launch([binary,'stdio','--workspace',f.workspace,'--enable','codex',...args],extra);
  }
  const touch=name=>fs.writeFileSync(path.join(f.home,name),'');
  const read=name=>fs.existsSync(path.join(f.home,name))?fs.readFileSync(path.join(f.home,name),'utf8').trim().split('\n'):[];
  return {...f,launch,start,touch,read};
}
module.exports={nativeFixture,options,runtime,client,until,codex,claude,acp};
