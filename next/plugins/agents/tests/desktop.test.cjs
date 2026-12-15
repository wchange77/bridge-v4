
'use strict';
const assert=require('node:assert/strict');
const test=require('node:test');
const fs=require('node:fs');
const os=require('node:os');
const path=require('node:path');
const vm=require('node:vm');
const {spawnSync}=require('node:child_process');
const {catalog,handshake,deepSeekModels}=require('../src/discovery.cjs');

function macResolver(signed=true,userInstall=false,redirect=false){
  const invoked=[];
  const root=userInstall?'/fixture/Applications':'/Applications';
  const files=[
    root+'/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh',
    root+'/Gemini.app/Contents/MacOS/Gemini',
    root+'/Gemini.app/Contents/Helpers/agy'
  ];
  const f={
    realpathSync:p=>redirect&&files.includes(p)?'/another/command':p,
    readdirSync:()=>[],
    statSync:p=>({isFile:()=>files.includes(p)}),
    constants:{X_OK:1},accessSync:p=>{if(!files.includes(p))throw Error('absent');}
  };
  const ctx={module:{exports:{}},process:{platform:'darwin',env:{PATH:'/usr/bin'},cwd:()=>'/work'},
    require:id=>{
      if(id==='node:fs')return f;
      if(id==='node:os')return {homedir:()=>'/fixture'};
      if(id==='node:path')return path.posix;
      if(id==='node:child_process')return {spawnSync:(cmd,args,opts)=>{
        invoked.push({cmd,args,opts});return {status:signed?0:1};
      }};
      throw Error('unexpected');
    }};
  vm.runInNewContext(fs.readFileSync(path.resolve(__dirname,'../src/resolve.cjs'),'utf8'),ctx);
  return {...ctx.module.exports,invoked,files};
}
test('DeepSeek Desktop and the Gemini app helper are distinct from Gemini CLI',()=>{
  for (const user of [false,true]){
    const {locate,macEntry,invoked,files}=macResolver(true,user);
    const dsh=locate('dsh'),agy=locate('agy');
    assert.equal(dsh.program,files[0]);assert.equal(dsh.bundle,'deepseek');
    assert.equal(macEntry('gemini'),files[1]);assert.equal(locate('gemini'),null);
    assert.equal(agy.program,files[2]);assert.equal(agy.bundle,'gemini');
    assert.equal(locate('codex'),null);
    assert.equal(invoked.length,3);
    assert(invoked.every(r=>r.cmd==='/usr/bin/codesign'&&r.opts.shell===false&&r.args[2].includes('anchor apple generic')));
    assert(invoked[0].args[2].includes('com.deepseek.dsh'));
  }
});
test('declines unverified and redirected Mac app helpers',()=>{
  for(const resolver of [macResolver(false),macResolver(true,false,true)]){
    assert.equal(resolver.locate('dsh'),null);
    assert.equal(resolver.macEntry('gemini'),null);
    assert.equal(resolver.locate('agy'),null);
  }
});
test('ACP grouped selector preserves the exact provider/model pair without exposing extra fields',()=>{
  const id='["deepseek-official","deepseek-v4-flash"]';
  const opts={configOptions:[
    {id:'model',options:[{group:'a',name:'DeepSeek',options:[{name:'Flash',value:id,description:'private'}, {name:'bad',value:'invalid id'}]}]},
    {id:'model',options:[{value:id,name:'duplicate'},{value:'live-v4',name:'Live'}]},
    {id:'effort',options:[{name:'extra',value:'high'}]}]};
  assert.deepEqual(catalog(opts),[{id,name:'Flash',group:'DeepSeek'},{id:'live-v4',name:'Live'}]);
  assert.deepEqual(catalog({models:{availableModels:[{modelId:'one',name:'One'},{modelId:'one'},{modelId:'default'}]}}),[{id:'one',name:'One'}]);
  assert.equal(catalog({models:{availableModels:Array.from({length:301},(_,i)=>({modelId:'m-'+i}))}}).length,200);
});
function script(t,source) {
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),'agent-mocks-'));
  t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));
  const file=path.join(dir,'test.cjs');fs.writeFileSync(file,source);
  return {program:process.execPath,args:[file]};
}
test('routes from the account are preferred while the explicit API remains available',()=>{
  const api='["deepseek-official","deepseek-v4-flash"]';
  const member='["deepseek-account","deepseek-flash"]';
  const pro='["deepseek-account","deepseek-v4-pro"]';
  const rows=deepSeekModels([api,pro,'other','["other","unknown"]',member].map(id=>({id,name:'private label'})));
  assert.deepEqual(rows.map(m=>m.id),[member,pro,api]);
  assert.deepEqual(rows.map(m=>m.group),['桌面登录','桌面登录','API']);
  assert(!JSON.stringify(rows).includes('private label'));
});
test('live discovery writes the empty session only to the verified temporary log directory', async t=>{
  const mock=script(t,[
    "const fs=require('node:fs'),path=require('node:path');",
    "const config=fs.readFileSync(process.argv[process.argv.indexOf('--patch')+1],'utf8');",
    "const dir=JSON.parse(config.split('root: ')[1]);",
    "if(!dir.includes('crush-engine-')||path.basename(dir)!=='sessions')process.exit(9);",
    "const started=Date.now();",
    "require('node:readline').createInterface({input:process.stdin}).on('line',s=>{",
    "const {id,method}=JSON.parse(s);if(!['initialize','session/new'].includes(method))process.exit(8);",
    "if(id===2)fs.writeFileSync(path.join(dir,'session.v4.jsonl'),'{}');",
    "const result=id===1?{protocolVersion:1}:{sessionId:'one',configOptions:[{category:'model',options:[{value:Date.now()-started>400?'loaded':'too-early'}]}]};",
    "console.log(JSON.stringify({jsonrpc:'2.0',id,result}))})"
  ].join('\n'));
  const result=await handshake(mock,[],{temporaryLog:true});
  assert.equal(result.redirected,true);
  assert.deepEqual(result.models,[{id:'loaded',name:'loaded'}]);
});
test('the noninteractive login check uses session/list only and drops raw errors',async t=>{
  const mock=script(t,String.raw`
  const send=v=>console.log(JSON.stringify(v));
  require('node:readline').createInterface({input:process.stdin}).on('line',s=>{
    const {id,method,params}=JSON.parse(s);
    if(method==='initialize')send({id,jsonrpc:'2.0',result:{protocolVersion:1,agentCapabilities:{sessionCapabilities:{list:{}}}}});
    else if(method==='session/list'&&params.cwd===process.cwd()&&process.env.NO_BROWSER==='1')
      send({id,jsonrpc:'2.0',error:{code:-32000,message:'private login details'}});
    else process.exit(9);
  });`);
  assert.deepEqual(await handshake(mock,[]),{loginRequired:true});
});
test('an isolated catalogue starts with a disposable home, never sends a prompt and cleans up',async t=>{
  const note=path.join(path.dirname(script(t,'').args[0]),'dir');
  const mock=script(t,[
    "const fs=require('node:fs'),path=require('node:path');",
    "fs.writeFileSync("+JSON.stringify(note)+",process.env.HOME);",
    "if(path.resolve(process.env.DSH_HOME)!==path.resolve(process.env.HOME,'.dsh'))process.exit(1);",
    "require('node:readline').createInterface({input:process.stdin}).on('line',line=>{",
    "const {id,method}=JSON.parse(line);if(!['initialize','session/new'].includes(method))process.exit(2);",
    "const result=id===1?{protocolVersion:1}:{sessionId:'not-published',configOptions:[{category:'model',options:[{value:'model-a'}]}]};",
    "console.log(JSON.stringify({jsonrpc:'2.0',id,result}));});"
  ].join('\n'));
  assert.deepEqual(await handshake(mock,[],{isolated:true}),{ready:true,models:[{id:'model-a',name:'model-a'}]});
  assert.equal(fs.existsSync(fs.readFileSync(note,'utf8')),false);
});
test('bounds a probe when an executable never responds',async t=>{
  const mock=script(t,'setInterval(()=>{},1000);');
  const now=Date.now();assert.equal((await handshake(mock,[],{timeout:150})).timedOut,true);
  assert(Date.now()-now<4500);
});
test('the worker rejects unrelated environment overrides and links with credentials',()=>{
  const code=path.resolve(__dirname,'../bridge-agy/node/worker.cjs');
  const endpoint=new URL('http://localhost/');
  endpoint.username='example';
  const rows=[{PATH:'bad'},{HTTPS_PROXY:endpoint.href},{ALL_PROXY:'file:///tmp'},{NO_PROXY:'x\noutside'}];
  const child=spawnSync(process.execPath,[code],{encoding:'utf8',input:rows.map((probeNetwork,i)=>JSON.stringify({
    jsonrpc:'2.0',id:i,method:'engine/detect',params:{probeNetwork}})).join('\n')+'\n',timeout:6000});
  assert.equal(child.status,0);
  assert.deepEqual(child.stdout.trim().split('\n').map(r=>JSON.parse(r).error.code),rows.map(()=>-32602));
  assert(!child.stdout.includes('example'));
});
