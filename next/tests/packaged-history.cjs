'use strict';
// Called only inside tests/packaged-history.sh. All fixtures live in a fresh tmpfs.
if (process.env.HOME !== '/home/test' || __filename !== '/qa/probe.cjs' ||
    !['archive','native','pending','pi','idle','resident','vessel','control','control-pair','control-direct','workflow','messages','settings','settings-context','settings-plugins','changed','no-schema','mismatch','logout','logout-zero','switch','features','review','draft','restart','busy','plugins','management','catalog','upgrade','upgrade-0511','upgrade-065','upgrade-070','upgrade-075','upgrade-080','upgrade-085','upgrade-090','upgrade-095','upgrade-099','rollback-0510','rollback-095','rollback-099','rollback-102','upgrade-active','baseline'].includes(process.argv[2])) throw Error('Use packaged-history.sh');
const {chromium}=require('playwright-core');
const {spawn}=require('node:child_process');
const {DatabaseSync}=require('node:sqlite');
const {once}=require('node:events');
const fs=require('node:fs'),path=require('node:path'),assert=require('node:assert/strict');
const home='/home/test', profile=home+'/isolated-codex',user=home+'/.config/BridgeVessel', workspace=home+'/public-repo';
assert.equal(process.env.HOME,home);assert.equal(process.env.CODEX_HOME,profile);
const scenario=process.argv[2];
const {desktop:desktopVersion,agents:componentVersion}=require('./cindy/version.json');
assert.match(desktopVersion,/^\d+\.\d+\.\d+$/);
assert.match(componentVersion,/^\d+\.\d+\.\d+$/);
const upgrading=['upgrade','upgrade-0511','upgrade-065','upgrade-070','upgrade-075','upgrade-080','upgrade-085','upgrade-090','upgrade-095','upgrade-099','rollback-0510','rollback-095','rollback-099','rollback-102','upgrade-active','baseline'].includes(scenario);
const previousVersion=scenario==='rollback-102'?'1.0.0':['upgrade-099','rollback-099'].includes(scenario)?'0.9.9':['upgrade-095','rollback-095'].includes(scenario)?'0.9.5':scenario==='upgrade-090'?'0.9.0':scenario==='upgrade-085'?'0.8.5':scenario==='upgrade-080'?'0.8.0':scenario==='upgrade-075'?'0.7.5':scenario==='upgrade-070'?'0.7.0':scenario==='upgrade-065'?'0.6.5':scenario==='upgrade-0511'?'0.5.11':['baseline','rollback-0510'].includes(scenario)?'0.5.9':'0.6.0';
const isArchive=scenario==='archive'||scenario==='no-schema';
fs.writeFileSync('/results/scenario',scenario,{flag:'wx'});
const seedId='01a12345-2345-7456-9734-123456789abc';
const id=scenario==='draft'?'01a12345-2345-7456-9734-123456789def':seedId;
const wait=ms=>new Promise(r=>setTimeout(r,ms));
async function until(fn,ms=30000,label='condition'){
  const end=Date.now()+ms;
  while(Date.now()<end){const hit=await fn();if(hit)return hit;await wait(350);}
  throw Error('timed out: '+label);
}
for(const dir of [workspace,user,home+'/.local/bin',home+'/runtime',home+'/.cache',home+'/.local/share',profile,home+'/.codex'])fs.mkdirSync(dir,{recursive:true,mode:0o700});
for(const [root,text]of [[profile,'QA isolated native entry'],[home+'/.codex','QA wrong profile']]) {
  const dir=root+'/sessions/2026/12/15';
  fs.mkdirSync(dir,{recursive:true});
  const timestamp='2026-12-15T07:08:09.000Z';
  fs.writeFileSync(path.join(dir,'rollout-2026-12-15T07-08-09-'+seedId+'.jsonl'),[
    {type:'session_meta',payload:{id:seedId,cwd:workspace,source:'cli',timestamp}},
    {type:'response_item',payload:{type:'message',role:'user',content:[{type:'input_text',text}]}},
    {type:'response_item',payload:{type:'message',role:'assistant',content:[{type:'output_text',text:'QA synthetic reply'}]}},
  ].map(it=>JSON.stringify({timestamp,...it})).join('\n')+'\n');
}
function fixture(){
 const fs=require('node:fs');
 const mode=fs.readFileSync('/results/scenario','utf8');
 const opt=process.argv.slice(2);
 const observe=(key,valid=true)=>fs.appendFileSync('/results/observations',JSON.stringify({key,valid})+'\n');
 if(opt[0]==='app-server' && opt[1]==='generate-json-schema'){
   const root=process.env.CODEX_HOME;
   const valid=process.env.HOME===root&&root.startsWith('/tmp/crush-codex-schema-')&&root===process.cwd();
   observe('schema',valid);
   if(mode==='no-schema')process.exit(1);
   if(!valid || opt[3]!==root+'/schema')process.exit(81);
   if(mode==='pending'){
     const end=Date.now()+4800;
     const waitForUser=setInterval(()=>{
       if(fs.existsSync('/results/finish-probe'))clearInterval(waitForUser);
       else if(Date.now()>end)process.exit(87);
     },30);
   }
   fs.mkdirSync(opt[3]);
   fs.writeFileSync(opt[3]+'/ClientRequest.json',JSON.stringify({
    oneOf:[{properties:{method:{enum:['thread/resume']},params:{$ref:'#/definitions/ThreadResumeParams'}}}],
    definitions:{ThreadResumeParams:{required:['threadId'],properties:{threadId:{type:'string'}}}},
   }));
   return;
 }
 const args=opt.join(' ');
 const known=['login status','--version','debug models --bundled','app-server'];
 const valid=process.env.CODEX_HOME===(fs.existsSync('/results/switch')?'/home/test/.codex':'/home/test/isolated-codex');
 observe(known.includes(args)?args:'unexpected',valid);
 if(args==='--version'){console.log('codex-cli 0.175.0');return;}
 if(!valid)process.exit(4);
 if(args==='login status' && fs.existsSync('/results/logout')){
   observe('signed-out');
   if(mode==='logout-zero')console.log('No user is logged in');
   else{console.log('Not logged in');process.exitCode=1;}
 }else if(args==='login status')console.log('Logged in with ChatGPT');
 else if(args==='debug models --bundled')console.log(JSON.stringify([{slug:'gpt-6.3-astra',display_name:'Test Astra',visibility:'list',supported_in_api:true}]));
 else if(args==='app-server'){
    const threadId=mode==='draft'?'01a12345-2345-7456-9734-123456789def':'01a12345-2345-7456-9734-123456789abc',turnId='turn-001';
    const emit=msg=>console.log(JSON.stringify(msg));
    require('node:readline').createInterface({input:process.stdin}).on('line',line=>{
      const {id,method,params:q}=JSON.parse(line);
      const answer=result=>emit({id,result});
      if(method==='initialize')return answer({});
      if(method==='initialized')return;
      if(method==='model/list')return answer({data:[{model:'gpt-6.3-astra',hidden:false,isDefault:true}]});
      if(method==='thread/start'&&mode==='draft'){
        const ok=q.sandbox==='read-only'&&q.approvalPolicy==='on-request'&&
          (q.cwd==='/home/test'||q.cwd.startsWith('/home/test/'))&&!fs.existsSync('/results/draft-dir');
        observe(method,ok);if(!ok)process.exit(74);
        fs.writeFileSync('/results/draft-dir',q.cwd,{flag:'wx'});
        return answer({thread:{id:threadId},model:'gpt-6.3-astra'});
      }
      const root=mode==='draft'&&fs.existsSync('/results/draft-dir')?fs.readFileSync('/results/draft-dir','utf8'):'/home/test/public-repo';
      if(method==='thread/resume'){
        const ok=q.threadId===threadId&&q.sandbox==='read-only'&&q.approvalPolicy==='on-request'&&q.cwd===root;
        observe(method,ok);
        if(!ok)process.exit(77);
        return answer({thread:{id:mode==='mismatch'?'unrelated-thread':threadId},model:'gpt-6.3-astra'});
      }
      if(method==='turn/start'){
        const ok=q.threadId===threadId&&q.cwd===root&&q.sandboxPolicy?.type==='readOnly'&&q.sandboxPolicy.networkAccess===false&&
          q.approvalPolicy==='on-request'&&q.input.some(item=>item.text?.includes(fs.existsSync('/results/manual')?'QA new instruction':'QA follow up'))&&!JSON.stringify(q.input).includes('QA synthetic reply');
        observe(method,ok);
        if(!ok)process.exit(78);
        if(['review','draft','restart'].includes(mode)&&!fs.existsSync('/results/crash')){
          fs.writeFileSync('/results/crash','1');process.exit(39);
        }
        answer({turn:{id:turnId}});
        if(mode==='busy'){
          fs.writeFileSync('/results/in-flight','1',{flag:'wx'});
          const deadline=Date.now()+40000;
          const tick=setInterval(()=>{
            if(Date.now()>deadline)process.exit(86);
            if(!fs.existsSync('/results/release'))return;
            clearInterval(tick);
            emit({method:'item/agentMessage/delta',params:{threadId,turnId,itemId:'item-1',delta:'QA resumed original thread'}});
            emit({method:'turn/completed',params:{threadId,turn:{id:turnId,status:'completed'}}});
          },75);
          return;
        }
        const params={threadId,turnId,itemId:'item-1'},text='QA resumed original thread';
        emit({method:'item/agentMessage/delta',params:{...params,delta:text}});
        emit({method:'item/completed',params:{...params,item:{id:params.itemId,type:'agentMessage',text}}});
        emit({method:'turn/completed',params:{threadId,turn:{id:turnId,status:'completed'}}});
        return;
      }
      observe(method==='thread/start'?'cold-start':'unknown-method',false);process.exit(8);
    });
 }else process.exit(5);
}

if (scenario!=='archive') fs.writeFileSync(home+'/.local/bin/codex','#!/opt/node/bin/node\n('+fixture.toString()+')();',{mode:0o700});
let app,browser,page;
function observations(){
 try{return fs.readFileSync('/results/observations','utf8').trim().split('\n').map(JSON.parse);}catch{return [];}
}
function binding(){
  // All supported QA clients use the local-v1 profile. Walking the whole
  // user directory races with disappearing plugin locks and opens unrelated DBs.
  const file=path.join(user,'cindy-local-v1.db');
  assert(fs.lstatSync(file).isFile());
  const db=new DatabaseSync(file,{readOnly:true});
  try{
    db.exec('PRAGMA busy_timeout=1500');
    return scenario==='draft'
      ?db.prepare('SELECT id AS localId,sdk_session_id AS sdk,provider_id AS provider,agent_kind AS kind,agent_device_id IS NULL AS local,remote_host_id IS NULL AS nonremote,status FROM sessions WHERE sdk_session_id=?').get(id)
      :db.prepare('SELECT s.id AS localId,i.mode,i.status,i.source_session_id AS sourceId,i.source_fingerprint AS fingerprint,s.sdk_session_id AS sdk,s.agent_kind AS kind,s.provider_id AS provider FROM session_imports i JOIN sessions s ON i.session_id=s.id').get();
  }finally{db.close();}
}
async function checkSettingsContext(entries,search,artifact) {
  async function find(id) {
    const entry=entries.find(e=>e.id===id);
    assert.ok(entry);
    await search.fill('');
    await search.fill(entry.label);
    await page.locator('[id='+JSON.stringify('settings-search-result-'+entry.id)+']').first().click({timeout:6500});
  }
  if(scenario==='settings-plugins')return require('./settings-plugins.cjs')({page,home,workspace,find,until,changePlugin,artifact});
  const playlist=()=>page.evaluate(()=>window.electronAPI.appearanceSettings.wallpaperPlaylist({type:'get'}));
  async function select(control,option) {
    await control.click({timeout:5000});
    const choices=page.getByRole('option');
    const item=typeof option==='number'?choices.nth(option):page.getByRole('option',{name:option,exact:true});
    await item.click({timeout:5000});
  }
  await find('settings.about.logsDirLabel');
  const logs=page.getByTitle('在系统文件管理器中打开日志目录',{exact:true});
  await logs.waitFor({timeout:5000});
  assert.equal(await logs.isEnabled(),true);
  assert.equal((await logs.innerText()).trim(),'打开');
  await find('providers.modelContextLimit');
  const advanced=page.getByRole('button',{name:'GPT-5.4 的高级设置',exact:true});
  await advanced.click({timeout:9500});
  const drawer=page.getByRole('dialog').last();
  await drawer.waitFor({timeout:5000});
  for(const id of ['settings-model-engines','settings-model-context-limit','settings-model-pricing']){
    await drawer.locator('#'+id).waitFor({timeout:5000});
  }
  await page.keyboard.press('Escape');
  await drawer.waitFor({state:'hidden',timeout:5000});
  await find('appearance.chatWidth');
  const layout=page.locator('#settings-chat-layout');
  const width=page.locator('#settings-chat-width [role=slider]');
  await layout.waitFor({timeout:5000});
  assert.equal(await width.count(),0);
  await layout.getByText('宽屏',{exact:true}).click();
  await width.waitFor({timeout:5000});
  const before=Number(await width.getAttribute('aria-valuenow'));
  assert.ok(before>0);
  await width.press(before===100?'ArrowLeft':'ArrowRight');
  await until(async()=>Number(await width.getAttribute('aria-valuenow'))!==before,4000,'content width');
  const after=Number(await width.getAttribute('aria-valuenow'));
  assert.ok(after>0);
  await layout.getByText('标准',{exact:true}).click();
  await width.waitFor({state:'hidden',timeout:5000});
  await layout.getByText('宽屏',{exact:true}).click();
  await width.waitFor({timeout:5000});
  assert.equal(Number(await width.getAttribute('aria-valuenow')),after);
  await layout.getByText('标准',{exact:true}).click();
  console.log('qa-layout',before,after);
  await find('appearance.playlistMinutes');
  const add=page.getByRole('combobox',{name:'加入内置壁纸',exact:true});
  const order=page.locator('#settings-appearance-wallpaper-order');
  const trigger=page.locator('#settings-appearance-wallpaper-trigger');
  const minutes=page.locator('#settings-appearance-wallpaper-minutes input');
  await add.waitFor({timeout:5000});
  const empty=await playlist();
  assert.equal(empty.entries.length,0);
  assert.equal(await order.count(),0);
  for(const index of [0,1]){
    await select(add,index);
    await until(async()=>(await playlist()).entries.length===index+1,6000,'add artwork');
  }
  assert.equal(new Set((await playlist()).entries.map(e=>e.key)).size,2);
  await order.waitFor({timeout:5000});
  await trigger.waitFor({timeout:5000});
  assert.equal(await minutes.count(),0);
  for(const [name,value] of [['随机','random'],['顺序','sequence']]){
    if((await playlist()).order!==value)await select(order,name);
    await until(async()=>(await playlist()).order===value,6000,'playlist order');
  }
  await select(trigger,'定时切换');
  await minutes.waitFor({timeout:5000});
  await minutes.fill('1');
  await minutes.press('Tab');
  await until(async()=>(await playlist()).minutes===1,6000,'persist interval');
  const state=await playlist();
  assert.equal(state.trigger,'interval');
  assert.ok(state.entries.some(e=>e.key===state.current));
  const other=state.entries.find(e=>e.key!==state.current).key;
  console.log('qa-playlist-start',state.current,other);
  await until(async()=>(await playlist()).current===other,90000,'automatic wallpaper rotation');
  await select(trigger,'手动切换');
  await minutes.waitFor({state:'hidden',timeout:6000});
  await until(async()=>(await playlist()).trigger==='manual',6000,'manual');
  await stopDesktop();
  await launch(true);
  const restored=await playlist();
  assert.equal(restored.current,other);
  assert.equal(restored.minutes,1);
  assert.equal(restored.trigger,'manual');
  assert.equal(restored.order,'sequence');
  assert.deepEqual(restored.entries,state.entries);
  const evidence={artifact,version:await page.evaluate(()=>window.electronAPI.appDisplayVersion),
    rows:['settings.about.logsDirLabel','providers.modelEngines','providers.modelContextLimit','providers.modelPricing',
      'appearance.chatWidth','appearance.playlistOrder','appearance.playlistTrigger','appearance.playlistMinutes'],
    width:[before,after],entries:restored.entries.length,automatic:true,restart:true};
  fs.writeFileSync('/results/settings-context.json',JSON.stringify(evidence));
  console.log('CRUSH_QA_OK settings-context',JSON.stringify({controls:evidence.rows.length,width:evidence.width,entries:evidence.entries,automatic:true,restart:true}));
}
async function settings(){
  const artifact=require('node:child_process').execFileSync('/usr/bin/sha256sum',
    ['/opt/crush/resources/app.asar'],{encoding:'utf8'}).split(' ')[0];
  assert.match(artifact,/^[a-f0-9]{64}$/);
  const entries=JSON.parse(fs.readFileSync('/results/entries.json','utf8'));
  const version=await page.evaluate(()=>window.electronAPI.appDisplayVersion);
  assert.ok(await page.evaluate(()=>window.electronAPI.saveDisplayLanguage('zh-CN')));
  await page.reload();
  await page.locator('[data-crush-native]').first().waitFor({timeout:30000});
  const search=page.getByPlaceholder('搜索设置',{exact:true}).first();
  async function general(){
    await page.evaluate(()=>{location.hash='#/settings?tab=general';});
    await search.waitFor({timeout:7000});
  }
  await general();
  if(scenario==='settings-context'||scenario==='settings-plugins')return checkSettingsContext(entries,search,artifact);
  const counts={},rows=[];
  async function query(entry,label) {
    await search.fill('');
    await search.fill(label);
    const item=page.locator('[id='+JSON.stringify('settings-search-result-'+entry.id)+']').first();
    if(!await item.waitFor({timeout:780}).then(()=>true,()=>false))return '未显示';
    await item.scrollIntoViewIfNeeded({timeout:3000});
    await item.click({timeout:3500});
    const target=page.locator('[id='+JSON.stringify(entry.target)+']:visible').first();
    await target.waitFor({timeout:1050}).catch(()=>{});
    return page.evaluate(({target,label})=>{
      const panels=[...document.querySelectorAll('[role=tabpanel]')].filter(n=>n.getClientRects().length);
      if(panels.some(n=>n.innerText.includes('界面出错了')))throw Error('settings renderer error');
      const found=document.getElementById(target);
      if(found?.getClientRects().length)return '控件可见';
      return panels.some(n=>n.innerText.split(/[\n\t]/).some(s=>s.trim()===label))?'标签可见':'仅搜索命中';
    },entry);
  }
  for(const entry of entries){
    let state;
    for(let i=0;i<2;i++){
      try{
        if(!await search.isVisible())await general();
        state=await query(entry,entry.label);
        if(state==='未显示'&&entry.label.includes(' · '))state=await query(entry,entry.label.split(' · ').at(-1));
        break;
      }catch(error){
        if(i)throw error;
        await page.keyboard.press('Escape');await general();
      }
    }
    if(state==='未显示')await search.press('Escape');
    if(await page.locator('[role=dialog]:visible').count())await page.keyboard.press('Escape');
    counts[state]=(counts[state]||0)+1;
    rows.push({id:entry.id,state});
    if(rows.length%25===0)console.log('qa-settings',rows.length,counts);
    fs.writeFileSync('/results/settings.json',JSON.stringify({version,artifact,counts,rows}));
  }
  assert.equal(rows.length,303);
  assert.ok(counts['控件可见']>=150,'Settings search did not reach the expected controls');
  console.log('CRUSH_QA_OK settings',JSON.stringify(counts));
}
// Everything here lives in packaged-history.sh's private tmpfs. The old app
// must never be pointed at a migrated database. Exercise the automatic
// pre-migration backup alongside the untouched, newer profile.
const fallbackConfig=home+'/pre-upgrade';
const fallbackUser=fallbackConfig+'/BridgeVessel';
const localDbName='cindy-local-v1.db';
const hashFile=file=>require('node:crypto').createHash('sha256').update(fs.readFileSync(file)).digest('hex');
const dbBytes=dir=>['','-wal','-journal'].map(s=>{
  const file=path.join(dir,localDbName+s);
  return fs.existsSync(file)?hashFile(file):null;
});
function schemaOf(file,seed=false){
  assert(fs.lstatSync(file).isFile());
  const db=new DatabaseSync(file,{readOnly:!seed,allowExtension:false});
  try{
    db.exec('PRAGMA trusted_schema=OFF;PRAGMA busy_timeout=1500');
    if(seed)db.prepare('INSERT INTO migration_meta(key,value) VALUES(?,?)').run('qa_before_upgrade','preserved');
    assert.equal(db.prepare('PRAGMA quick_check').get().quick_check,'ok');
    const value=key=>db.prepare('SELECT value FROM migration_meta WHERE key=?').get(key)?.value;
    assert.equal(value('qa_before_upgrade'),'preserved');
    return Number(value('schema_version'));
  }finally{db.close();}
}
function oldBackups(){
  return fs.readdirSync(user).filter(name=>/^cindy-local-v1\.db\.bak\.\d{4}-\d{2}-\d{2}T[\d-]+Z$/.test(name));
}
let existingBackups;
const schemas=[];
function recordSchema(file,expected,seed=false){
  const version=schemaOf(file,seed);
  assert.equal(version,expected);
  schemas.push(version);
}
function snapshotOldPreferences(){
  recordSchema(path.join(user,localDbName),177,true);
  existingBackups=new Set(oldBackups());
  fs.mkdirSync(fallbackConfig,{mode:0o700});
  fs.cpSync(user,fallbackUser,{recursive:true,errorOnExist:true,force:false,filter:file=>{
    const base=path.basename(file);
    return !base.startsWith(localDbName)&&!base.startsWith('Singleton')&&!fs.lstatSync(file).isSymbolicLink();
  }});
  assert(!fs.existsSync(path.join(fallbackUser,localDbName)));
}
function recoverOldDatabase(){
  const backups=oldBackups().filter(name=>!existingBackups.has(name));
  assert.equal(backups.length,1,'expected the automatic migration backup');
  const src=path.join(user,backups[0]),dest=path.join(fallbackUser,localDbName);
  assert.equal(schemaOf(src),177);
  recordSchema(path.join(user,localDbName),179);
  fs.copyFileSync(src,dest,fs.constants.COPYFILE_EXCL);
  assert.equal(hashFile(src),hashFile(dest));
  return dbBytes(user);
}
const boots=[];
async function launch(reopen=false,phase=reopen?'reopen':'app'){
 const x=require('node:child_process').spawnSync('xdpyinfo',[],{encoding:'utf8'});
 console.log('qa-display',process.env.DISPLAY, x.status, x.stderr?.slice(0,80));
 const port=({app:9389,reopen:9390,rollback:9391,forward:9392})[phase];
 const previous=(!reopen&&upgrading)||phase==='rollback';
 const isolated=phase==='rollback'&&scenario==='rollback-0510'?{XDG_CONFIG_HOME:fallbackConfig}:{};
 app=spawn(previous?'/opt/previous/bridge-vessel':'/opt/crush/bridge-vessel',['--lang=zh-CN','--disable-gpu','--disable-dev-shm-usage','--remote-debugging-address=127.0.0.1','--remote-debugging-port='+port],{cwd:workspace,stdio:['ignore','pipe','pipe'],env:{...process.env,...isolated,NODE_OPTIONS:'',CODEX_HOME:reopen&&scenario==='switch'?home+'/.codex':profile}});
 const logs=fs.createWriteStream('/results/'+phase+'.log',{flags:'wx'});
 app.stdout.pipe(logs);app.stderr.pipe(logs);
 app.once('exit',code=>{console.log('qa-app-exit',code);app.stdout.destroy();app.stderr.destroy();});
 browser=await until(async()=>{if(app.exitCode!==null)throw Error('early desktop exit');try{return await chromium.connectOverCDP('http://127.0.0.1:'+port,{timeout:1800});}catch{}},26000,'debug port');
 page=await until(async()=>{for(const p of browser.contexts().flatMap(c=>c.pages()))if(await p.locator('[data-crush-native],[data-bridge-ready],[data-testid=create-agent-brand-lockup],[data-crush-readonly-import],[data-crush-review]').count())return p;},62000,'workspace');
 console.log('qa-app-boot',await page.locator('[data-crush-native]').count());
 if(scenario.startsWith('rollback-')||process.env.CRUSH_QA_LAUNCH_PROOF==='1'){
   const version=await page.evaluate(()=>window.electronAPI.appDisplayVersion);
   const file=previous?'/opt/previous/resources/app.asar':'/opt/crush/resources/app.asar';
   const artifact=require('node:child_process').execFileSync('/usr/bin/sha256sum',[file],{encoding:'utf8'}).split(' ')[0];
   boots.push({phase,version,artifact});
   if(process.env.CRUSH_QA_LAUNCH_PROOF==='1'){
     fs.writeFileSync('/results/launch-'+phase+'.json',JSON.stringify({phase,version,artifact}),{flag:'wx'});
   }
 }
 await page.screenshot({path:'/results/'+(phase==='app'?'boot':phase)+'.png'});
}
async function stopDesktop(){
 await browser?.close().catch(()=>{});
 if(app&&app.exitCode===null&&app.signalCode===null){
   const closed=once(app,'close');
   app.kill('SIGTERM');
   await Promise.race([closed,wait(6000)]);
   if(app.exitCode===null&&app.signalCode===null){app.kill('SIGKILL');await closed;}
 }
}
async function checkReview(row,editor){
     await until(()=>fs.existsSync('/results/crash'),30000,'first dispatch');
     let gate=page.locator('[data-crush-review]');
     await gate.waitFor({timeout:25000});
     if(scenario==='restart'){
       await stopDesktop();
       await launch(true);
       await page.evaluate(id=>{location.hash='#/cc-agent/'+id;},row.localId);
       gate=page.locator('[data-crush-review]');
       await gate.waitFor({timeout:25000});
       assert.deepEqual(binding(),row);
       assert.equal(observations().filter(it=>it.key==='turn/start').length,1);
       editor=page.locator('[data-chat-composer-stack] [contenteditable="true"]:visible, [data-chat-composer-stack] textarea:visible').first();
     }
     const diag=new DatabaseSync(home+'/.crush-runtime/sessions-v1.sqlite',{readOnly:true});
     try{
       assert.ok(diag.prepare("SELECT 1 FROM sessions WHERE owner IS NULL AND state='unknown'").get());
       assert.equal(diag.prepare("SELECT count(*) AS n FROM operations WHERE kind='send' AND status='unknown'").get().n,1);
     }finally{diag.close();}
     assert.equal(await page.locator('[data-chat-composer-stack]').count(),0);
     assert.doesNotMatch(await page.locator('body').innerText(),/(?:^|\n)(?:Running|运行中)(?:\.{3}|…)/);
     await page.screenshot({path:'/results/review.png'});
     await wait(3100);
     const state=()=>page.evaluate(sessionId=>window.electronAPI.crushNative.outcome(sessionId),row.localId);
     const before=await state();
     assert.equal(before.pending,true);
     assert.equal(before.locked,false);
     assert.ok(typeof before.updated==='number');
     assert.equal(Object.keys(before).sort().join(','),'locked,pending,updated');
     assert.equal(await page.evaluate(async ([s,r])=>{try{await window.electronAPI.crushNative.outcome(s,r);return 'bad';}catch{return 'denied';}},[row.localId,before.updated-1]),'denied');
     assert.deepEqual(await state(),before);
     await gate.locator('[data-crush-start-review]').click({timeout:5000});
     assert.deepEqual(await state(),before);
     await gate.locator('[data-crush-confirm-review]').click({timeout:5000});
     await editor.waitFor({timeout:9000});
     assert.deepEqual(await state(),{pending:false});
     await wait(12000);
     assert.equal(observations().filter(it=>it.key==='turn/start').length,1);
     assert.ok(!observations().some(it=>it.key==='cold-start'));
     assert.equal(binding().sdk,id);
     assert.doesNotMatch(await page.locator('body').innerText(),/Automatic retry|Retrying automatically|needs sign-in|自动重试/);
     fs.writeFileSync('/results/manual','1');
     await editor.click();await page.keyboard.insertText('QA new instruction');
     await page.keyboard.press('Enter');
     await page.getByText('QA resumed original thread',{exact:true}).first().waitFor({timeout:45000});
     assert.equal(observations().filter(it=>it.key==='turn/start'&&it.valid).length,2);
     assert.equal(binding().sdk,id);
     const ledger=new DatabaseSync(home+'/.crush-runtime/sessions-v1.sqlite',{readOnly:true});
     try{
       assert.deepEqual(ledger.prepare("SELECT status FROM operations WHERE kind='send' ORDER BY rowid").all().map(r=>r.status),['reviewed','done']);
     }finally{ledger.close();}
}
async function checkBusy(row){
  const key=row.fingerprint.split(':')[0];
  await until(()=>fs.existsSync('/results/in-flight'),30000,'active desktop turn');
  const active=await page.evaluate(()=>window.electronAPI.crushPlugins('read'));
  assert.equal(active.plugins.find(p=>p.extension.id==='bridge-codex')?.state,'active');
  function resume(){
    const msg={jsonrpc:'2.0',id:1,method:'session/resume',params:{source:'codex',key,requestId:'recover-thread'}};
    const probe=require('node:child_process').spawnSync(process.execPath,
      ['/core/runtime.cjs','stdio','--workspace',workspace,'--enable','codex'],
      {encoding:'utf8',input:JSON.stringify(msg)+'\n',cwd:workspace,timeout:18000});
    assert.equal(probe.status,0);
    return probe.stdout.trim().split('\n').map(line=>JSON.parse(line)).find(item=>item.id===1);
  }
  assert.equal(resume().error?.data?.kind,'occupied');
  assert.equal(observations().filter(it=>it.key==='thread/resume').length,1);
  fs.writeFileSync('/results/release','1',{flag:'wx'});
  await page.getByText('QA resumed original thread',{exact:true}).first().waitFor({timeout:15000});
  await page.screenshot({path:'/results/busy.png'});
  await stopDesktop();
  const result=resume();
  assert.equal(result.result?.key,key);
  assert.equal(result.result?.status,'done');
  assert.equal(observations().filter(it=>it.key==='thread/resume'&&it.valid).length,2);
  assert.equal(observations().filter(it=>it.key==='turn/start').length,1);
  assert.equal(binding().sdk,id);
  assert.ok(!observations().some(it=>it.key!=='--version'&&!it.valid));
  console.log('CRUSH_QA_OK busy one writer across packaged desktop and standalone service');
}
async function changePlugin(id, action) {
  await page.evaluate(async ([id,action]) => {
    const api = window.electronAPI;
    const {ghosts} = api.ghosts.listSync();
    const g = ghosts.find(item => item.manifest.id === id);
    if (!g || g.approval.state !== 'approved') throw Error('Missing approved fixture ' + id);
    const token = 'approved:' + g.approval.revision;
    const key = g.instanceKey || (g.dir.endsWith('/_ns/_root/' + id) ? '_root__' + id : id);
    if (action !== 'uninstall') return api.ghosts.setEnabled(key, action === 'enable', token);
    const {mode, dataOwnerId, ownerGeneration} = await api.authInitialize();
    if (mode !== 'local' || !dataOwnerId || !Number.isInteger(ownerGeneration)) throw Error('Fixture owner unavailable');
    const physicalId = ['_ns/_root/', '_ns/local/'].map(prefix=>prefix + id).find(full=>g.dir.endsWith('/'+full)) ?? id;
    await api.ghosts.uninstall(key, {owner:{dataOwnerId,ownerGeneration},physicalId,approval:token,version:g.manifest.version});
  }, [id,action]);
}
// Only called in the disposable Linux PID namespace. The measurement covers
// the app and its descendants, never process arguments or user configuration.
function processes(root){
  const nodes=new Map();
  for(const name of fs.readdirSync('/proc')){
    if(!/^\d+$/.test(name))continue;
    try{
      const stat=fs.readFileSync('/proc/'+name+'/stat','utf8');
      const fields=stat.slice(stat.lastIndexOf(')')+2).trim().split(' ');
      if(fields[0]==='Z')continue;
      const rss=Number(/^VmRSS:\s+(\d+)/m.exec(fs.readFileSync('/proc/'+name+'/status','utf8'))?.[1]);
      if(!Number.isSafeInteger(rss))continue;
      const id=Number(name);
      nodes.set(id,{id,key:name+'/'+fields[19],parent:Number(fields[1]),rss,ticks:Number(fields[11])+Number(fields[12])});
    }catch(e){if(!['ESRCH','ENOENT'].includes(e.code))throw e;}
  }
  const family=new Set([root]);
  for(let prior=0;prior!==family.size;){
    prior=family.size;
    for(const node of nodes.values())if(family.has(node.parent))family.add(node.id);
  }
  assert(nodes.has(root));
  return Array.from(nodes.values()).filter(node=>family.has(node.id));
}
async function checkAvatarMotion(){
  await page.emulateMedia({reducedMotion:'no-preference'});
  const avatar=page.locator('.crush-dyn-avatar[data-state="idle"][data-interactive="true"]:visible').first();
  await avatar.waitFor({timeout:8000});
  const motion=()=>avatar.evaluate(el=>el.getAnimations({subtree:true}).filter(
    animation=>animation.playState==='running'&&animation.animationName?.startsWith('crush-avatar-')).length);
  const cases=()=>avatar.evaluate(el=>{
    const clone=el.cloneNode(true);
    clone.style.cssText='position:fixed;pointer-events:none;top:0;left:0;';
    document.body.append(clone);
    try{
      return ['idle','working','waitingApproval','completed'].map(state=>{
        clone.dataset.state=state;
        return clone.getAnimations({subtree:true}).some(a=>a.playState==='running'&&
          a.animationName?.startsWith('crush-avatar-'));
      });
    }finally{clone.remove();}
  });
  assert.deepEqual(await cases(),[false,true,true,true]);
  await avatar.hover();
  assert(await motion()>0);
  await page.emulateMedia({reducedMotion:'reduce'});
  assert.deepEqual(await cases(),[false,false,false,false]);
  assert.equal(await motion(),0);
  await page.mouse.move(1,1);
  await page.emulateMedia({reducedMotion:'no-preference'});
  await until(async()=>await motion()===0,3000,'avatar leaves idle animation');
  console.log('CRUSH_AVATAR_OK static idle, hover, active states, reduced motion');
}
async function checkIdle(){
  const read=()=>page.evaluate(async()=> (await window.electronAPI.crushPlugins('read')).plugins
    .map(({extension:e,state})=>({id:e.id,state,seconds:e.idleSeconds,worker:e.worker})));
  await until(()=>observations().some(o=>o.key==='schema'&&o.valid),20000,'capability discovery');
  await until(async()=> (await read()).some(p=>p.id==='bridge-codex' && p.state==='loaded'),15000,'initial probe complete');
  await wait(2200);
  await checkAvatarMotion();
  const rate=Number(require('node:child_process').execFileSync('getconf',['CLK_TCK'],{encoding:'utf8'}).trim());
  assert(rate>0);
  const zero=performance.now(),start=processes(app.pid);
  const initial=new Map(start.map(p=>[p.key,p.ticks]));
  const probes=observations().filter(o=>o.key==='schema').length;
  const samples=[];
  let ended;
  for(let step=0;step<=13;step++){
    if(step)await wait(Math.max(0,zero+step*10000-performance.now()));
    const plugins=await read();
    const current=processes(app.pid);
    const elapsed=(performance.now()-zero)/1000;
    const cpu=current.reduce((n,p)=>n+p.ticks-(initial.get(p.key)??0),0)/rate;
    const loaded=plugins.filter(p=>p.state==='loaded'||p.state==='active').map(p=>p.id).sort();
    const sample={seconds:+elapsed.toFixed(1),processes:current.length,
      rssSumMiB:+(current.reduce((n,p)=>n+p.rss,0)/1024).toFixed(1),cpuSeconds:+cpu.toFixed(2),loaded};
    samples.push(sample);
    if([0,6,13].includes(step))console.log('qa-idle',JSON.stringify(sample));
    ended=plugins.find(p=>p.id==='bridge-codex');
    assert.equal(ended.seconds,120);
    assert.equal(ended.worker,'on-demand');
    assert.equal(plugins.length,8);
    assert.equal(observations().filter(o=>o.key==='schema').length,probes);
    assert(!observations().some(o=>['app-server','thread/start','turn/start','thread/resume'].includes(o.key)));
  }
  fs.writeFileSync('/results/idle.json',JSON.stringify(samples),{flag:'wx'});
  assert(samples[0].loaded.includes('bridge-codex'));
  assert.equal(ended.state,'idle');
  assert.equal(binding(),undefined);
  console.log('CRUSH_QA_OK idle passive reads allowed worker retirement and no model activity');
}
async function checkOptionalPi() {
  const list = () => page.evaluate(()=>window.electronAPI.ghosts.listSync().ghosts
    .filter(g=>g.manifest.id==='crush-pi').map(g=>({version:g.manifest.version,enabled:g.enabled})));
  const available = () => page.evaluate(async()=> (await window.electronAPI.maker.listAvailableAgents()).includes('pi'));
  assert.deepEqual(await list(),[]);
  assert.equal(await available(),false);
  assert.ok(await page.evaluate(()=>window.electronAPI.saveDisplayLanguage('zh-CN')));
  await page.reload();
  await page.locator('[data-crush-native]').first().waitFor({timeout:30000});
  await changePlugin('bridge-vessel','disable');
  assert.equal((await page.evaluate(()=>window.electronAPI.crushCatalog('list'))).error,'inactive');
  await page.evaluate(()=>{location.hash='#/plugins';});
  const button=page.locator('[data-crush-install-pi]');
  const install=page.getByRole('button',{name:'安装',exact:true});
  await button.click({timeout:10000});
  await install.waitFor({timeout:12000});
  assert.deepEqual(await list(),[]);
  await page.getByRole('button',{name:'取消',exact:true}).click({timeout:5000});
  await install.waitFor({state:'hidden',timeout:6000});
  assert.deepEqual(await list(),[]);
  assert.equal(await available(),false);
  await button.click({timeout:10000});
  await install.click({timeout:12000});
  await until(async()=> (await list()).some(p=>p.enabled&&p.version==='1.0.0'),12000,'optional package');
  await until(available,42000,'offline Pi runtime');
  const status=await page.evaluate(()=>window.electronAPI.crushPlugins('read'));
  assert(status.plugins.some(p=>p.extension.id==='crush-pi'&&p.extension.kind==='agent'));
  assert(!status.changes.some(p=>p.id==='crush-pi'));
  await changePlugin('crush-pi','disable');
  await until(async()=>!await available(),9000,'disabled Pi');
  await changePlugin('crush-pi','enable');
  await until(available,12000,'re-enabled Pi');
  await changePlugin('crush-pi','uninstall');
  await until(async()=>!await available()&&!(await list()).length,10000,'uninstalled Pi');
  await changePlugin('bridge-vessel','enable');
  assert(!observations().some(o=>o.key==='thread/start'||o.key==='turn/start'));
  await stopDesktop();
  await launch(true);
  assert.deepEqual(await list(),[]);
  assert.equal(await available(),false);
  assert.equal(await page.locator('[data-crush-pi-picker]').count(),0);
  console.log('qa-optional-pi consent, cancel, install, disable, re-enable, uninstall and restart');
}
async function checkActiveUpgrade(original,roster,read) {
  const status = (r,id)=>r.changes.find(c=>c.id===id).status;
  const version = async id=>(await roster()).find(g=>g.id===id)?.version;
  const engine='bridge-codex', panel='bridge-claude';
  for(const id of [engine,panel]){
    assert.equal(await version(id),'0.6.0');
    assert.equal(status(await read(),id),'disabled');
    await changePlugin(id,'enable');
    assert.equal(status(await read(),id),'available');
  }
  assert.deepEqual(binding(),original);
  await page.evaluate(localId=>{location.hash='#/cc-agent/'+localId;},original.localId);
  await page.getByText('QA synthetic reply',{exact:true}).first().waitFor({timeout:15000});
  const editor=page.locator('[data-chat-composer-stack] [contenteditable="true"]:visible, [data-chat-composer-stack] textarea:visible').first();
  await editor.click({timeout:10000});
  await page.keyboard.insertText('QA follow up');
  await page.keyboard.press('Enter');
  await page.getByText('Your message was not sent.',{exact:true}).first().waitFor({timeout:20000});
  const detail=page.getByText('Error Details',{exact:true}).first();
  await detail.click({timeout:4000});
  const text=await page.locator('body').innerText();
  assert.match(text,/原引擎尚未确认可以恢复此会话/);
  const before=observations().filter(it=>it.key==='schema'&&it.valid).length;
  assert(before>0);
  assert(!observations().some(it=>it.key==='thread/start'||it.key==='thread/resume'||it.key==='turn/start'));
  // Hold the same exclusive slot as the Claude panel. No plugin code or CLI is launched.
  const lease=await page.evaluateHandle(async id=>{
    const api=window.electronAPI.ghosts;
    const g=api.listSync().ghosts.find(g=>g.manifest.id===id);
    if(!g?.enabled||!g.manifest.panel||g.approval.state!=='approved')throw Error('Missing approved panel');
    const key=g.instanceKey||(g.dir.endsWith('/_ns/_root/'+id)?'_root__'+id:id);
    const held=await api.acquirePanelSlot(key,'panel-slot-qa');
    if(!held.acquired||!held.token)throw Error('Panel unavailable');
    return async()=> (await api.releasePanelSlot(key,held.token)).released;
  },panel);
  try{
    assert.equal((await read()).plugins.find(p=>p.extension.id===panel)?.state,'active');
    const result=await read('retry');
    assert.equal(status(result,panel),'deferred');
    assert.equal(status(result,engine),'updated');
    assert.equal(await version(panel),'0.6.0');
    assert.equal(await version(engine),componentVersion);
    assert.equal(status(await read('retry'),panel),'deferred');
    console.log('qa-update-deferred');
  }finally{
    assert.equal(await lease.evaluate(release=>release()),true);
    await lease.dispose();
  }
  assert.equal(status(await read('retry'),panel),'updated');
  assert.equal(await version(panel),componentVersion);
  assert.deepEqual(binding(),original);
  await page.evaluate(()=>window.electronAPI.crushNative.refresh(true));
  await until(()=>observations().filter(it=>it.key==='schema'&&it.valid).length>before,30000,'refreshed Codex probe');
  assert(!observations().some(it=>it.key==='thread/start'||it.key==='thread/resume'||it.key==='turn/start'));
  await page.getByRole('button',{name:'Retry',exact:true}).first().click({timeout:6000});
  await page.getByText('QA resumed original thread',{exact:true}).first().waitFor({timeout:25000});
  assert.deepEqual(binding(),original);
  assert.equal(observations().filter(it=>it.key==='turn/start').length,1);
  assert.equal(observations().filter(it=>it.key==='thread/resume'&&it.valid).length,1);
  assert(!observations().some(it=>it.key!=='--version'&&!it.valid));
  assert.equal((await roster()).find(g=>g.id==='bridge-gemini').enabled,false);
  assert(!(await roster()).some(g=>g.id==='bridge-agy'));
  console.log('CRUSH_QA_OK upgrade-active deferred the held panel, allowed another update and sent once after explicit retry');
}
// A second capability scan can put the preview back into "checking" between
// two Playwright calls. Read the first visible decision in the same DOM query.
// Keep every non-pending outcome, including a wrong mode, for the assertion.
async function readRestoreMode() {
  return page.locator('[data-native-restore]:visible:not([data-native-restore="checking"])')
    .getAttribute('data-native-restore',{timeout:30000});
}
async function checkPlugins() {
  const marker = user + '/bridge-components-v1.json';
  const waitInstalled = async () => until(() => {
    try { return JSON.parse(fs.readFileSync(marker,'utf8')).length === 8 &&
      JSON.parse(fs.readFileSync(user + '/bridge-health.json','utf8')).components.length >= 7; }
    catch { return false; }
  }, 65000, 'component scan');
  const roster = () => page.evaluate(() => window.electronAPI.ghosts.listSync().ghosts
    .filter(g => g.manifest.id.startsWith('bridge-') || ['crush-net-kit', 'crush-pi'].includes(g.manifest.id))
    .map(g => ({id:g.manifest.id,version:g.manifest.version,enabled:g.enabled})));
  async function importNative(){
    // A real synthetic import exercises both database migration and source binding.
    const native=page.locator('[data-crush-native]').first();
    const entry=native.locator('[data-native-item="codex"]');
    await entry.first().waitFor({timeout:20000});
    assert.equal(await entry.count(),1);
    await entry.first().click();
    await page.locator('[data-native-messages]').getByText('QA synthetic reply').waitFor({timeout:10000});
    assert.equal(await readRestoreMode(),'thread/resume');
    await page.locator('[data-native-open]').click();
    const original=await until(()=>{const b=binding();return b?.status==='ready'&&b;},20000,'old session');
    assert.equal(original.mode,'native');
    assert.equal(original.sdk,id);
    await page.locator('[data-chat-composer-stack]').waitFor({timeout:15000});
    return original;
  }
  const saved=scenario==='rollback-102'?require('./profiles.cjs')({user,recordSchema,roster}):null;
  let original;
  if (upgrading) {
    await waitInstalled();
    const old = await roster();
    assert.equal(old.length,8);
    assert.equal(old.find(g=>g.id==='bridge-codex').version,previousVersion);
    if (scenario!=='baseline') {
      await changePlugin('bridge-gemini','disable');
      await changePlugin('bridge-agy','uninstall');
      assert.equal((await roster()).length,7);
      if(scenario!=='rollback-0510')original=await importNative();
      if(scenario==='upgrade-active'){
        await changePlugin('bridge-claude','disable');
        await changePlugin('bridge-codex','disable');
      }
    }
    fs.writeFileSync(user+'/upgrade-fixture','keep me',{flag:'wx'});
    if(saved)await saved.captureRoster();
    await stopDesktop();
    if(saved)saved.backup();
    if(scenario==='rollback-0510')snapshotOldPreferences();
    await launch(true);
    await until(() => {
      try {return JSON.parse(fs.readFileSync(user + '/bridge-health.json','utf8')).version === desktopVersion;}
      catch {return false;}
    },65000,'upgraded desktop');
    assert.equal(fs.readFileSync(user+'/upgrade-fixture','utf8'),'keep me');
  }
  const read = (op='read') => page.evaluate(op => window.electronAPI.crushPlugins(op), op);
  await until(async () => (await read().catch(()=>null))?.changes.length === 9,55000,'status');
  const result = await read();
  assert.equal(result.changes.filter(r=>r.id!=='crush-kanban').length,8);
  assert.deepEqual(result.changes.filter(r=>r.id==='crush-kanban'),[{id:'crush-kanban',status:'installed'}]);
  assert.deepEqual(await page.evaluate(()=>window.electronAPI.ghosts.listSync().ghosts
    .filter(g=>g.manifest.id==='crush-kanban')
    .map(g=>[g.manifest.version,g.enabled,g.approval?.state,g.installedPackageSha256])),
    [['2.2.0',true,'approved','29bb18a5069fe8c9945b14df57c6ca9ac193881ea3cb5957016b46e7aa6916a2']]);
  console.log('qa-plugins',result.changes.map(r=>r.id+'='+r.status).join(' '));
  assert.equal(result.unreadable,0);
  assert(!JSON.stringify(result).includes(home));
  assert.doesNotMatch(JSON.stringify(result),/"(?:entry|dir|argv|env|profile|secretBindings|digest|ownerGeneration|instance|revision|approval)"/);
  assert(!result.plugins.some(p=>p.extension.id==='crush-pi'));
  assert(result.plugins.every(p=>p.extension.health==='passive'));
  assert.equal(await page.evaluate(async()=>{try{await window.electronAPI.crushPlugins('install');return false;}catch{return true;}}),true);
  if (upgrading) {
    const now = await roster();
    if(scenario==='rollback-0510'){
      assert.equal(now.length,7);
      assert.equal(now.filter(g=>g.version===componentVersion).length,4);
      original=await importNative();
      const ordered=rows=>rows.slice().sort((a,b)=>a.id.localeCompare(b.id));
      const expected=ordered(await roster());
      assert.equal(expected.length,7);
      assert.equal(expected.find(row=>row.id==='bridge-gemini').enabled,false);
      let migrated;
      for(const [phase,version] of [['rollback','0.5.10'],['forward',desktopVersion]]){
        await stopDesktop();
        if(phase==='rollback')migrated=recoverOldDatabase();
        else{
          assert.deepEqual(dbBytes(user),migrated);
          recordSchema(path.join(fallbackUser,localDbName),177);
        }
        const currentUser=phase==='rollback'?fallbackUser:user;
        await launch(true,phase);
        await until(()=>{
          try{return JSON.parse(fs.readFileSync(currentUser+'/bridge-health.json','utf8')).version===version;}
          catch{return false;}
        },65000,phase+' stable');
        assert.equal(fs.readFileSync(currentUser+'/upgrade-fixture','utf8'),'keep me');
        if(phase==='forward')assert.deepEqual(binding(),original);
        if(phase==='rollback'){
          const old=await roster();
          assert.equal(old.length,7);
          assert.equal(old.find(g=>g.id==='bridge-gemini').enabled,false);
          assert(!old.some(g=>g.id==='bridge-agy'));
          assert.equal(old.find(g=>g.id==='bridge-codex').version,'0.5.9');
          assert.deepEqual(dbBytes(user),migrated);
        }else assert.deepEqual(ordered(await roster()),expected);
        if(phase==='forward'){
          const view=await read('retry');
          assert.equal(view.changes.find(r=>r.id==='bridge-gemini').status,'disabled');
          assert.equal(view.changes.find(r=>r.id==='bridge-agy').status,'removed');
          await page.evaluate(localId=>{location.hash='#/cc-agent/'+localId;},original.localId);
          await page.locator('[data-chat-composer-stack]').waitFor({timeout:20000});
          await page.getByText('QA synthetic reply',{exact:true}).first().waitFor({timeout:12000});
        }
        assert(!observations().some(o=>['turn/start','thread/start','thread/resume'].includes(o.key)));
        if(phase==='forward')assert.deepEqual(binding(),original);
        console.log('qa-roundtrip',phase,version,'original-session','plugins-preserved','no-dispatch');
      }
      recordSchema(path.join(user,localDbName),179);
      fs.writeFileSync('/results/schemas.json',JSON.stringify(schemas),{flag:'wx'});
      fs.writeFileSync('/results/roundtrip.json',JSON.stringify(boots),{flag:'wx'});
      console.log('CRUSH_QA_OK rollback-0510 retained binding, disabled and removed choices across the stable desktop');
      return;
    }
    if(scenario==='baseline'){
      assert.equal(now.length,8);
      assert(now.every(g=>g.enabled));
      assert.equal(now.filter(g=>g.version===componentVersion).length,6);
      assert.equal(result.changes.filter(g=>g.status==='updated').length,6);
      assert.equal(result.changes.filter(g=>g.status==='current').length,2);
      console.log('CRUSH_QA_OK baseline migrated all eight bundled components from 0.5.10');
      return;
    }
    assert.equal(now.length,7);
    assert(!now.some(g=>g.id==='bridge-agy'));
    if(scenario==='upgrade-active')return checkActiveUpgrade(original,roster,read);
    const gemini=now.find(g=>g.id==='bridge-gemini');
    assert.equal(gemini.version,previousVersion);assert(!gemini.enabled);
    for(const id of ['bridge-codex','bridge-claude','bridge-deepseek','bridge-vessel']){
      assert.equal(now.find(g=>g.id===id).version,componentVersion);
      assert.equal(result.changes.find(g=>g.id===id).status,'updated');
    }
    assert.equal(result.changes.find(g=>g.id==='bridge-gemini').status,'disabled');
    assert.equal(result.changes.find(g=>g.id==='bridge-agy').status,'removed');
    await read('retry');assert.deepEqual(await roster(),now);
    assert.deepEqual(binding(),original);
    await page.evaluate(localId=>{location.hash='#/cc-agent/'+localId;},original.localId);
    await page.locator('[data-chat-composer-stack]').waitFor({timeout:15000});
    await page.getByText('QA synthetic reply',{exact:true}).first().waitFor({timeout:10000});
    assert(!observations().some(o=>o.key==='thread/start'||o.key==='turn/start'));
    if(scenario.startsWith('rollback-')){
      const ordered=rows=>rows.slice().sort((a,b)=>a.id.localeCompare(b.id));
      const expected=ordered(now);
      for(const [phase,version] of [['rollback',saved?'1.0.2':previousVersion],['forward',desktopVersion]]){
        await stopDesktop();
        if(saved)saved.switchProfile(phase);
        await launch(true,phase);
        await until(()=>{
          try{return JSON.parse(fs.readFileSync(user+'/bridge-health.json','utf8')).version===version;}
          catch{return false;}
        },65000,phase+' desktop');
        await until(async()=>(await read().catch(()=>null))?.changes.length===(phase==="rollback" ? 8 : 9),55000,phase+' component scan');
        assert.equal(fs.readFileSync(user+'/upgrade-fixture','utf8'),'keep me');
        assert.deepEqual(binding(),original);
        const view=await read('retry');
        assert.equal(view.unreadable,0);
        assert.equal(view.changes.find(r=>r.id==='bridge-gemini').status,'disabled');
        assert.equal(view.changes.find(r=>r.id==='bridge-agy').status,'removed');
        for(const id of ['bridge-codex','bridge-claude','bridge-deepseek','bridge-vessel']){
          assert.equal(view.changes.find(r=>r.id===id).status,phase==='rollback'&&!saved?'foreign':'current');
        }
        if(phase==='rollback'&&saved)await saved.verifyRoster();
        else assert.deepEqual(ordered(await roster()),expected);
        await page.evaluate(localId=>{location.hash='#/cc-agent/'+localId;},original.localId);
        await page.locator('[data-chat-composer-stack]').waitFor({timeout:20000});
        await page.getByText('QA synthetic reply',{exact:true}).first().waitFor({timeout:12000});
        assert(!observations().some(o=>['turn/start','thread/start','thread/resume'].includes(o.key)));
        assert.deepEqual(binding(),original);
        console.log('qa-roundtrip',phase,version,'original-session','plugins-preserved','no-dispatch');
      }
    }
    await changePlugin('bridge-gemini','enable');
    const eligible = await read();
    assert.equal(eligible.changes.find(g=>g.id==='bridge-gemini').status,'available');
    assert.equal((await roster()).find(g=>g.id==='bridge-gemini').version,previousVersion);
    const applied = await read('retry');
    const updated = await roster();
    assert.equal(applied.changes.find(g=>g.id==='bridge-gemini').status,'updated');
    assert(updated.some(g=>g.id==='bridge-gemini' && g.enabled && g.version===componentVersion));
    assert(!updated.some(g=>g.id==='bridge-agy'));
    assert.deepEqual(binding(),original);
    assert(!observations().some(o=>o.key==='thread/start'||o.key==='turn/start'));
    if(saved){
      saved.verifyBackups();
      assert.deepEqual(schemas,[179,179,179,179]);
      fs.writeFileSync('/results/schemas.json',JSON.stringify(schemas),{flag:'wx'});
    }
    if(scenario.startsWith('rollback-'))fs.writeFileSync('/results/roundtrip.json',JSON.stringify(boots),{flag:'wx'});
    console.log('CRUSH_QA_OK',scenario,'retained conversation, binding, disable, uninstall and explicit update after reactivation from',previousVersion);
    return;
  }
  assert(result.changes.every(r=>r.status==='installed'));
  await waitInstalled();
  assert.equal((await roster()).length,8);
  assert.ok(await page.evaluate(()=>window.electronAPI.saveDisplayLanguage('zh-CN')));
  await page.reload();
  await page.locator('[data-crush-native]').first().waitFor({timeout:30000});
  await page.evaluate(()=>{location.hash='#/plugins';});
  const catalog=page.getByTestId('crush-catalog');
  await catalog.getByRole('button',{name:'管理',exact:true}).click({timeout:16000});
  const panel=page.getByTestId('crush-runtime-panel');
  await panel.getByRole('button',{name:'运行状态'}).click({timeout:8000});
  const rows=panel.getByRole('listitem');
  await until(async()=>await rows.count()===result.plugins.length,9000,'state rows');
  for(const [area,amount] of [['模型与智能体',5],['设备与网络',2],['工作区',1],['全部',9]]) {
    const filter=catalog.getByRole('button',{name:area+' · '+amount,exact:true});
    await filter.click({timeout:6500});
    await until(async()=>await rows.count()===amount,4000,'filter '+area);
    assert.equal(await filter.getAttribute('aria-pressed'),'true');
  }
  const countBefore=observations().filter(o=>o.key==='thread/start'||o.key==='turn/start').length;
  await panel.getByRole('button',{name:'刷新状态'}).click();
  await page.getByTestId('crush-runtime-panel').getByRole('button',{name:'刷新状态'}).waitFor();
  await wait(1600);
  await page.screenshot({path:'/results/plugins.png'});
  const details=panel.locator('details').filter({has:page.getByText('bridge-codex',{exact:true})});
  assert.equal(await details.count(),1);
  const summary=details.locator('summary');
  const shadow=await summary.evaluate(node=>getComputedStyle(node).boxShadow);
  await summary.focus();
  await page.keyboard.press('Shift+Tab');
  await page.keyboard.press('Tab');
  assert.equal(await summary.evaluate((node,before)=>node.matches(':focus-visible') &&
     getComputedStyle(node).boxShadow!=='none' && getComputedStyle(node).boxShadow!==before,shadow),true);
  await page.keyboard.press('Enter');
  await details.getByText('原生引擎',{exact:true}).waitFor({timeout:6000});
  await details.getByText('对话',{exact:true}).waitFor({timeout:6000});
  assert((await details.innerText()).includes('最低宿主版本'));
  await page.setViewportSize({width:920,height:680});
  await wait(300);
  assert.equal(await panel.evaluate(node=>node.scrollWidth<=node.clientWidth+1),true);
  assert.equal(await details.evaluate(node=>node.scrollWidth<=node.clientWidth+1),true);
  await details.scrollIntoViewIfNeeded();
  await page.screenshot({path:'/results/plugin-details.png'});
  await page.setViewportSize({width:1280,height:800});
  assert.equal(await panel.evaluate(node=>node.scrollWidth<=node.clientWidth+1),true);
  assert.equal(observations().filter(o=>o.key==='thread/start'||o.key==='turn/start').length,countBefore);
  for(const id of ['bridge-history','bridge-vessel']) {
    await changePlugin(id,'disable');
    assert.equal((await read()).plugins.find(p=>p.extension.id===id).state,'disabled');
    if(id==='bridge-history')assert.equal(await page.evaluate(async()=>{try{await window.electronAPI.crushNative.list();return false;}catch{return true;}}),true);
    else assert.equal((await page.evaluate(()=>window.electronAPI.bridgeWorkspace({op:'devices'}))).error,'inactive');
    await changePlugin(id,'enable');
    assert.notEqual((await read()).plugins.find(p=>p.extension.id===id).state,'disabled');
  }
  await changePlugin('bridge-history','uninstall');
  await stopDesktop();
  await launch(true);
  await until(async () => (await read().catch(()=>null))?.changes.length === 9,55000,'restart status');
  assert.equal((await read()).changes.find(g=>g.id==='bridge-history').status,'removed');
  assert(!(await roster()).some(g=>g.id==='bridge-history'));
  console.log('CRUSH_QA_OK plugins passive status, controls, disable, enable and persistent uninstall');
}
async function run(){
 await launch();
 if(scenario==='plugins'||upgrading)return checkPlugins();
 if(scenario==='management')return require('./packaged-management.cjs')({page,observations,until,changePlugin,wait});
 if(scenario==='pi')await checkOptionalPi();
 if(scenario==='idle')return checkIdle();
 if(scenario==='control')return require('./packaged-control.cjs')({page,changePlugin,observations});
 if(scenario==='control-pair'||scenario==='control-direct')return require('./packaged-pair.cjs')({page,scenario,observations});
 if(scenario==='workflow')return require('./packaged-workflow.cjs')({page,changePlugin,observations});
 if(scenario==='messages')return require('./packaged-messages.cjs')({page,changePlugin,observations});
 if(scenario==='vessel')return require('./packaged-vessel.cjs')({page,changePlugin,observations});
 if(scenario==='catalog')return require('./packaged-catalog.cjs')({
   currentPage:()=>page,workspace,until,observations,
   restart:async()=>{await stopDesktop();await launch(true);},
 });
 if(scenario==='resident')return require('./resident-plugins.cjs')({
   currentPage:()=>page,workspace,changePlugin,processes,desktopPid:()=>app.pid,wait,until,observations,
   restart:async()=>{await stopDesktop();await launch(true);},
 });
 if(scenario==='settings'||scenario==='settings-context'||scenario==='settings-plugins')return settings();
 const section=page.locator('[data-crush-native]').first();
 await section.waitFor({timeout:12000});
 if(scenario!=='archive')await until(()=>observations().some(it=>it.key==='login status'&&it.valid),16000,'login');
 if(scenario!=='pending')await wait(2000);
 if(scenario==='features'){
   await section.locator('[data-native-engine="bridge-codex"]').first().click({timeout:14000});
   const block=page.locator('[data-native-capabilities]');
   await block.waitFor({timeout:11000});
   const text=await block.innerText();
   for(const value of ['App Server','自定义','已登录','thread/resume'])assert.ok(text.includes(value));
   assert.ok(!text.includes(profile));
   assert.ok(!observations().some(it=>it.key==='app-server'));
   await page.screenshot({path:'/results/features.png'});
   console.log('CRUSH_QA_OK features cached capability proof without starting a session');
   return;
 }
 if(scenario==='draft'){
   const engine=section.locator('[data-native-engine="bridge-codex"]').first();
   await until(async()=>await engine.getAttribute('aria-pressed')==='true',18000,'default native selection');
   const draft=page.locator('[contenteditable="true"]:visible, textarea:visible').first();
   await draft.click({timeout:6000});await page.keyboard.insertText('QA follow up');await page.keyboard.press('Enter');
   const row=await until(()=>binding(),30000,'draft binding');
   assert.ok(!row.localId.startsWith('imp-'));assert.match(row.provider,/bridge-codex:codex$/);
   assert.equal(row.kind,'acp');assert.equal(row.local,1);assert.equal(row.nonremote,1);
   const editor=page.locator('[data-chat-composer-stack] [contenteditable="true"]:visible, [data-chat-composer-stack] textarea:visible').first();
   await checkReview(row,editor);
   assert.equal(observations().filter(it=>it.key==='thread/start').length,1);
   assert.equal(observations().filter(it=>it.key==='thread/resume').length,1);
   assert.equal(binding().localId,row.localId);
   assert.ok(!observations().some(it=>it.key!=='--version'&&!it.valid));
   console.log('CRUSH_QA_OK draft new session, review and explicit same-thread reply');
   return;
 }
 const rows=section.locator('[data-native-item="codex"]');
 await rows.first().waitFor({timeout:14000});
 assert.equal(await rows.count(),1);
 assert.match(await rows.first().innerText(),/QA isolated native entry/);
 assert.equal(await page.getByText('QA wrong profile').count(),0);
 await rows.first().click();
 await page.locator('[data-native-messages]').getByText('QA synthetic reply').waitFor({timeout:8000});
 if(scenario==='pending'){
   assert.equal(await page.locator('[data-native-restore]').getAttribute('data-native-restore'),'checking');
   assert.equal(await page.locator('[data-native-open]').isDisabled(),true);
   assert.equal(binding(),undefined);
   assert(!observations().some(o=>o.key==='app-server'));
   fs.writeFileSync('/results/finish-probe','1',{flag:'wx'});
 }
 await page.screenshot({path:'/results/preview.png'});
 const mode=await readRestoreMode();
 console.log('qa-preview',mode,'probes',observations().length);
 assert.equal(mode,isArchive?'archive':'thread/resume');
 assert.equal(await page.evaluate(async wrong=>{
   const api=window.electronAPI.crushNative;
   const row=(await api.list()).entries.find(e=>e.source==='codex');
   try {await api.open(row.key,wrong);return 'opened';} catch {return 'denied';}
 },isArchive?'thread/resume':'archive'),'denied');
 assert.equal(binding(),undefined);
 if(scenario==='changed'){
   const dir=profile+'/sessions/2026/12/15';
   fs.appendFileSync(path.join(dir,fs.readdirSync(dir)[0]),'{}\n');
   await page.locator('[data-native-open]').click();
   await page.getByText('原会话或引擎状态已变化，请返回列表刷新后重试。').waitFor({timeout:6000});
   assert.equal(binding(),undefined);
   assert.ok(!observations().some(it=>it.key==='app-server'));
   console.log('CRUSH_QA_OK changed refused stale selection');
   return;
 }
 await page.locator('[data-native-open]').click();
 const row=await until(()=>{const b=binding();return b?.status==='ready'&&b;},18000,'transaction');
 assert.ok(row.sourceId.endsWith('.'+id)&&row.sourceId.startsWith('profile.'));
 assert.equal(row.mode,isArchive?'archive':'native');
 assert.equal(row.sdk,isArchive?null:id);
 assert.equal(row.kind,'acp');
 if(isArchive)assert.equal(row.provider,null);
 else {assert.ok(row.fingerprint.startsWith('crush1.'));assert.match(row.provider,/bridge-codex:codex$/);}
 await wait(1800);
 if (isArchive) {
   await page.locator('[data-crush-readonly-import]').waitFor({timeout:7000});
   assert.equal(await page.locator('[data-chat-composer-stack]').count(),0);
   if (scenario==='archive')assert.equal(observations().length,0);
   else {
     assert.ok(observations().some(it=>it.key==='schema'&&it.valid));
     assert.ok(!observations().some(it=>it.key==='app-server'));
   }
 } else {
   await page.locator('[data-chat-composer-stack]').waitFor({timeout:7000});
   assert.ok(observations().some(it=>it.key==='schema'&&it.valid));
   if(scenario==='switch'){
     await stopDesktop();
     fs.writeFileSync('/results/switch','1');
     await launch(true);
     await page.evaluate(id=>{location.hash='#/cc-agent/'+id;},row.localId);
     await page.locator('[data-crush-readonly-import]').waitFor({timeout:16000});
     await page.getByText('QA synthetic reply',{exact:true}).first().waitFor({timeout:5000});
     assert.equal(await page.locator('[data-chat-composer-stack]').count(),0);
     assert.ok(!observations().some(it=>it.key==='app-server'));
     assert.deepEqual(binding(),row);
     console.log('CRUSH_QA_OK switch reopened original record read-only without reassigning it');
     return;
   }
   const editor=page.locator('[data-chat-composer-stack] [contenteditable="true"]:visible, [data-chat-composer-stack] textarea:visible').first();
   const loggedOut=scenario==='logout'||scenario==='logout-zero';
   if(loggedOut)fs.writeFileSync('/results/logout','1');
   await editor.waitFor({timeout:5000});await editor.click();await page.keyboard.insertText('QA follow up');
   await page.keyboard.press('Enter');
   if(scenario==='busy')return checkBusy(row);
   if(scenario==='review'||scenario==='restart'){
     await checkReview(row,editor);
   }else if(scenario==='mismatch'||loggedOut){
     await until(()=>observations().some(it=>it.key===(scenario==='mismatch'?'thread/resume':'signed-out')),28000,'rejected');
     await wait(12500);
     const visible=await page.evaluate(()=>document.body.innerText);
     assert.doesNotMatch(visible,/Continues automatically when network returns|网络恢复后自动|自动继续|Running\.\.\.|正在运行|1 个任务运行中/);
     assert.match(visible,/could not restore|was not sent|未发送|无法恢复|未能恢复|登录/);
     assert.ok(!observations().some(it=>it.key==='turn/start'||it.key==='cold-start'));
     assert.equal(binding().sdk,id);
     assert.equal(await page.getByText('QA resumed original thread',{exact:true}).count(),0);
   } else {
     await page.getByText('QA resumed original thread',{exact:true}).first().waitFor({timeout:45000});
     for(const key of ['thread/resume','turn/start'])assert.equal(observations().filter(it=>it.key===key&&it.valid).length,1);
     const journal=new DatabaseSync(home+'/.crush-runtime/sessions-v1.sqlite',{readOnly:true});
     try{
       const session=journal.prepare('SELECT key,state FROM sessions WHERE native=?').get(id);
       assert.equal(session.state,'ready');
       assert.equal(session.key,row.fingerprint.split(':')[0]);
       const op=journal.prepare('SELECT kind,status FROM operations WHERE key=?').all(session.key);
       assert.equal(op.length,1);assert.equal(op[0].kind,'send');assert.equal(op[0].status,'done');
     }finally{journal.close();}
   }
   assert.ok(!observations().some(it=>it.key!=='--version'&&(!it.valid||it.key==='unexpected')));
 }
 await page.screenshot({path:'/results/import.png'});
 console.log('CRUSH_QA_OK',scenario, 'editor and session binding verified');
}
run().catch(async e=>{
 console.log('qa-issue',String(e.message).slice(0,190),e.stack.split('\n').filter(l=>l.includes('/qa/probe')).slice(0,2).join(' '));
 console.log('qa-observations',JSON.stringify(observations().slice(-15)));
 for(const p of browser?.contexts().flatMap(c=>c.pages())||[]) {
   console.log('qa-ui',(await p.evaluate(()=>document.body?.innerText?.slice(0,182)).catch(()=>''))?.replace(/\n/g,'/'));
   await p.screenshot({path:'/results/failure-'+Math.round(Math.random()*1e5)+'.png',timeout:1500}).catch(()=>{});
 }
 process.exitCode=1;
}).finally(async()=>{
 fs.writeFileSync('/results/calls.json',JSON.stringify(observations()));
 await stopDesktop();
});
