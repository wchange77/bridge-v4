'use strict';
// Fixed, synthetic message protocol for a temporary client on each host. No model,
// shell, arbitrary command, host name or project path is supplied by the peer.
process.once('uncaughtException',error=>{
  const here=error.stack?.match(/matrix-peer.cjs:(\d+)/)?.[1]??'0';
  const reason=/^[A-Z_]+$/.test(error.code)?error.code:'BOOT_ERROR';
  console.log('MATRIX '+JSON.stringify({ok:false,reason,source:here}));
  process.exitCode=1;
});
const fs=require('node:fs');
const os=require('node:os');
const path=require('node:path');
const assert=require('node:assert/strict');
const {randomBytes}=require('node:crypto');
const {createInterface}=require('node:readline');
const {setTimeout:delay}=require('node:timers/promises');
const {DatabaseSync}=require('node:sqlite');
const {Receiver}=require('./bundle/services/vessel/worker.cjs');
const {gatewayCall,runLink}=require('./bundle/plugins/vessel/bridge-vessel/node/vessel.cjs');
const {catalog,driver:nativeDriver}=require('./bundle/adapters/index.cjs');
const {locate}=require('./bundle/adapters/resolve.cjs');
const root=fs.realpathSync(process.cwd());
const home=fs.realpathSync(os.homedir());
const binary=path.join(home,'.local','bin');
assert.equal(home,root);
assert.equal(root,fs.realpathSync(os.tmpdir()));
assert.equal(root,fs.realpathSync(__dirname));
const workspace=path.join(root,'public-demo');
fs.mkdirSync(workspace,{mode:0o700});
let driver=nativeDriver;
if(process.platform==='darwin'){
  // This data volume permits reading scripts but does not execute files.
  // Inject the Node-based CLI double only in the fixture. The packaged
  // inspector, protocol bridge, policy, Runtime and journal are unchanged.
  const {spawn}=require('node:child_process');
  const {oneShot}=require('./bundle/packages/agent-core/peer.cjs');
  const file=path.join(root,'fixture-entry.cjs');
  fs.writeFileSync(file,[
    "const assert=require('node:assert/strict');",
    "const mode=process.argv.pop();",
    "assert(['native','worker'].includes(mode));",
    "require('./bundle/adapters/codex/node/resolve.cjs').locate=name=>{",
    "assert.equal(name,'codex');return {program:process.execPath,args:[__dirname+'/.local/bin/fixture.cjs']};};",
    "require('./bundle/adapters/codex/node/'+mode+'.cjs');"
  ].join('\n'),{flag:'wx'});
  const launch=mode=>spawn(process.execPath,[file,mode],{cwd:workspace,env:process.env,stdio:['pipe','pipe','ignore']});
  driver=meta=>{
    assert.equal(meta.source,'codex');
    return {inspect:()=>oneShot(launch('worker'),'engine/inspect',{}),open:()=>launch('native')};
  };
}else{
  const located=locate('codex');
  assert.ok(located&&(located.args[0]||located.program).startsWith(binary+path.sep));
}
const link=runLink();
const operations=new Set(['pulse','claim','start','finish','post','stream','sync','letter','cancel','stop']);
const faults=new Set(['denied','invalid','connection','timeout','mismatch','private','failed','transport','unsupported',
  'stale','unavailable','integrity','occupied','state','native timeout']);
let transitionFault='';
async function send(payload){
  try{return await link(payload);}
  catch(error){
    const action=payload?.action?.op;
    if(operations.has(action))transitionFault=action+' '+(faults.has(error?.message)?error.message:'failed');
    throw error;
  }
}
const device=process.argv[2];
const nonce=()=>randomBytes(16).toString('hex');
const marker=path.join(root,'release');
const trace=path.join(root,'calls');
function turns(){
  const rows=fs.existsSync(trace)?fs.readFileSync(trace,'utf8').trim().split(/\r?\n/):[];
  const turn=rows.filter(r=>r.startsWith('turn/start '));
  assert(turn.every(r=>r==='turn/start readOnly local'));
  return turn.length;
}
function ledger(){
  const db=new DatabaseSync(path.join(home,'.crush-runtime','sessions-v1.sqlite'),{readOnly:true});
  try{return db.prepare("SELECT count(*) AS n FROM operations WHERE kind='send' AND status='done'").get().n;}
  finally{db.close();}
}
const expect=async check=>{
  const until=Date.now()+12000;
  while(Date.now()<until){
    if(check())return;
    await delay(25);
  }
  throw Error('native timeout');
};
const route=(from,to)=>({from,to,project:'demo',repo:'demo',source:'codex'});
const idOk=id=>typeof id==='string'&&/^[a-f0-9]{32}$/.test(id);
const {Room}=require('./bundle/services/messages/room.cjs');
const {privateDirectory}=require('./bundle/packages/session-core/index.cjs');
const {Gateway}=require('./bundle/services/messages/gateway.cjs');
const {Local,pluginEvent}=require('./bundle/services/messages/local.cjs');
const {Delivery}=require('./bundle/services/messages/delivery.cjs');
const {Mobile}=require('./bundle/services/messages/mobile.cjs');
const http=require('node:http');
let room,worker,baseline,logged,resumes,receipts,lost,local,gateway,mobile,origin,operator,watcher;
let first,second,third,head,askAgain;
const countResumes=()=>fs.existsSync(trace)?fs.readFileSync(trace,'utf8').trim().split(/\r?\n/).filter(r=>r==='thread/resume').length:0;
const verified=value=>{
  if(!value?.ok)throw Error(value?.error??'invalid');
  return value.data;
};
function web(url,payload,session){
  const body=Buffer.from(JSON.stringify(payload));
  const headers={'Content-Type':'application/json','Content-Length':body.length,Origin:origin,'X-Crush':'1'};
  headers['X-Crush-Tab']=session?.tab??nonce();
  if(session){headers.Cookie=session.cookie;headers['X-Crush-Session']=session.csrf;}
  return new Promise((resolve,reject)=>{
    const req=http.request(origin+url,{headers,method:'POST',agent:false},res=>{
      const bytes=[];
      res.on('data',b=>bytes.push(b));res.on('error',reject);
      res.on('end',()=>{
        try{
          const value=JSON.parse(Buffer.concat(bytes));
          if(value.ok&&url==='/pair'){
            value.data.cookie=res.headers['set-cookie'][0].split(';')[0];
            value.data.tab=headers['X-Crush-Tab'];
          }
          resolve(value);
        }catch(error){reject(error);}
      });
    });
    req.on('error',reject);req.setTimeout(12000,()=>req.destroy(Error('timeout')));req.end(body);
  });
}
const phone=async(payload,user=operator)=>verified(await web('/api',payload,user));
const desktop=payload=>gatewayCall('desktop',payload,()=>true);
const plugin=(text,event=nonce(),sender='owner')=>pluginEvent('slack',{direct:true,connection:'example',chat:'self',event,sender,text});
const preview=text=>({op:'preview',event:nonce(),text,reply:true});
const confirm=({id,ticket})=>({op:'confirm',id,ticket});
const message=id=>({op:'get',id});
async function release(){
  if(worker){
    // The deliberately held test CLI cannot finish if the controller exits before the offline step.
    if(!fs.existsSync(marker))fs.writeFileSync(marker,'release',{flag:'wx',mode:0o600});
    await worker.stop().catch(()=>{});
  }
  await local?.close();await mobile?.close();gateway?.close();
  worker=room=local=gateway=mobile=operator=watcher=undefined;
}
function checkReceipt(wanted){
  if(receipts===wanted)return;
  const local=turns()-baseline===wanted&&ledger()-logged===wanted;
  throw Error(local?'receipt not uploaded':'no local receipt');
}
async function act(command,other,expected){
  transitionFault='';
  switch(command){
    case 'sender':
    case 'receiver':{
      assert(!room&&/^[0-9a-f]{64}$/.test(expected));
      const from=command==='sender'?device:other,to=command==='sender'?other:device;
      const name=from+'-'+to;
      fs.writeFileSync(path.join(privateDirectory(),'room-'+name+'.json'),JSON.stringify({
        schema:'crush.room/1',route:route(from,to),key:Buffer.from(expected,'hex').toString('base64url')
      }),{flag:'wx',mode:0o600});
      room=new Room(name);
      return {stream:room.stream};
    }
    case 'accept':{
      if(fs.existsSync(marker))fs.unlinkSync(marker);
      baseline=turns();resumes=countResumes();receipts=0;lost=0;
      const delivery=new Delivery(room,true);
      worker=new Receiver({root:workspace,publicOnly:true,route:room.route,catalog,driver,delivery,
        post:send,emit:e=>{if(e.event==='receipt')receipts++;if(e.event==='reconcile')lost++;}});
      const state=await worker.tick();
      assert(state.ready&&!state.busy);
      logged=ledger();
      return {ready:true};
    }
    case 'mobile':{
      gateway=await new Gateway(room,send).start();
      local=new Local(gateway,room,{desktop:'send',im:['slack']});
      await local.listen();
      mobile=new Mobile(gateway,room);
      origin=(await mobile.listen()).origin;
      const code=mobile.issue('send');
      operator=verified(await web('/pair',{code}));
      assert.equal((await web('/pair',{code})).ok,false);
      watcher=verified(await web('/pair',{code:mobile.issue('view')}));
      assert.equal(verified(await web('/open',{},operator)).id,operator.id);
      const otherTab={...operator,tab:watcher.tab};
      assert.equal((await web('/open',{},otherTab)).ok,false);
      assert.equal((await web('/api',{op:'state'},otherTab)).ok,false);
      const ask=preview('public question');
      first=await phone(ask);
      assert(idOk(first.id)&&first.state.previous===null);
      const results=await Promise.all(Array.from({length:5},()=>phone(confirm(first))));
      assert.equal(results.filter(r=>!r.duplicate).length,1);
      assert(results.every(r=>r.id===first.id&&r.status==='queued'));
      assert.equal((await phone(ask)).duplicate,true);
      return {unique:1,duplicates:5};
    }
    case 'run':{
      assert((await worker.tick()).busy);
      await worker.idle();
      checkReceipt(1);
      assert.equal(turns()-baseline,1);
      assert.equal(ledger()-logged,1);
      return {turns:1};
    }
    case 'desktop':{
      head=await desktop({op:'sync',after:0});
      assert.equal(head.items.length,1);
      const [row]=head.items;
      assert(row.via==='mobile'&&row.id===first.id&&row.answer==='ok local'&&row.status==='done');
      const info=await phone(message(first.id),watcher);
      assert.equal(info.status,'done');
      assert(!Object.hasOwn(info,'text')&&!Object.hasOwn(info,'answer'));
      assert.equal((await web('/api',preview('denied'),watcher)).ok,false);
      second=await desktop({...preview('hold'),previous:head.state.previous,version:head.state.version});
      assert.equal(second.state.previous,first.id);
      assert.equal((await desktop(confirm(second))).status,'queued');
      return {read:1,restricted:1};
    }
    case 'start':{
      assert((await worker.tick()).busy);
      await expect(()=>turns()===baseline+2);
      assert.equal(countResumes()-resumes,1);
      return {resumed:1};
    }
    case 'running':{
      assert.equal((await phone(message(second.id))).status,'running');
      return {running:true};
    }
    case 'offline':{
      const check=await web('/api',message(second.id),operator);
      assert(!check.ok&&['connection','timeout','unavailable'].includes(check.error));
      return {offline:1};
    }
    case 'local':{
      fs.writeFileSync(marker,'release',{flag:'wx',mode:0o600});
      await worker.idle();
      assert(lost===1&&receipts===1);
      assert.equal(ledger()-logged,2);
      assert.equal(turns()-baseline,2);
      return {retained:1};
    }
    case 'recover':{
      await worker.tick();await worker.idle();
      checkReceipt(2);
      assert.equal(turns()-baseline,2);
      return {recovered:1};
    }
    case 'plugin':{
      const page=await phone({op:'sync',after:head.after,version:head.state.version});
      assert.equal(page.items.length,1);
      const [row]=page.items;
      assert(row.via==='desktop'&&row.id===second.id&&row.status==='done'&&row.answer==='ok local');
      const prior=await desktop(confirm(second));
      assert(prior.duplicate&&prior.status==='done');
      const pair=await plugin('/crush pair');
      const code=pair.reply.split('\n').pop();
      local.inbox.allow(code,'send');
      const ask=await plugin('/crush ask+ public continuation');
      const command=ask.reply.split('\n').pop();
      const match=command.match(/^\/crush confirm ([0-9a-f]{32}) [0-9a-f]{32}$/);
      assert(match);
      third=match[1];
      const event=nonce();
      assert.match((await plugin(command,event,'another')).reply,/\/crush pair/);
      assert.match((await plugin(command,event)).reply,/\/crush result/);
      assert.deepEqual(await plugin(command,event),{duplicate:true});
      askAgain='/crush result '+third;
      return {incremental:1,duplicate:2,isolated:1};
    }
    case 'continued':{
      assert((await worker.tick()).busy);
      await worker.idle();
      checkReceipt(3);
      assert.equal(turns()-baseline,3);
      assert.equal(countResumes()-resumes,2);
      assert.equal(ledger()-logged,3);
      return {turns:3,resumes:2};
    }
    case 'cancel':{
      const original=await plugin(askAgain);
      assert(original.reply.includes(third)&&original.reply.includes('ok local'));
      assert(!(await plugin(askAgain,nonce(),'different')).reply.includes('ok local'));
      const data=await desktop({op:'sync',after:0});
      assert.deepEqual(data.items.map(item=>item.via),['mobile','desktop','slack']);
      assert(data.items.every(row=>row.status==='done'&&row.answer==='ok local'));
      const draft=await phone(preview('pending mobile'));
      assert.equal((await phone(confirm(draft))).status,'queued');
      await assert.rejects(desktop({op:'cancel',id:draft.id}),/denied/);
      assert.equal(await mobile.revoke(operator.id),'cancelled');
      assert.equal((await web('/api',message(draft.id),operator)).ok,false);
      assert.equal((await desktop(message(draft.id))).status,'cancelled');
      const queued=await desktop(preview('pending revocation'));
      assert.equal((await desktop(confirm(queued))).status,'queued');
      return {delivered:1,revoked:1,cancelled:1};
    }
    case 'denied':{
      await assert.rejects(desktop(message(first.id)),/denied/);
      await assert.rejects(desktop(preview('not authorized')),/denied/);
      const denied=await web('/api',message(first.id),watcher);
      assert(!denied.ok&&denied.error==='denied');
      await release();
      return {blocked:3};
    }
    case 'revoked':{
      await assert.rejects(worker.tick(),e=>e.message==='denied');
      await worker.stop().catch(e=>assert.equal(e.message,'denied'));
      assert.equal(ledger()-logged,3);
      assert.equal(turns()-baseline,3);
      assert.equal(countResumes()-resumes,2);
      checkReceipt(3);
      worker=undefined;
      await release();
      return {undispatched:2};
    }
    default:throw Error('invalid');
  }
}
async function start(){
  const write=data=>process.stdout.write('MATRIX '+JSON.stringify(data)+'\n');
  write({os:process.platform,node:process.versions.node});
  try{
    for await(const line of createInterface({input:process.stdin})){
      const {command,peer,id}=JSON.parse(line);
      if(command==='close')break;
      try{
        assert(/^station-[abcd]$/.test(peer)&&peer!==device);
        write({ok:true,...await act(command,peer,id)});
      }catch(error){
        const kind=error?.kind||error?.message;
        let reason=transitionFault||(faults.has(kind)?kind:'assertion');
        if(['receipt not uploaded','no local receipt'].includes(kind)){
          reason=transitionFault?transitionFault+(kind==='receipt not uploaded'?' saved':' empty'):kind;
        }
        const frames=Array.from(error.stack?.matchAll(/matrix-peer.cjs:(\d+)/g)??[]);
        const source=frames.at(-2)?.[1]??frames[0]?.[1]??'unknown';
        write({ok:false,reason,source});
      }
    }
  }finally{await release();}
}
start().catch(()=>{process.exitCode=1;});
