'use strict';
const assert=require('node:assert/strict');
const {test}=require('node:test');
const path=require('node:path');
const fs=require('node:fs');
const os=require('node:os');
const {spawn}=require('node:child_process');
const {createInterface}=require('node:readline');
const folder=path.resolve(__dirname,'../bridge-codex/node');
const {catalog,metadata}=require(path.join(folder,'engine.cjs'));
const temp=t=>{
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'crush-cli-'));
  t.after(()=>fs.rmSync(root,{recursive:true,force:true}));
  return root;
};
const now=Date.now();
const item={slug:'gpt-6.3-astra',visibility:'list',supported_in_api:true,context_window:272000,
  supported_reasoning_levels:[{effort:'low'},{effort:'high'}],default_reasoning_level:'high'};
test('separate bundled and live model schemas, hidden entries and invalid identifiers',()=>{
  const rows=catalog([item,item,{...item,slug:'bad/id'},{...item,slug:'hidden',visibility:'hide'},
    {...item,slug:'disabled',supported_in_api:false},null]);
  assert.equal(rows.length,1);
  assert.equal(rows[0].name,'GPT-6.3 Astra');
  assert.equal(rows[0].defaultEffort,'high');
  assert(rows[0].description.includes('272K'));
  assert.deepEqual(catalog([{id:'lab',hidden:false},{id:'other',hidden:true}],true),[{id:'lab',name:'lab'}]);
});
test('ignore stale, future, oversized, linked and malformed model data',async t=>{
  const home=temp(t);
  fs.mkdirSync(path.join(home,'.codex'));
  const file=path.join(home,'.codex/models_cache.json');
  const fresh=JSON.stringify({models:[item],fetched_at:new Date(now).toISOString()});
  fs.writeFileSync(file,fresh);
  assert.equal((await metadata(home,now)).models[0].id,item.slug);
  assert.equal(await metadata(home,now+86400001),null);
  assert.equal(await metadata(home,now-65000),null);
  fs.truncateSync(file,9*1024*1024);
  assert.equal(await metadata(home,now),null);
  fs.writeFileSync(file,'x');
  assert.equal(await metadata(home,now),null);
  if(process.platform!=='win32') {
    fs.unlinkSync(file);
    fs.writeFileSync(file+'.moved',fresh);
    fs.symlinkSync(file+'.moved',file);
    assert.equal(await metadata(home,now),null);
  }
});

// The fixture accepts only the documented local methods. No model or network.
function cli() {
  const fs=require('node:fs');
  const root=process.env.HOME;
  if(process.env.CODEX_HOME || process.env.UNRELATED)process.exit(55);
  const arg=process.argv.slice(2);
  if(arg[0]==='--version'){console.log('codex-cli 9.8.7');return;}
  if(arg[0]==='login'){
    if(fs.existsSync(root+'/out')){console.error('Not logged in');process.exitCode=1;}
    else console.log('Logged in with an account · private-canary');
    return;
  }
  if(arg[0]==='debug' && arg.at(-1)==='--bundled') {
    console.log(JSON.stringify({models:[{slug:'alpha',visibility:'list',supported_in_api:true}]}));return;
  }
  if(arg[0]!=='app-server')process.exit(44);
  const send=v=>console.log(JSON.stringify(v));
  const threadId='thread-001',turnId='turn-002';
  let permission;
  function finished(status){send({method:'turn/completed',params:{threadId,turn:{id:turnId,status}}});}
  require('node:readline').createInterface({input:process.stdin}).on('line',s=>{
    const {id,method,params:q,result}=JSON.parse(s);
    const answer=result=>send({id,result});
    if(!method && id===permission) {
      fs.writeFileSync(root+'/decision',result.decision);finished('completed');return;
    }
    if(method==='initialize')return answer({});
    if(method==='model/list')return answer(q.cursor?{data:[{model:'new',hidden:false}]}:
      {data:[{model:'old',hidden:false,isDefault:true}],nextCursor:'more'});
    if(method==='thread/start'||method==='thread/resume'){
      if(q.sandbox!=='read-only'||q.approvalPolicy!=='on-request'||(method==='thread/resume'&&q.threadId!==threadId))process.exit(17);
      return answer({thread:{id:threadId},model:'old'});
    }
    if(method==='turn/interrupt'){answer({});finished('interrupted');return;}
    if(method==='turn/start') {
      const policy=q.sandboxPolicy;
      if ((policy.type!=='readOnly'&&policy.type!=='workspaceWrite') || policy.networkAccess!==false || q.approvalPolicy!=='on-request')process.exit(19);
      if (policy.type==='workspaceWrite' && (policy.writableRoots.length!==1 || policy.writableRoots[0]!==q.cwd ||
         !policy.excludeTmpdirEnvVar || !policy.excludeSlashTmp))process.exit(20);
      fs.appendFileSync(root+'/policies',policy.type+'\n');
      const msg=q.input[0].text;
      const params={threadId,turnId,itemId:'item-003'};
      answer({turn:{id:turnId}});
      if(msg==='cancel')return;
      if(msg==='permission') {
        permission=2048;
        send({method:'item/commandExecution/requestApproval',id:permission,params:{...params,command:'echo hello'}});return;
      }
      send({method:'item/agentMessage/delta',params:{...params,threadId:'other-id',delta:'foreign'}});
      send({method:'item/agentMessage/delta',params:{...params,delta:q.model}});
      send({method:'item/completed',params:{...params,item:{id:'item-003',type:'agentMessage',text:q.model}}});
      finished('completed');
    }
  });
}
function launch(t,entry,args=[]) {
  const root=temp(t);
  const dir=path.join(root,'.local/bin');fs.mkdirSync(dir,{recursive:true});
  fs.writeFileSync(path.join(dir,'codex'),'#!'+process.execPath+'\n('+cli.toString()+')();',{mode:0o700});
  const child=spawn(process.execPath,[path.join(folder,entry+'.cjs'),...args],{
    env:{HOME:root,PATH:dir,UNRELATED:'suppressed',CODEX_HOME:'/not-an-app-home'},cwd:root,stdio:['pipe','pipe','pipe'],
  });
  t.after(()=>{if(child.exitCode===null)child.kill();});
  const pending=new Map(),updates=[];
  const write=data=>child.stdin.write(JSON.stringify({jsonrpc:'2.0',...data})+'\n');
  let serial=0;
  const request=(method,params={})=>new Promise(resolve=>{
    const id=++serial;pending.set(id,resolve);write({method,id,params});
  });
  const stop=new Promise(resolve=>child.once('close',resolve));
  createInterface({input:child.stdout}).on('line',s=>{
    const msg=JSON.parse(s);
    if(msg.method==='session/request_permission') {
      write({id:msg.id,result:{outcome:{outcome:'cancelled'}}});return;
    }
    if(msg.method)updates.push(msg.params.update);
    else {pending.get(msg.id)?.(msg);pending.delete(msg.id);}
  });
  return {root,request,write,updates,stop,end:()=>child.stdin.end()};
}
const posix={skip:process.platform==='win32'?'uses POSIX fixture executables':false,timeout:12000};
test('status is sanitized and native login loss clears advertised models',posix,async t=>{
  const c=launch(t,'worker');
  const good=await c.request('engine/detect');
  assert.equal(good.result.reason,'signed-in');assert.equal(good.result.models[0].id,'alpha');
  assert(!JSON.stringify(good).includes('canary'));
  fs.writeFileSync(path.join(c.root,'out'),'');
  const missing=await c.request('engine/detect');
  assert.equal(missing.result.reason,'sign-in-required');assert(!missing.result.models);
  assert.equal((await c.request('engine/detect',{program:'other'})).error.code,-32602);
  c.end();assert.equal(await c.stop,0);
});
for(const mode of ['new','resume'])test('local '+mode+', pagination, model changes, streaming and cancellation',posix,async t=>{
  const c=launch(t,'acp');
  assert.equal((await c.request('initialize')).result.protocolVersion,1);
  const sessionId='thread-001';
  const cwd=path.join(c.root,'project');fs.mkdirSync(cwd);
  const opened=await c.request('session/'+mode,{sessionId,cwd});
  assert.equal(opened.result.configOptions[0].options.length,2);
  const choose=value=>c.request('session/set_config_option',{sessionId,configId:'model',value});
  assert((await choose('foreign')).error);
  assert.equal((await choose('new')).result.configOptions[0].currentValue,'new');
  const ask=text=>c.request('session/prompt',{sessionId,prompt:[{type:'text',text}]});
  assert.equal((await ask('question')).result.stopReason,'end_turn');
  assert.deepEqual(c.updates.map(v=>v.content.text),['new']);
  const permissions=value=>c.request('session/set_config_option',{sessionId,configId:'mode',value});
  assert((await permissions('bypassPermissions')).error);
  assert.equal((await permissions('acceptEdits')).result.configOptions.find(x=>x.id==='mode').currentValue,'acceptEdits');
  assert.equal((await ask('permission')).result.stopReason,'end_turn');
  assert.equal(fs.readFileSync(c.root+'/decision','utf8'),'decline');
  assert((await c.request('session/set_mode',{sessionId,modeId:'default'})).result);
  assert.equal((await ask('again')).result.stopReason,'end_turn');
  assert.deepEqual(fs.readFileSync(c.root+'/policies','utf8').trim().split('\n'),['readOnly','workspaceWrite','readOnly']);
  const pending=ask('cancel');c.write({method:'session/cancel',params:{sessionId}});
  assert.equal((await pending).result.stopReason,'cancelled');
  c.end();assert.equal(await c.stop,0);
});
test('unsupported remote and account flags never open a child',posix,async t=>{
  const c=launch(t,'acp',['--other-profile']);assert.notEqual(await c.stop,0);
});
