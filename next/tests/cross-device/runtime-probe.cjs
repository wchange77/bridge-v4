'use strict';
// Produce a self-contained public fixture. No project, host profile, login
// material or control-plane configuration is needed on the target machine.
const fs=require('node:fs');
const path=require('node:path');
const {createHash}=require('node:crypto');
const {runtime,codex,claude,acp,client}=require('../native/driver-fixtures.cjs');

async function probe(archive,programs,guardSource,workerSource,previous,roundTrip){
  const fs=require('node:fs'),os=require('node:os'),path=require('node:path');
  const assert=require('node:assert/strict');
  const {spawn}=require('node:child_process'),{once}=require('node:events');
  const {createInterface}=require('node:readline');
  const {createHash}=require('node:crypto');
  const client=CLIENT;
  const root=fs.realpathSync(__dirname),win=process.platform==='win32';
  assert.equal(fs.realpathSync(os.homedir()),root);
  assert.equal(fs.realpathSync(os.tmpdir()),root);
  assert.equal(fs.realpathSync(process.cwd()),root);
  const pkg=path.join(root,'bundle');
  function install(pkg,archive){
    fs.mkdirSync(pkg);
    for(const [relative,sha,encoded]of archive){
      const file=path.resolve(pkg,relative),bytes=Buffer.from(encoded,'base64');
      assert.ok(file.startsWith(pkg+path.sep));
      assert.equal(createHash('sha256').update(bytes).digest('hex'),sha);
      fs.mkdirSync(path.dirname(file),{recursive:true});
      fs.writeFileSync(file,bytes,{flag:'wx'});
    }
  }
  install(pkg,archive);
  const home=path.join(root,'profile'),bin=path.join(home,'.local','bin');
  const workspace=path.join(root,'public 工作区'),profile=path.join(home,'custom'),other=path.join(home,'other');
  for(const d of [workspace,profile,other,bin])fs.mkdirSync(d,{recursive:true,mode:0o700});
  const packages={
    codex:'@openai/codex',claude:'@anthropic-ai/claude-code',
    gemini:'@google/gemini-cli',dsh:'@deepseek-ai/dsh',
  };
  for(const [name,packageName]of Object.entries(packages)){
    const program=programs[name];
    if(win){
      const base=path.join(bin,'node_modules',packageName);
      fs.mkdirSync(base,{recursive:true});
      fs.writeFileSync(path.join(bin,name+'.cmd'),'@exit /b 37\r\n');
      fs.writeFileSync(path.join(base,'package.json'),JSON.stringify({name:packageName,bin:{[name]:name+'.cjs'}}));
      fs.writeFileSync(path.join(base,name+'.cjs'),program);
    }else{
      const launcher=path.join(bin,name);
      fs.writeFileSync(launcher,'#!'+process.execPath+'\n'+program,{mode:0o700,flag:'wx'});
      // A data volume can show 0700 and still reject executable files.
      // Stop before discovery can consult any installed launchers.
      try{fs.accessSync(launcher,fs.constants.X_OK);}
      catch{console.log(previous?'RUNTIME_UPGRADE_FAIL':'NATIVE_CORE_FAIL','fixture-not-executable');process.exitCode=1;return;}
    }
  }
  const env={...process.env,HOME:home,USERPROFILE:home,APPDATA:home,LOCALAPPDATA:home,CODEX_HOME:profile,
    PATH:bin+path.delimiter+process.env.PATH};
  const cleanup=path.join(root,'check-guard.mjs');
  fs.writeFileSync(path.join(root,'crushFileWorker.js'),workerSource,{flag:'wx'});
  fs.writeFileSync(cleanup,"import os from 'node:os';\nconst __dirname=import.meta.dirname;\n"+guardSource+[
    'if(fs.realpathSync(os.homedir())!==fs.realpathSync(process.argv[2]))process.exit(61);',
    'let count=0;',
    "try{await guardGitMutation(['worktree','remove','--force',process.cwd()],process.cwd(),async()=>{count++;});}",
    "catch(error){if(!error.message.includes('工作树'))process.exit(62);}",
    "process.stdout.write(count?'free':'blocked');",
  ].join('\n'),{flag:'wx'});
  function guard(expected){
    const probe=require('node:child_process').spawnSync(process.execPath,[cleanup,home],
      {env:{...env,BRIDGE_PERSONAL_BUILD:'1'},cwd:workspace,timeout:10000,encoding:'utf8'});
    assert.equal(probe.status,0);assert.equal(probe.stdout,expected);
  }
  function checkPrograms(env,bin,pkg){
    const lookup=require('node:child_process').spawnSync(process.execPath,['-e',
      "for(const n of process.argv.slice(3)){const c=require(process.argv[1]).locate(n);if(!c||!(c.args[0]||c.program).startsWith(process.argv[2]))process.exit(1)}",
      path.join(pkg,'adapters','resolve.cjs'),bin+path.sep,...Object.keys(packages)],{env,cwd:workspace,timeout:8000});
    assert.equal(lookup.status,0);
  }
  checkPrograms(env,bin,pkg);
  const cli=path.join(pkg,'runtime.cjs');
  const children=[];
  function boot(override={},sources=['codex'],flags=[],entry=cli){
    const child=spawn(process.execPath,[entry,'stdio','--workspace',workspace,...sources.flatMap(s=>['--enable',s]),...flags],{
      cwd:workspace,env:{...env,...override},stdio:['pipe','pipe','ignore'],windowsHide:true});
    children.push(child);
    const exit=once(child,'exit').then(([status])=>status);
    return {...client(child.stdout,child.stdin),stop(){child.stdin.end();return exit;},exit};
  }
  try{
    if(previous){
      const old=path.join(root,'old');
      install(old,previous);
      checkPrograms(env,bin,old);
      await roundTrip({old,current:pkg,
        read:name=>fs.existsSync(path.join(home,name))?fs.readFileSync(path.join(home,name),'utf8').trim().split('\n'):[],
        launch:dir=>boot({},['codex','claude'],[],path.join(dir,'runtime.cjs'))});
      console.log('RUNTIME_UPGRADE_OK',process.platform,process.version,
        'upgrade-099 rollback-099 reupgrade receipt duplicate unknown review draft confirm-once');
      return;
    }
    const a=boot(),b=boot(),c=boot({CODEX_HOME:other});
    const source='codex';
    assert.equal((await a.call('runtime/list')).adapters.filter(a=>a.enabled).length,1);
    const passive = await a.call('runtime/plugins');
    assert.equal(passive.protocol,1);
    assert.equal(passive.plugins.length,7);
    assert(passive.plugins.every(p => !p.loaded && !p.active && p.extension.health === 'passive'));
    assert(passive.plugins.filter(p => p.enabled).every(p => p.source === 'codex'));
    assert(!JSON.stringify(passive).includes(home));
    assert.equal((await a.call('adapter/inspect',{source})).capabilities.resume,'thread/resume');
    const {key}=await a.call('session/create',{source,requestId:'begin'});
    assert.match(key,/^crush1\.[0-9a-f]{64}$/);
    await assert.rejects(b.call('session/resume',{source,key,requestId:'resume'}),e=>e.kind==='occupied');
    guard('blocked');
    assert.equal((await c.call('session/list',{source})).sessions.length,0);
    const item=await c.call('session/create',{source,requestId:'other'});
    assert.notEqual(item.key,key);
    const alias=path.join(home,'CUSTOM');
    if(fs.existsSync(alias)){
      const reference=fs.statSync(profile,{bigint:true}),candidate=fs.statSync(alias,{bigint:true});
      assert(reference.dev===candidate.dev&&reference.ino===candidate.ino);
      const alternate=boot({CODEX_HOME:alias});
      const rows=await alternate.call('session/list',{source});
      assert.deepEqual(rows.sessions.map(row=>row.key),[key]);
      await assert.rejects(alternate.call('session/resume',{source,key,requestId:'alias-resume'}),e=>e.kind==='occupied');
      assert.equal(await alternate.stop(),0);
    }
    await assert.rejects(c.call('operation/get',{source,requestId:'begin'}),e=>e.kind==='conflict');
    fs.renameSync(other,other+'.retained');
    fs.mkdirSync(other,{mode:0o700});
    await assert.rejects(c.call('turn/send',{source,key:item.key,requestId:'wrong-profile',text:'fixture'}),e=>e.kind==='mismatch');
    await assert.rejects(c.call('session/list',{source}),e=>e.kind==='mismatch');
    await c.call('session/close',{key:item.key});
    await a.call('session/close',{key});
    assert.equal((await b.call('session/resume',{source,key,requestId:'resume'})).key,key);
    const send={source,key,text:'synthetic prompt',requestId:'once'};
    assert.equal((await b.call('turn/send',send)).status,'done');
    assert.equal((await b.call('turn/send',send)).duplicate,true);
    assert.deepEqual(b.events.map(event=>event.params.text),['ok local']);
    assert.equal((await b.call('adapter/disable',{source})).status,'disabled');
    assert.equal((await b.call('runtime/status')).projectBusy,false);
    assert.equal((await b.call('operation/get',{source,requestId:'once'})).status,'done');
    guard('free');
    assert.equal((await b.call('adapter/enable',{source})).status,'enabled');
    const resume={source,key,requestId:'reopen'};
    await b.call('session/resume',resume);
    await assert.rejects(b.call('turn/send',{source,key,text:'crash',requestId:'lost'}),e=>e.kind==='unknown');
    guard('blocked');
    const unknown=(await b.call('session/list',{source})).sessions[0];
    assert.equal(unknown.state,'unknown');
    await b.call('session/review',{source,key,confirmed:true,updated:unknown.updated});
    guard('free');
    await Promise.all([a.stop(),b.stop(),c.stop()]).then(codes=>assert.deepEqual(codes,[0,0,0]));
    const calls=fs.readFileSync(path.join(home,'calls'),'utf8').trim().split('\n');
    assert.deepEqual(calls,['thread/start','thread/start','thread/resume','turn/start readOnly local','thread/resume','turn/start readOnly local']);
    // The synthetic program only records the decision. It never executes a
    // command. Hold its request until the original adapter has been disabled.
    const stopped=boot({},[source],['--allow-write']);
    await stopped.call('session/resume',{source,key,requestId:'before-stop'});
    const turn=stopped.call('turn/send',{source,key,requestId:'late',text:'defer-permission',write:true});
    turn.catch(()=>{});
    const trace=()=>fs.readFileSync(path.join(home,'calls'),'utf8').trim().split('\n');
    const deadline=Date.now()+8000;
    while(trace().at(-1)!=='turn/start workspaceWrite local'){
      assert(Date.now()<deadline);
      await new Promise(resolve=>setTimeout(resolve,30));
    }
    assert.equal((await stopped.call('adapter/disable',{source})).status,'draining');
    fs.writeFileSync(path.join(home,'permission-ready'),'',{flag:'wx'});
    assert.equal((await turn).status,'done');
    assert.deepEqual(trace().slice(calls.length),['thread/resume','turn/start workspaceWrite local','decline']);
    assert.equal(stopped.events.some(e=>e.params.type==='approval'),false);
    assert.equal((await stopped.call('runtime/status')).approvals,0);
    assert.equal((await stopped.call('operation/get',{source,requestId:'late'})).status,'done');
    assert.equal(await stopped.stop(),0);
    guard('free');
    if(process.platform==='darwin')assert.notEqual(await boot({},['deepseek']).exit,0);
    const mix=boot({},['gemini','claude']);
    const g=await mix.call('session/create',{source:'gemini',requestId:'gemini-1'});
    const c1=await mix.call('session/create',{source:'claude',requestId:'claude-1'});
    assert.notEqual(c1.key,g.key);
    assert.equal((await mix.call('session/list',{source:'claude'})).sessions[0].firstMessagePending,true);
    const proposal=await mix.call('handoff/prepare',{from:g.key,to:c1.key,text:'selected'});
    const confirm={hash:proposal.hash,token:proposal.token,confirmed:true,requestId:'explicit'};
    await assert.rejects(mix.call('handoff/confirm',{...confirm,confirmed:false}),e=>e.kind==='denied');
    assert.equal(fs.existsSync(path.join(home,'claude-calls')),false);
    assert.equal((await mix.call('handoff/confirm',confirm)).status,'done');
    await assert.rejects(mix.call('handoff/confirm',confirm),e=>e.kind==='stale');
    assert.equal(await mix.stop(),0);
    const opened=boot({},['gemini','claude']);
    for(const [source,key] of [['gemini',g.key],['claude',c1.key]]){
      assert.equal((await opened.call('session/resume',{source,key,requestId:source+'-reopen'})).key,key);
      assert.equal((await opened.call('turn/send',{source,key,text:'hi',requestId:source+'-send'})).status,'done');
    }
    assert.equal(await opened.stop(),0);
    const records=name=>fs.readFileSync(path.join(home,name),'utf8').trim().split('\n');
    const native=records('claude-calls').map(line=>line.split(' '));
    assert.deepEqual(native.map(x=>[x[0],x[2]]),[['--session-id','8'],['--resume','2']]);
    assert.equal(native[0][1],native[1][1]);
    assert.deepEqual(records('acp-calls'),['session/new','session/resume','session/prompt']);
    const offline={from:g.key,to:c1.key,source:'gemini',target:'claude',requestId:'offline',text:'offline'};
    const request={source:offline.target,requestId:offline.requestId};
    const idle=boot({},['gemini','claude']);
    const saved=await idle.call('handoff/save',offline);
    assert.equal(saved.status,'draft');
    assert.equal((await idle.call('handoff/save',offline)).expires,saved.expires);
    assert.equal((await idle.call('runtime/list')).adapters.filter(a=>a.loaded).length,0);
    await assert.rejects(idle.call('handoff/restore',offline),e=>e.kind==='missing');
    assert.equal(await idle.stop(),0);
    const back=boot({},['gemini','claude']);
    for(const [source,key] of [['gemini',g.key],['claude',c1.key]]){
      assert.equal((await back.call('session/resume',{source,key,requestId:source+'-back'})).key,key);
    }
    assert.equal((await back.call('operation/get',request)).status,'draft');
    await assert.rejects(back.call('handoff/restore',{...offline,text:'different'}),e=>e.kind==='conflict');
    const recovery=await back.call('handoff/restore',offline);
    const checked={requestId:request.requestId,confirmed:true,token:recovery.token,hash:recovery.hash};
    await assert.rejects(back.call('handoff/confirm',{...checked,confirmed:false}),e=>e.kind==='denied');
    assert.equal(records('claude-calls').length,2);
    assert.equal((await back.call('handoff/confirm',checked)).status,'done');
    await assert.rejects(back.call('handoff/confirm',checked),e=>e.kind==='stale');
    assert.equal(await back.stop(),0);
    const reader=boot({},['gemini','claude']);
    assert.equal((await reader.call('operation/get',request)).status,'done');
    await assert.rejects(reader.call('handoff/restore',offline),e=>e.kind==='stale');
    assert.equal(records('claude-calls').length,3);
    assert.equal(await reader.stop(),0);
    const restricted=boot({},['deepseek','claude'],['--private']);
    assert.equal((await restricted.call('session/list',{source:'claude'})).sessions.length,0);
    const d=await restricted.call('session/create',{source:'deepseek',requestId:'public-fixture-dsh'});
    const peer=await restricted.call('session/create',{source:'claude',requestId:'public-fixture-claude'});
    await assert.rejects(restricted.call('handoff/prepare',{from:d.key,to:peer.key,text:'excluded'}),e=>e.kind==='private');
    assert.equal((await restricted.call('turn/send',{source:'deepseek',key:d.key,text:'fixture',requestId:'dsh-send'})).status,'done');
    assert.equal(records('claude-calls').length,3);
    await assert.rejects(restricted.call('handoff/save',{...offline,source:'deepseek',from:d.key,to:peer.key}),e=>e.kind==='private');
    assert.equal(await restricted.stop(),0);
    guard('free');
    // Keep the same local-only transport policy, including under long macOS homes.
    const serveArgs=[cli,'serve','--workspace',workspace,'--enable','codex'];
    if(win){
      const unavailable=require('node:child_process').spawnSync(process.execPath,serveArgs,
        {env,cwd:workspace,timeout:8000,encoding:'utf8',windowsHide:true});
      assert.equal(unavailable.status,1);
      assert.equal(unavailable.stdout,'');
    }else{
      const alternate=path.join(root,'本机工作目录 '.repeat(7).trim());
      fs.mkdirSync(alternate,{mode:0o700});
      const options={cwd:workspace,env:{...env,HOME:alternate,USERPROFILE:alternate},stdio:['pipe','pipe','ignore']};
      const daemon=spawn(process.execPath,serveArgs,options);
      children.push(daemon);
      const [chunk]=await Promise.race([once(daemon.stdout,'data'),
        once(daemon.stdout,'end').then(()=>{throw Error('no endpoint')})]);
      const {endpoint}=JSON.parse(String(chunk));
      assert.match(endpoint,/^[0-9a-f]{24}$/);
      const socket=path.join(alternate,'.crush-runtime','r-'+endpoint+'.sock');
      assert(Buffer.byteLength(socket)>103 && fs.lstatSync(socket).isSocket());
      assert.equal(fs.statSync(path.dirname(socket)).mode&0o077,0);
      const attached=spawn(process.execPath,[cli,'attach',endpoint],options);
      children.push(attached);
      const attachedExit=once(attached,'exit');
      const view=await client(attached.stdout,attached.stdin).call('runtime/plugins');
      assert(view.plugins.length===7 && view.plugins.every(p=>!p.loaded));
      attached.stdin.end();
      assert.equal((await attachedExit)[0],0);
      const done=once(daemon,'exit');
      daemon.kill('SIGTERM');
      assert.equal((await done)[0],0);
      assert(!fs.existsSync(socket));
    }
    console.log('NATIVE_CORE_OK',process.platform,process.version,'lease profile resume receipt disable late-approval recovery offline-draft worktree claude gemini handoff private-dsh plugins transport profile-replacement');
  }finally{
    for(const child of children)if(child.exitCode===null&&child.signalCode===null)child.kill();
  }
}
function contents(dir,previous=false){
  const manifest=fs.readFileSync(path.join(dir,'SHA256SUMS'));
  // Digest of SHA256SUMS inside the accepted 0.9.9 ZIP, independent of the requested directory.
  if(previous&&createHash('sha256').update(manifest).digest('hex')!==
    '54a7fa962f771cb94da893f33ff42303e68db8956419e358c1e036b7a6c3d6cb'){
    throw Error('Unexpected 0.9.9 runtime');
  }
  return manifest.toString('utf8').trim().split('\n').map(line=>{
    const [sha,file]=line.split('  ');
    if(!/^[a-f0-9]{64}$/.test(sha)||!/^[\w./-]+$/.test(file)||file.includes('..')||path.isAbsolute(file))throw Error('Bad build manifest');
    const data=fs.readFileSync(path.join(dir,file));
    if(createHash('sha256').update(data).digest('hex')!==sha)throw Error('Bundle drift');
    return [file,sha,data.toString('base64')];
  });
}
function build(previous){
  const entries=contents(path.dirname(runtime));
  const older=previous?contents(previous,true):null;
  const roundTrip=previous?require('../recovery/runtime-roundtrip.cjs').toString():'null';
  const host=path.resolve(process.env.CINDY_SOURCE||path.join(__dirname,'../../.work/cindy-100'),
    'apps/desktop/src/main/localDb/crushFileClient.ts');
  const guard=require('node:module').stripTypeScriptTypes(fs.readFileSync(host,'utf8'));
  const worker=path.join(path.dirname(host),'crushFileWorker.ts');
  const workerSource=require('node:module').stripTypeScriptTypes(fs.readFileSync(worker,'utf8'));
  const programs=Object.fromEntries(Object.entries({codex,claude,gemini:acp,dsh:acp}).map(([key,fn])=>[key,'('+fn.toString()+')()']));
  const failure=previous?'RUNTIME_UPGRADE_FAIL':'NATIVE_CORE_FAIL';
  return '('+probe.toString().replace('=CLIENT;','='+client.toString()+';')+')('+JSON.stringify(entries)+','+
    JSON.stringify(programs)+','+JSON.stringify(guard+'\n')+','+JSON.stringify(workerSource)+','+
    JSON.stringify(older)+','+roundTrip+').catch(error=>{console.log("'+failure+'",error.kind||error.code||error.name,error.stack?.match(/probe\\.cjs:\\d+/)?.[0]);process.exitCode=1});\n';
}
if(require.main===module){
  const args=process.argv.slice(2);
  if(args.length&&!(args.length===2&&args[0]==='--previous'&&args[1])){
    throw Error('Usage: runtime-probe.cjs [--previous PATH_TO_EXTRACTED_RUNTIME_099]');
  }
  process.stdout.write(build(args[1]));
}
module.exports={build};
