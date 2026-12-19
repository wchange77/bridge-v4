'use strict';
const assert=require('node:assert/strict');
const test=require('node:test');
const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');
const {spawnSync}=require('node:child_process');

const base=path.resolve(__dirname,'..');
const rows=[['bridge-gemini','gemini','--acp'],['bridge-deepseek','dsh','acp'],['bridge-agy','agy','acp']];
const probe={jsonrpc:'2.0',id:1,method:'engine/detect',params:{}};
function fixture(t) {
  const root=fs.mkdtempSync(path.join(require('node:os').tmpdir(),'crush-adapters-'));
  t.after(()=>fs.rmSync(root,{force:true,recursive:true}));
  const bin=path.join(root,'bin');fs.mkdirSync(bin);
  const logs=path.join(root,'events');
  function write(cmd,content) {
    fs.writeFileSync(path.join(bin,cmd),'#!'+process.execPath+'\n'+content,{mode:0o700});
  }
  function launch(name,file,input,flags=[]){
    const target=path.join(base,name,'node',file+'.cjs');
    return spawnSync(process.execPath,['-e','require(process.argv[1])',target,...flags],{
      cwd:root,encoding:'utf8',input,maxBuffer:1024*1024,timeout:5500,
      env:{PATH:bin,HOME:root,TMPDIR:root,CINDY_GHOST_ID:'fixture',UNRELATED_SETTING:'do-not-forward'}
    });
  }
  return {root,bin,write,logs,launch};
}
const posix={skip:process.platform==='win32'?'POSIX fake executables':false};
for(const [folder,key,flag] of rows) {
  test(folder+' has a local-only declarative entry',()=>{
    const pkg=require('../'+folder+'/ghost.json');
    assert.equal(pkg.harnesses[0].id,key);
    assert.equal(pkg.harnesses[0].protocol,'acp');
    assert.deepEqual(pkg.node.entries,[pkg.harnesses[0].entry]);
    assert.equal(pkg.node.inheritEnv,undefined);
    assert.equal(pkg.tools,undefined);
    assert.equal(pkg.network,undefined);
    if(process.env.CINDY_VALIDATOR){
      const result=require(path.resolve(process.env.CINDY_VALIDATOR)).validateGhostManifest(pkg);
      assert.equal(result.ok,true,result.reason);
    }
  });
  test(folder+' checks a fixed executable and preserves ACP data, permissions, cancellation and final bytes',posix,t=>{
    const f=fixture(t);
    f.write(key,[
      'const arg=process.argv.slice(2);',
      'if(arg.length!==1 || process.env.UNRELATED_SETTING || process.env.CINDY_GHOST_ID)process.exit(3);',
      "if(arg[0]==='--help'){console.log("+JSON.stringify('  '+flag+'   CLI help')+");process.exit(0)}",
      'if(arg[0]!=='+JSON.stringify(flag)+')process.exit(4);',
      "process.stderr.write('fixture-internal-only');",
      'process.stdin.pipe(process.stdout,{end:false});',
      "process.stdin.on('end',()=>process.stdout.write('final line'));"
    ].join('\n'));
    const check=f.launch(folder,'worker',JSON.stringify(probe)+'\n');
    assert.equal(check.status,0,check.stderr);
    assert.deepEqual(JSON.parse(check.stdout).result,{id:key,available:true});
    const msg=['initialize','session/new','session/prompt','session/request_permission','session/cancel']
      .map((method,i)=>JSON.stringify({jsonrpc:'2.0',method,id:i,params:{text:'问候 '+i}})).join('\n')
      +'\n'+JSON.stringify({text:'文'.repeat(76000)})+'\n';
    // The transport still preserves raw bytes. The desktop entry additionally
    // validates ACP frames and acquires an exclusive session lease.
    const actual=f.launch(folder,'native',msg);
    assert.equal(actual.status,0,actual.stderr);
    assert.equal(actual.stdout,msg+'final line');
    assert.equal(actual.stderr,'');
  });
  test(folder+' refuses unverified flags and invalid worker requests',posix,t=>{
    const f=fixture(t);
    f.write(key,'require("fs").writeFileSync('+JSON.stringify(f.logs)+',"spawned")');
    for(const flags of [['--cindy-account-dir','x'],['--cindy-remote-workspace'],['--cindy-guest-workspace'],['--cindy-host-tools-only'],['--other']]){
      const r=f.launch(folder,'acp','',flags);
      assert.notEqual(r.status,0);
      assert.equal(r.stdout,'');
      assert.equal(r.signal,null);
    }
    const rsp=f.launch(folder,'worker',[{...probe,method:'other'},{...probe,params:{command:'other'}}].map(x=>JSON.stringify(x)).join('\n')+'\n');
    assert.deepEqual(rsp.stdout.trim().split('\n').map(x=>JSON.parse(x).error.code),[-32601,-32602]);
    assert.equal(fs.existsSync(f.logs),false);
  });
  test(folder+' reports missing protocol support without starting the agent',posix,t=>{
    const f=fixture(t);
    f.write(key,'console.error("ordinary program");');
    const r=f.launch(folder,'worker',JSON.stringify(probe)+'\n');
    assert.equal(JSON.parse(r.stdout).result.available,false);
    assert.notEqual(f.launch(folder,'acp','').status,0);
  });
  test(folder+' publishes only the local status and coalesces refresh events',async()=>{
    let cb, requests=0;
    const updates=[];
    const sub={console,cindy:{onHostMessage:fn=>{cb=fn},node:{request:async({method})=>{
      assert.equal(method,'engine/detect');requests++;
      return {ok:true,result:{id:key,available:false,reason:'not-installed'}};
    }}},fetch:async(url,opts)=>{
      assert.equal(url,'/harnesses');assert.equal(opts.method,'PUT');
      updates.push(JSON.parse(opts.body));return {ok:true};
    }};
    vm.runInNewContext(fs.readFileSync(path.join(base,folder,'main.js'),'utf8'),sub);
    cb({type:'harnesses-refresh-requested'});
    await new Promise(resolve=>setImmediate(resolve));
    assert.equal(requests,1);
    assert.deepEqual(updates,[{harnesses:[{id:key,available:false,reason:'not-installed'}]}]);
  });
}
test('DeepSeek profile launcher uses --profile acp and never treats a help example as a command',posix,t=>{
  const f=fixture(t);
  f.write('dsh',[
    'const args=process.argv.slice(2);',
    'if (args[0]==="--help") {console.log("DeepSeek Harness profile\\n  --profile <name>\\n  dsh --profile acp");process.exit(0)}',
    'if(args.join(" ")!=="--profile acp")process.exit(4);',
    'if(!process.env.DSH_HOME)process.stdin.pipe(process.stdout);',
    "else require('node:readline').createInterface({input:process.stdin}).on('line',line=>{const {id}=JSON.parse(line);",
    "const result=id===1?{protocolVersion:1}:{sessionId:'sample',configOptions:[]};console.log(JSON.stringify({jsonrpc:'2.0',id,result}))});",
  ].join('\n'));
  const pkg=path.join(f.root,'node_modules','@deepseek-ai','dsh-acp-app');
  fs.mkdirSync(pkg,{recursive:true});
  fs.writeFileSync(path.join(f.root,'package.json'),JSON.stringify({name:'@deepseek-ai/dsh',bin:{dsh:'bin/dsh'}}));
  const detect=()=>JSON.parse(f.launch('bridge-deepseek','worker',JSON.stringify(probe)+'\n').stdout).result;
  assert.equal(detect().available,false);
  fs.writeFileSync(path.join(pkg,'package.json'),JSON.stringify({name:'@deepseek-ai/dsh-acp-app'}));
  assert.equal(detect().available,true);
  const r=f.launch('bridge-deepseek','native','initialize\n');
  assert.equal(r.status,0,r.stderr);
  assert.equal(r.stdout,'initialize\n');
});
function profileDeepSeek(){
  const fs=require('node:fs'),path=require('node:path');
  const args=process.argv.slice(2);
  if(args[0]==='--help')return console.log('DeepSeek Harness profile\n  --profile <name>\n  --patch <patch>');
  if(args.length!==4||args.slice(0,3).join(' ')!=='--profile acp --patch')process.exit(6);
  const dir=JSON.parse(fs.readFileSync(args[3],'utf8').split('root: ')[1]);
  if(!dir.includes('crush-engine-')||path.basename(dir)!=='sessions')process.exit(9);
  const home=process.env.HOME;
  const isolated=home!==path.dirname(path.dirname(process.argv[1]));
  const desktop=JSON.stringify(['deepseek-account','deepseek-flash']);
  const api=JSON.stringify(['deepseek-official','deepseek-v4-flash']);
  require('node:readline').createInterface({input:process.stdin}).on('line',message=>{
    const {id,method}=JSON.parse(message);
    const send=row=>console.log(JSON.stringify({jsonrpc:'2.0',id,...row}));
    if(method==='initialize')return send({result:{protocolVersion:1}});
    if(method!=='session/new')process.exit(10);
    fs.writeFileSync(path.join(dir,'session.v4.jsonl'),'{}');
    if(!isolated&&fs.existsSync(path.join(home,'signed-out')))
      return send({error:{code:-32000,message:'private login details'}});
    const ids=isolated?[api]:[api,desktop];
    return send({result:{sessionId:'test',configOptions:[{category:'model',options:ids.map(value=>({value,name:'private login details'}))}]}});
  });
}
test('DeepSeek separates API candidates from desktop access and honours a later ACP login challenge',posix,t=>{
  const f=fixture(t);
  f.write('dsh','('+profileDeepSeek.toString()+')()');
  const pkg=path.join(f.root,'node_modules','@deepseek-ai','dsh-acp-app');
  fs.mkdirSync(pkg,{recursive:true});
  fs.writeFileSync(path.join(f.root,'package.json'),JSON.stringify({name:'@deepseek-ai/dsh',bin:{dsh:'bin/dsh'}}));
  fs.writeFileSync(path.join(pkg,'package.json'),JSON.stringify({name:'@deepseek-ai/dsh-acp-app'}));
  const response=(method,params={})=>{
    const run=f.launch('bridge-deepseek','worker',JSON.stringify({...probe,method,params})+'\n');
    assert.equal(run.status,0);
    assert.doesNotMatch(run.stdout,/private login details/);
    return JSON.parse(run.stdout).result;
  };
  const first=response('engine/detect');
  assert.equal(first.reason,'desktop-models');
  assert.deepEqual(first.models.map(m=>m.group),['桌面登录','API']);
  assert.match(first.models[1].description,/单独配置 API/);
  const blocked=response('engine/detect',{probeNetwork:false});
  assert.equal(blocked.reason,'protocol-ready');
  assert.deepEqual(blocked.models.map(m=>m.group),['API']);
  assert.match(blocked.models[0].description,/单独配置 API/);
  fs.writeFileSync(path.join(f.root,'signed-out'),'');
  const info=response('engine/inspect');
  assert.deepEqual({auth:info.auth,available:info.available,send:info.capabilities.send,models:info.models},
    {auth:'required',available:false,send:false,models:[]});
});
test('a transient CLI startup failure retries discovery but never sends a prompt',posix,t=>{
  const f=fixture(t);
  f.write('gemini',[
    "const fs=require('node:fs'),file="+JSON.stringify(f.logs)+";",
    "const arg=process.argv.slice(2);fs.appendFileSync(file,arg.join(' ')+'\\n');",
    "if(fs.readFileSync(file,'utf8')==='--help\\n')process.exit(1);",
    "if(arg.join(' ')==='--help')console.log(' --acp ');else process.exit(3);"
  ].join('\n'));
  const discovered=f.launch('bridge-gemini','worker',JSON.stringify(probe)+'\n');
  assert.equal(JSON.parse(discovered.stdout).result.available,true);
  assert.equal(fs.readFileSync(f.logs,'utf8'),'--help\n--help\n');
});
test('passive Gemini refresh cannot mask an explicit ACP login challenge on a CLI with no catalogue',posix,t=>{
  const f=fixture(t);
  f.write('gemini',[
    "if(process.argv[2]==='--help'){console.log(' --acp ');process.exit(0)}",
    "if(process.argv[2]!=='--acp')process.exit(5);",
    "require('node:readline').createInterface({input:process.stdin}).on('line',line=>{",
    "const {id,method}=JSON.parse(line);require('node:fs').appendFileSync("+JSON.stringify(f.logs)+",method+'\\n');",
    "console.log(JSON.stringify({jsonrpc:'2.0',id,error:{code:-32000,message:'fixture-hidden'}}))});",
  ].join('\n'));
  const run=f.launch('bridge-gemini','worker',[probe,{...probe,method:'engine/inspect',id:2},
    {...probe,method:'engine/inspect',id:3}].map(x=>JSON.stringify(x)).join('\n')+'\n');
  assert.equal(run.status,0);
  assert.doesNotMatch(run.stdout,/fixture-hidden/);
  const replies=new Map(run.stdout.trim().split('\n').map(line=>{const {id,result}=JSON.parse(line);return [id,result];}));
  assert.deepEqual(replies.get(1),{id:'gemini',available:true});
  for(const id of [2,3]){
    assert.equal(replies.get(id).auth,'required');
    assert.equal(replies.get(id).capabilities.send,false);
  }
  assert.equal(fs.readFileSync(f.logs,'utf8'),'initialize\n');
});
test('Claude identifies launch options and FFSB without ever launching them',posix,t=>{
  const f=fixture(t);
  for(const k of ['reclaude','rec','claude-cage','claude','ffsb'])
    f.write(k,'require("fs").writeFileSync('+JSON.stringify(f.logs)+',"spawned")');
  const request={...probe,method:'claude/detect'};
  const r=f.launch('bridge-claude','worker',JSON.stringify(request)+'\n');
  const entries=JSON.parse(r.stdout).result;
  assert.equal(entries.length,4);
  assert.equal(entries.filter(x=>x.id==='reclaude').length,1);
  assert.ok(entries.every(x=>x.detected));
  assert.equal(entries.find(x=>x.id==='ffsb').command,'');
  assert.equal(entries.find(x=>x.id==='reclaude').command,'reclaude cli');
  assert.equal(fs.existsSync(f.logs),false);
  assert.equal(r.stdout.includes(f.root),false);
  const manifest=require('../bridge-claude/ghost.json');
  assert.equal(manifest.harnesses,undefined);
  if(process.env.CINDY_VALIDATOR)assert.ok(require(path.resolve(process.env.CINDY_VALIDATOR)).validateGhostManifest(manifest).ok);
});
