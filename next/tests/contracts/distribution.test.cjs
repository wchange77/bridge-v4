'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const {createHash}=require('node:crypto');
const {runtime}=require('../native/driver-fixtures.cjs');
const {manifest}=require('../../packages/plugin-sdk/index.cjs');
const {request}=require('../../packages/protocol/index.cjs');
const root=path.dirname(runtime);
const digest=bytes=>createHash('sha256').update(bytes).digest('hex');

test('portable runtime contains only the manifest set and approved per-engine code',()=>{
  const checksums=new Map();
  for(const row of fs.readFileSync(path.join(root,'SHA256SUMS'),'utf8').trimEnd().split('\n')){
    const match=/^([a-f0-9]{64})  ([a-zA-Z0-9_./-]+)$/.exec(row);
    assert.ok(match);
    const [,sha,file]=match;
    assert.ok(!path.isAbsolute(file)&&!file.includes('..')&&!checksums.has(file));
    const full=path.join(root,file);
    assert.equal(fs.realpathSync(full),full);
    assert.equal(digest(fs.readFileSync(full)),sha,file);
    checksums.set(file,sha);
  }
  const contents=fs.readdirSync(root,{recursive:true})
    .filter(file=>!fs.lstatSync(path.join(root,file)).isDirectory())
    .map(file=>file.split(path.sep).join('/'));
  assert.deepEqual(contents.sort(),[...checksums.keys(),'SHA256SUMS'].sort());
  const {catalog,approved,version}=require(path.join(root,'adapters/builtins.json'));
  assert.equal(version,require('../../cindy/version.json').agents);
  const enabled=catalog.map(manifest).filter(m=>m.transport!=='optional-plugin');
  assert.deepEqual(enabled.map(m=>m.source).sort(),['antigravity','claude','codex','deepseek','gemini','zcode']);
  assert.deepEqual(Object.keys(approved).sort(),enabled.map(m=>m.source).sort());
  const projected=new Set();
  for(const meta of enabled){
    assert.equal(meta.version,version);
    const prefix='adapters/'+meta.source+'/node/';
    for(const [file,sha]of Object.entries(approved[meta.source])){
      assert.equal(checksums.get(prefix+file),sha);
      projected.add(prefix+file);
      if(file.startsWith('packages/'))assert.equal(checksums.get(file),sha);
    }
    assert.deepEqual(require(path.join(root,prefix,'adapter.json')),meta);
  }
  assert.deepEqual([...projected].sort(),contents.filter(f=>/^adapters\/[^/]+\/node\//.test(f)).sort());
});

test('packaged guide matches source and all example protocol requests are non-mutating',()=>{
  const text=fs.readFileSync(path.join(root,'README.md'),'utf8');
  assert.equal(text,fs.readFileSync(path.join(__dirname,'../../docs/runtime/README.md'),'utf8').replaceAll('\r\n','\n'));
  const samples=Array.from(text.matchAll(/^(\{"jsonrpc":.*\})$/gm),v=>request(JSON.parse(v[1])));
  assert.deepEqual(samples.map(v=>v.method),['runtime/list','runtime/status','runtime/plugins','adapter/inspect','session/list']);
  assert.equal(new Set(samples.map(v=>v.id)).size,samples.length);
});

const version=require('../../cindy/version.json').agents;
test('all six guides name the same version of each service the user can start',()=>{
  const names={runtime:'README',vessel:'VESSEL',control:'CONTROL',messages:'MESSAGES',workflow:'WORKFLOW',orca:'ORCA'};
  for(const [service,doc] of Object.entries(names)){
    const file=doc+'.md';
    const text=fs.readFileSync(path.join(path.dirname(root),service+'-'+version,file),'utf8');
    assert.equal(text,fs.readFileSync(path.join(__dirname,'../../docs/runtime',file),'utf8').replaceAll('\r\n','\n'));
    const references=[...text.matchAll(/\bcrush-(runtime|vessel|control|messages|workflow|orca)-(\d+\.\d+\.\d+)\.zip\b/g)];
    assert.ok(references.some(([,key])=>key===service),file);
    for(const [,key,release] of references)assert.equal(release,version,file+' '+key);
  }
});


const bundle=kind=>path.join(path.dirname(root),kind+'-'+version);
function verifyExtension(original,kind,extra){
  const combined=bundle(kind);
  const common=fs.readdirSync(original,{recursive:true})
    .filter(file=>!fs.lstatSync(path.join(original,file)).isDirectory()&&file!=='SHA256SUMS')
    .map(file=>file.split(path.sep).join('/'));
  const guide=kind.toUpperCase()+'.md';
  assert(!common.some(name=>name.startsWith('services/'+kind+'/')));
  const sums=fs.readFileSync(path.join(combined,'SHA256SUMS'),'utf8').trim().split('\n');
  const names=sums.map(line=>{
    const [sha,name]=line.split('  ');
    assert(name&&!path.isAbsolute(name)&&!name.includes('..'));
    const full=path.join(combined,name);
    assert.equal(fs.realpathSync(full),full);
    const data=fs.readFileSync(full);
    assert.equal(digest(data),sha);
    if(common.includes(name))assert.deepEqual(data,fs.readFileSync(path.join(original,name)));
    else if(kind==='messages'&&name==='assets/crush.png'){
      assert.deepEqual(data,fs.readFileSync(path.join(__dirname,'../..',name)));
      assert.equal(sha,'72664f78ce7369734ccfe053b84389dffd0bd06b45b4cff8e7928a9b838f0b46');
    }
    else if(name===kind+'.cjs')assert.equal(data.toString(),"'use strict';\nrequire('./services/"+kind+"/cli.cjs').main();\n");
    else{
      const source=name===guide?'docs/runtime/'+guide:name;
      const expected=fs.readFileSync(path.join(__dirname,'../..',source),'utf8').replaceAll('\r\n','\n');
      assert.equal(data.toString(),expected);
    }
    return name;
  });
  assert.deepEqual(names,[...common,...extra,kind+'.cjs',guide].sort());
  const disk=fs.readdirSync(combined,{recursive:true})
    .filter(file=>!fs.lstatSync(path.join(combined,file)).isDirectory())
    .map(file=>file.split(path.sep).join('/'));
  assert.deepEqual(disk.sort(),[...names,'SHA256SUMS'].sort());
}

test('optional vessel bundle adds just the audited receiver without changing the local runtime',()=>{
  assert(fs.readdirSync(root,{recursive:true}).every(name=>!name.includes('vessel')&&!name.includes('messages')));
  verifyExtension(root,'vessel',[
    'plugins/vessel/bridge-vessel/node/vessel.cjs','services/vessel/worker.cjs','services/vessel/cli.cjs','services/vessel/port.cjs',
  ]);
});

test('the opt-in messages bundle preserves the vessel client and adds only audited service files',()=>{
  const vessel=bundle('vessel');
  assert(fs.readdirSync(vessel,{recursive:true}).every(name=>!name.includes('messages')));
  verifyExtension(vessel,'messages',[
    'manifest.json','delivery.cjs','room.cjs','ledger.cjs','gateway.cjs','mobile.cjs','inbox.cjs',
    'local.cjs','cli.cjs','web/index.html','web/app.js','web/app.css','web/icon.svg',
    'web/app.webmanifest','web/sw.js',
  ].map(name=>'services/messages/'+name).concat('assets/crush.png','packages/plugin-sdk/shared-view.cjs'));
});

test('the control bundle is independent of messages and omitted from baseline runtimes',()=>{
  for(const pathRoot of [root,bundle('vessel'),bundle('messages')]){
    assert(fs.readdirSync(pathRoot,{recursive:true}).every(name=>!name.includes('services/control')&&!name.includes('control.cjs')));
  }
  verifyExtension(bundle('vessel'),'control',[
    'manifest.json','cli.cjs','crypto.cjs','direct.cjs','guard.cjs','peer.cjs','station.cjs','transfer.cjs',
  ].map(name=>'services/control/'+name));
});

test('workflow is a detachable vessel extension and the external Orca executable is never required for native workflows',()=>{
  for(const kind of ['vessel','messages','control']){
    const entries=fs.readdirSync(bundle(kind),{recursive:true}).map(p=>p.split(path.sep).join('/'));
    assert(!entries.some(p=>p.startsWith('services/workflow/')||p.startsWith('services/orca/')));
  }
  verifyExtension(bundle('vessel'),'workflow',[
    'manifest.json','project.cjs','contract.cjs','verification.cjs','reporter.mjs','store.cjs','plan.cjs','native.cjs',
    'remote.cjs','scheduler.cjs','commands.cjs','lead.cjs','cli.cjs',
  ].map(name=>'services/workflow/'+name));
  verifyExtension(bundle('workflow'),'orca',[
    'manifest.json','command.cjs','adapter.cjs','cli.cjs',
  ].map(name=>'services/orca/'+name));
});

test('passive workflow and Orca metadata cannot touch profiles, spawn commands or connect to a service',t=>{
  assert.deepEqual(passive(t,'workflow').dependencies,['bridge-vessel']);
  assert.deepEqual(passive(t,'orca').dependencies,['crush-workflow']);
});

function passive(t,name){
  const home=fs.mkdtempSync(path.join(require('node:os').tmpdir(),'crush-describe-'));
  t.after(()=>fs.rmSync(home,{recursive:true,force:true}));
  const filename=path.join(bundle(name),name+'.cjs');
  const guard=[
    "const blocked=()=>{process.exitCode=81;throw Error('passive only')};",
    "const net=require('node:net'); net.Socket.prototype.connect=net.Server.prototype.listen=blocked;",
    "const proc=require('node:child_process'); for(const name of Object.keys(proc))proc[name]=blocked;",
    "globalThis.fetch=blocked;require(process.argv[1]);",
  ].join('\n');
  const child=require('node:child_process').spawnSync(process.execPath,['-e',guard,filename,'describe'],{
    cwd:home,encoding:'utf8',timeout:12000,
    env:{HOME:home,USERPROFILE:home,PATH:path.dirname(process.execPath),SystemRoot:process.env.SystemRoot},
  });
  assert.equal(child.status,0,child.stderr);
  assert.deepEqual(fs.readdirSync(home),[]);
  const info=JSON.parse(child.stdout);
  assert.equal(info.version,version);
  assert.equal(info.id,'crush-'+name);
  assert.equal(info.launch,'on-demand');
  assert.equal(info.health,'passive');
  assert.deepEqual(info.tools,[]);
  assert.deepEqual(info.platforms,['linux','darwin','win32']);
  return info;
}

test('describing control cannot contact a device, launch an agent or open a listener',t=>{
  const info=passive(t,'control');
  assert.deepEqual(info.surfaces,['desktop','cli']);
  assert.equal(info.freshnessMs,1200);
  assert.deepEqual(info.dependencies,['bridge-vessel']);
  assert.deepEqual(info.capabilities,['consent-pairing','terminal','screen','file-offer','encrypted-relay','direct']);
});

test('describing the messages bundle is passive and does not create a user profile',t=>{
  const info=passive(t,'messages');
  assert.deepEqual(info.roles,['view','read','send']);
  assert.deepEqual(info.engines,['codex','claude']);
  assert.deepEqual(info.channels,['wechat','wecom','feishu','lark','dingtalk','telegram','discord','slack','plugin','imessage']);
});
