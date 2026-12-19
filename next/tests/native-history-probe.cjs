'use strict';

// Build a portable smoke test with the shipped source. Stub only the app-bound
// database, executor and registry. No user's history, models or network required.
const {createRequire} = require('node:module');
const path = require('node:path');

async function probe() {
  const assert = require('node:assert/strict');
  const fs = require('node:fs');
  const path = require('node:path');
  const os = require('node:os');
  const history = require('./nativeRestoreCore.ts');
  const {historyRevision,validateNativeFile} = require('./nativeShelfCore.ts');
  const {createSessionImportRemoteProvider} = require('./remoteResource.ts');
  const {read} = require('vessel-probe');
  const mac = process.platform === 'darwin';
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(),'crush-history-')));
  try {
    const profile = path.join(root,'测试 profile');
    const env = { DSH_HOME:profile };
    const folder = path.join(profile,'sessions');
    fs.mkdirSync(folder,{recursive:true});
    const file = path.join(folder,'fixture.jsonl');
    fs.writeFileSync(file,'{}\n');
    const item = {source:'deepseek',sourceSessionId:'test1',title:'Synthetic',
      locator:JSON.stringify({file,nativeIdConfirmed:true})};
    const stat = await validateNativeFile(item);
    assert.equal(stat.size,3n);
    for (const key of ['dev','ino','mtimeNs','ctimeNs']) assert.equal(typeof stat[key],'bigint');
    const high = 1n << 53n;
    for (const key of ['dev','ino','size','mtimeNs','ctimeNs']) {
      assert.notEqual(historyRevision({...stat,[key]:high}),historyRevision({...stat,[key]:high+1n}));
    }
    const revision = historyRevision(stat);
    assert.match(revision,/^[a-f0-9]{64}$/);
    assert.equal(historyRevision(await validateNativeFile(item)),revision);
    fs.appendFileSync(file,'{}\n');
    assert.notEqual(historyRevision(await validateNativeFile(item)),revision);
    assert.equal(history.nativeHistoryIdentity(item,env).matches,true);
    assert.equal(history.privateHistory('deepseek'),mac);
    assert.equal(history.privateSource({source:'t3',underlyingNativeKey:'deepseek:test1'}),mac);
    const view={ghostId:'bridge-deepseek',harnessId:'dsh',providerId:'acp-plugin:bridge-deepseek:dsh',
      availability:{state:'available',reason:'desktop-models'},models:[{id:'m',group:'桌面登录'}]};
    history.observeNativeRestore(view.ghostId,9,'session/load',env);
    assert.equal(history.restorePlan(item,[view],9,env).status,mac?'private':'session/load');
    assert.equal(history.restorePlan(item,[view],10,env).status,mac?'private':'archive');
    if (process.platform !== 'win32') {
      const alias = path.join(folder,'alias.jsonl');
      fs.symlinkSync(file,alias);
      await assert.rejects(validateNativeFile({...item,locator:JSON.stringify({file:alias})}),/unavailable/);
    }
    const provider = createSessionImportRemoteProvider();
    const client={primitives:['session-import','session-import-sources-v2']};
    const fetch = async id => (await provider.get({}, {ref:{id},client})).blocks[0].data;
    const scan = await fetch('scan');
    assert.equal(scan.total,mac?1:2);
    globalThis.crushFixtureOwnerLost=true;
    await assert.rejects(fetch('job:latest'),/synthetic-owner-changed/);
    delete globalThis.crushFixtureOwnerLost;
    assert.equal(JSON.stringify(scan).includes('hidden-fixture'),!mac);
    assert.equal((await fetch('job:latest')).status,mac?'missing':'done');
    if (mac) {
      await assert.rejects(provider.invoke({},{actionId:'import',client,input:{keys:['deepseek:test1']}}),/keys/);
      await assert.rejects(provider.invoke({},{actionId:'cancel',client,input:{requestId:'job1'}}),/requestId/);
      for(const kind of ['vessel/list','vessel/team']) {
        let requests=0;
        const result=await read(kind,process.platform,async()=>{requests++;});
        assert.equal(requests,0);
        assert.equal(result.status,'unsupported');
      }
      const result = await read('vessel/check',process.platform,async()=>({
        schema:'bridge.workspace/1',version:'0.5.1',current:'local',
        projects:[{project_id:'project1',repo:'demo/project1',access:'owner'}],
        devices:[{name:'peer1',current:false,age:0}],
      }));
      assert.equal(result.status,'summary');
      assert.deepEqual(result.projects,[]);
      assert.deepEqual(result.device.peers,[]);
      assert.equal(JSON.stringify(result).includes('project1'),false);
    }
    const codex={source:'codex',sourceSessionId:'codex1',title:'Synthetic',
      locator:JSON.stringify({file,home:profile,threadId:'codex1'})};
    const codexView={ghostId:'bridge-codex',harnessId:'codex',providerId:'acp-plugin:bridge-codex:codex',
      availability:{state:'available',reason:'signed-in'},models:[]};
    const config={CODEX_HOME:profile};
    const plan=(selected=config)=>history.restorePlan(codex,[codexView],11,selected).status;
    const remember=()=>history.beginNativeRestoreProbe(codexView.ghostId,11,config);
    remember()('thread/resume');
    assert.equal(plan(),'thread/resume');
    const alias=path.join(root,'测试 PROFILE');
    if(fs.existsSync(alias)){
      const named={CODEX_HOME:alias};
      assert.equal(history.nativeHistoryIdentity(codex,named).tag,history.nativeHistoryIdentity(codex,config).tag);
      assert.equal(plan(named),'thread/resume');
    }
    const swap=()=>{
      fs.renameSync(profile,profile+'.old');
      fs.mkdirSync(folder,{recursive:true});
      fs.writeFileSync(file,'{}\n');
    };
    swap();
    assert.equal(plan(),'archive');
    const delayed=remember();
    fs.renameSync(profile,profile+'.intermediate');
    fs.renameSync(profile+'.old',profile);
    delayed('thread/resume');
    assert.equal(plan(),'archive');
    remember()('thread/resume');
    assert.equal(plan(),'thread/resume');
    console.log('HISTORY_PROBE_OK',process.platform,process.arch,process.versions.node);
  } finally { fs.rmSync(root,{recursive:true,force:true}); }
}

async function build(root=path.resolve(process.env.CINDY_SOURCE||path.join(__dirname,'../.work/cindy-100'))) {
  const esbuild=createRequire(path.join(root,'package.json'))('esbuild');
  const mocks = {
    './sessionImportOwnership.js':"export const captureImportRequest=()=>({preSend(){if(globalThis.crushFixtureOwnerLost)throw Error('synthetic-owner-changed')}});",
    './scan.js':"export const scanImportSources=async()=>({candidates:[{key:'deepseek:test1',title:'hidden-fixture',source:'deepseek',dialogue:true},{key:'gemini:test2',source:'gemini',dialogue:true}],hiddenCounts:{cindy:0,temp:0,internal:0,imported:0}});",
    './executor.js':"export const importJob=()=>({status:'done',requestId:'job1',items:[{source:'deepseek',key:'deepseek:test1',title:'hidden-fixture'}]}),latestImportJob=importJob,beginImportRecovery=()=>{},recoverInterruptedImports=async()=>{},startImport=()=>{throw Error('unexpected-start')},cancelImport=()=>{throw Error('unexpected-cancel')};",
    '../device-link/remoteResourceRegistry.js':"export class RemoteResourceRegistryError extends Error{constructor(code,message){super(message);this.code=code}};export const remoteResourceRegistry={};",
  };
  const result=await esbuild.build({
    // Keep esbuild's relative module names independent of the caller's directory.
    absWorkingDir:path.resolve(__dirname,'..'),
    stdin:{contents:'('+probe.toString()+')().catch(e=>{console.error("HISTORY_PROBE_FAILED",e.code||e.name);process.exitCode=1});',
      resolveDir:path.join(root,'apps/desktop/src/main/session-import')},
    platform:'node',target:'node20',bundle:true,format:'cjs',write:false,legalComments:'none',
    define:{'process.env.BRIDGE_PERSONAL_BUILD':'"1"'},
    alias:{'vessel-probe':path.resolve(__dirname,'../plugins/vessel/bridge-vessel/node/vessel.cjs')},
    plugins:[{name:'synthetic',setup(builder){
      builder.onResolve({filter:/\.js$/},args=>Object.hasOwn(mocks,args.path)&&args.importer.endsWith('remoteResource.ts')
        ? {path:args.path,namespace:'synthetic'}:undefined);
      builder.onLoad({filter:/.*/,namespace:'synthetic'},args=>({contents:mocks[args.path]}));
    }}],
  });
  return result.outputFiles[0].text;
}
if(require.main===module) build().then(source=>process.stdout.write(source));
module.exports={build};
