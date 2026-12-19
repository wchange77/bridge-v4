'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const http=require('node:http');
const fs=require('node:fs');
const path=require('node:path');
const {once}=require('node:events');
const {spawnSync}=require('node:child_process');
const {createInterface}=require('node:readline');
const {setup}=require('./message-fixture.cjs');
const {turns,until,sha,nonce}=require('./vessel-fixture.cjs');
const {Mobile}=require('/bundle/services/messages/mobile.cjs');
const {Local,pluginEvent}=require('/bundle/services/messages/local.cjs');
const {supported}=require('/bundle/services/messages/inbox.cjs');
const {gatewayCall,packet}=require('/bundle/plugins/vessel/bridge-vessel/node/vessel.cjs');
const options={timeout:45000};
const main='/bundle/messages.cjs';
const event=(text,overrides={})=>({via:'feishu',principal:sha('demo-app/chat/user/lane'),event:sha(nonce()),text,...overrides});
const code=reply=>reply.match(/\b[a-f0-9]{16}$/)?.[0];
const direct=(text,overrides={})=>({connection:'verified-test',chat:'room-a',sender:'user-a',event:nonce(),text,direct:true,...overrides});
const im=input=>gatewayCall('im',input,()=>true);
const desktop=input=>gatewayCall('desktop',input,()=>true);
function exchange(port,url,data,headers={},method='POST'){
  return new Promise((resolve,reject)=>{
    const req=http.request({hostname:'127.0.0.1',port,agent:false,method,path:url,headers:{
      'Content-Length':data.length,...headers}},res=>{
      const chunks=[];
      res.on('data',chunk=>chunks.push(chunk));
      res.on('end',()=>resolve({status:res.statusCode,headers:res.headers,data:Buffer.concat(chunks)}));
      res.on('error',reject);
    });
    req.on('error',reject);req.setTimeout(8000,()=>req.destroy(Error('timeout')));req.end(data);
  });
}
function controller(peer,args){
  const proc=peer.child([main,...args]);
  const rows=[];
  proc.stderr.resume();
  createInterface({input:proc.stdout}).on('line',line=>rows.push(JSON.parse(line)));
  async function read(i){
    await until(()=>rows.length>i||proc.exitCode!==null,'control event');
    if(rows.length<=i)throw Error('controller closed');
    return rows[i];
  }
  return {proc,rows,read,async command(line){
    const size=rows.length;
    proc.stdin.write(line+'\n');return read(size);
  },async stop(signal){
    const exit=once(proc,'exit');
    if(signal)proc.kill(signal);
    else proc.stdin.end('stop\n');
    const [status]=await exit;
    assert.equal(status,0);
  }};
}

test('isolated desktop service supports scoped channels, delivery deduplication and owner revocation',options,async t=>{
  const f=await setup(t);
  const local=new Local(f.gateway,f.room,{im:supported,desktop:'read'});
  await local.listen();t.after(()=>local.close());
  assert.equal((await desktop({op:'state'})).role,'read');
  await assert.rejects(desktop({op:'preview',text:'no',event:nonce(),reply:true}),/denied/);
  for(const via of supported){
    const submit=text=>im(event(text,{via}));
    const invitation=await submit('/crush pair');
    const number=code(invitation.reply);
    assert(number);
    const member=local.inbox.allow(number,via==='feishu'?'send':'view');
    assert.throws(()=>local.inbox.allow(number));
    assert.match((await submit('/crush status')).reply,/执行端在线/);
    if(via!=='feishu'){
      assert.match((await submit('/crush ask blocked')).reply,/未获授权/);
      await local.inbox.revoke(member.id);
      continue;
    }
    const ask=event('/crush ask+ 公开问题');
    const answer=await im(ask);
    assert.match(answer.reply,/消息摘要「公开问题」/);
    const command=answer.reply.split('\n').at(-1);
    assert.match(command,/^\/crush confirm [0-9a-f]{32} [0-9a-f]{32}$/);
    assert.deepEqual(await im(ask),{duplicate:true});
    const stranger=await im(event(command,{principal:sha('another-chat')}));
    assert.match(stranger.reply,/\/crush pair/);
    assert.equal(turns(f.receiver),0);
    const original=event(command);
    const results=await Promise.all(Array.from({length:8},()=>im(original)));
    assert.equal(results.filter(x=>x.duplicate).length,7);
    const follow=results.find(x=>x.reply).reply.split('\n').at(-1);
    assert.match(follow,/^\/crush result /);
    await f.worker.step();
    assert.equal(turns(f.receiver),1);
    assert.match((await submit(follow)).reply,/执行端回复\nok /);
    const page=await desktop({op:'sync',after:0});
    assert.equal(page.items[0].via,'feishu');
    assert.equal(page.items[0].text,'公开问题');
    await local.inbox.revoke(member.id);
    assert.match((await submit(follow)).reply,/\/crush pair/);
  }
  await assert.rejects(im(event('/crush status',{role:'send'})),/invalid/);
  await assert.rejects(gatewayCall('im',event('/crush pair'),()=>false),/denied/);
  await assert.rejects(pluginEvent('slack',direct('/crush pair',{direct:false})));
  await local.close();
  assert(!fs.readdirSync(f.sender.state).some(name=>name.endsWith('.ipc')));
  await assert.rejects(desktop({op:'state'}),/inactive/);
});

test('direct plugin topics isolate pairing, confirmation, delivery replay, results and revocation',options,async t=>{
  const f=await setup(t);
  const local=new Local(f.gateway,f.room,{im:['slack'],desktop:'read'});
  await local.listen();t.after(()=>local.close());
  const send=(topic,text,id=nonce(),overrides={})=>pluginEvent('slack',direct(text,{event:id,topic,...overrides}));
  const pair=async(topic,id)=>{
    const reply=await send(topic,'/crush pair',id);
    const number=code(reply.reply);
    assert(number);
    return local.inbox.allow(number,'send');
  };
  const sharedEvent=nonce();
  const a=await pair('topic-a',sharedEvent);
  for(const [topic,overrides] of [['topic-b',{}],['',{}],['topic-a',{connection:'other'}],
      ['topic-a',{sender:'other'}],['topic-a',{chat:'other'}]]){
    assert.match((await send(topic,'/crush status',nonce(),overrides)).reply,/\/crush pair/);
  }
  const b=await pair('topic-b',sharedEvent);
  assert.notEqual(a.id,b.id);
  const eventId=nonce();
  const draft=await send('topic-a','/crush ask+ topic one',eventId);
  const other=await send('topic-b','/crush ask+ topic two',eventId);
  const confirm=draft.reply.split('\n').at(-1);
  const another=other.reply.split('\n').at(-1);
  assert.match(confirm,/^\/crush confirm /);
  assert.match(another,/^\/crush confirm /);
  assert.notEqual(confirm,another);
  assert.doesNotMatch((await send('topic-b',confirm)).reply,/\/crush result/);
  assert.equal(turns(f.receiver),0);
  const confirmed=await send('topic-a',confirm);
  const query=confirmed.reply.split('\n').at(-1);
  assert.match(query,/^\/crush result /);
  await f.worker.step();
  assert.match((await send('topic-a',query)).reply,/执行端回复/);
  assert.doesNotMatch((await send('topic-b',query)).reply,/执行端回复|topic one/);
  await local.inbox.revoke(a.id);
  assert.match((await send('topic-a',query)).reply,/\/crush pair/);
  assert.match((await send('topic-b','/crush status')).reply,/执行端在线/);
  await pair('topic-a',nonce());
  assert.deepEqual(await send('topic-a','/crush ask+ topic one',eventId),{duplicate:true});
  assert.equal(turns(f.receiver),1);
});

test('local desktop packets are authenticated, single use and cannot be posted by a browser',options,async t=>{
  const f=await setup(t);
  const local=new Local(f.gateway,f.room,{desktop:'view'});
  await local.listen();t.after(()=>local.close());
  const filename=fs.readdirSync(f.sender.state).find(n=>n.endsWith('.ipc'));
  const {port,key}=JSON.parse(fs.readFileSync(path.join(f.sender.state,filename)));
  const payload={kind:'desktop',id:nonce(),now:Date.now(),input:{op:'state'}};
  const headers={'Content-Type':'application/octet-stream'};
  const send=(buf,extra)=>exchange(port,'/local',buf,{...headers,...extra});
  const encoded=packet(key,'request',payload);
  assert.equal((await send(encoded,{Origin:'https://example.invalid'})).status,403);
  assert.equal((await send(packet(sha('other-key'),'request',payload))).status,403);
  assert.equal((await send(packet(key,'request',{...payload,now:Date.now()-60000}))).status,403);
  const result=await send(encoded);
  assert.equal(result.status,200);
  assert(!result.data.includes('project'));
  assert.equal(packet(key,'response/'+payload.id,result.data,true).data.role,'view');
  assert.equal((await send(encoded)).status,403);
});

test('standalone CLI with a verified synthetic Slack adapter binds a reply to the source conversation',options,async t=>{
  const f=await setup(t,{skipWorker:true});
  const worker=controller(f.receiver,['receive','--room','demo','--workspace',f.receiver.workspace,'--public','--share-answer']);
  assert.equal((await worker.read(0)).state,'online');
  const svc=controller(f.sender,['serve','--room','demo','--im','slack,plugin','--mobile','0','--stdio']);
  const ready=await svc.read(0);
  assert.equal(ready.ready,true);
  assert.equal(ready.web.mode,'private');
  assert.equal((await svc.command('pair')).role,'view');
  const adapter=(input,via='slack')=>{
    const result=spawnSync(process.execPath,[main,'plugin','--channel',via],{env:f.sender.env,cwd:f.sender.workspace,
      input:JSON.stringify(input),timeout:17000,encoding:'utf8',maxBuffer:8192});
    assert.equal(result.status,0);
    return JSON.parse(result.stdout);
  };
  const pair=direct('/crush pair');
  const invitation=adapter(pair);
  const grant=await svc.command('allow '+code(invitation.reply)+' send');
  assert.equal(grant.allowed.via,'slack');
  assert.deepEqual(adapter(pair),{duplicate:true});
  const draft=adapter(direct('/crush ask+ first question'));
  const instruction=draft.reply.split('\n').at(-1);
  for(const changes of [{sender:'b'},{chat:'b'},{topic:'b'},{connection:'b'}]){
    assert.match(adapter(direct(instruction,changes)).reply,/\/crush pair/);
  }
  assert.match(adapter(direct(instruction),'plugin').reply,/\/crush pair/);
  const confirm=direct(instruction);
  const received=adapter(confirm);
  assert.deepEqual(adapter(confirm),{duplicate:true});
  await until(()=>worker.rows.some(e=>e.event==='receipt'&&e.status==='done'),'completed turn');
  const follow=received.reply.split('\n').at(-1);
  assert.match(adapter(direct(follow)).reply,/执行端回复\nok /);
  assert.equal(turns(f.receiver),1);
  assert.equal((await svc.command('revoke '+grant.allowed.id)).revoked,'closed');
  assert.match(adapter(direct(follow)).reply,/\/crush pair/);
  await svc.stop();
  await worker.stop('SIGINT');
});

test('mobile sessions enforce the configured origin, one-time code, same-site cookie and CSRF proof',options,async t=>{
  const f=await setup(t);
  for(const external of ['http://public.invalid','https://public.invalid','https://127.0.0.1/path','https://name@demo.ts.net'])
    assert.throws(()=>new Mobile(f.gateway,f.room,{external}));
  const external='https://demo.ts.net';
  const mobile=new Mobile(f.gateway,f.room,{external});
  const {port}=await mobile.listen(0);t.after(()=>mobile.close());
  const headers={'Content-Type':'application/json','X-Crush':'1','X-Crush-Tab':nonce(),Origin:external,Host:'demo.ts.net'};
  const send=(url,data,extra)=>exchange(port,url,Buffer.from(JSON.stringify(data)),{...headers,...extra});
  const code=mobile.issue();
  for(const patch of [{Host:'evil.invalid'},{Origin:'https://wrong.ts.net'},{'Sec-Fetch-Site':'cross-site'},
    {'X-Crush':'0'},{'X-Crush-Tab':'bad'},{'Content-Type':'text/plain'},{Authorization:'Bearer ignored'}]){
    assert.equal((await send('/pair',{code},patch)).status,403);
  }
  const r=await send('/pair',{code});
  assert.equal(r.status,200);
  const cookie=r.headers['set-cookie'][0];
  assert.match(cookie,/^__Host-crush-[a-f0-9]{16}=[a-f0-9]{64}; Path=\/; HttpOnly; SameSite=Strict; Max-Age=3600; Secure$/);
  assert.match(r.headers['cache-control'],/no-store/);
  assert.match(r.headers['content-security-policy'],/frame-ancestors 'none'/);
  assert.equal((await send('/pair',{code})).status,403);
  const Cookie=cookie.split(';')[0];
  assert.equal((await send('/api',{op:'state'},{Cookie})).status,403);
  const selected={Cookie,'X-Crush-Session':JSON.parse(r.data).data.csrf};
  assert(!cookie.includes(headers['X-Crush-Tab']));
  assert.equal((await send('/open',{},{Cookie})).status,200);
  for(const tab of ['',nonce()]){
    const foreign={...selected,'X-Crush-Tab':tab};
    assert.equal((await send('/open',{},foreign)).status,403);
    assert.equal((await send('/api',{op:'state'},foreign)).status,403);
    assert.equal((await send('/leave',{},foreign)).status,403);
  }
  assert.equal((await send('/api?ask=1',{op:'state'},selected)).status,403);
  assert.equal((await send('/api',{op:'preview',event:nonce(),text:'none',reply:true},selected)).status,403);
  assert.equal((await send('/api',{op:'state'},selected)).status,200);
  assert.equal((await send('/leave',{},selected)).status,200);
  assert.equal((await send('/api',{op:'state'},selected)).status,403);
  assert.equal(turns(f.receiver),0);
});

test('a second local service cannot take an active desktop binding',options,async t=>{
  const f=await setup(t);
  const a=new Local(f.gateway,f.room,{desktop:'view'});
  const b=new Local(f.gateway,f.room,{desktop:'send'});
  t.after(async()=>{await a.close();await b.close();});
  const pending=await Promise.allSettled([a.listen(),b.listen()]);
  const good=pending.findIndex(entry=>entry.status==='fulfilled');
  assert.equal(pending.filter(x=>x.status==='fulfilled').length,1);
  assert.equal(pending[1-good].reason.kind,'occupied');
  assert.equal((await desktop({op:'state'})).role,good===0?'view':'send');
  await (good===0?a:b).close();
  await assert.rejects(desktop({op:'state'}),/inactive/);
  const fresh=new Local(f.gateway,f.room,{desktop:'read'});
  t.after(()=>fresh.close());
  await fresh.listen();
  assert.equal((await desktop({op:'state'})).role,'read');
});

test('expiry withdraws an undispatched message and leaves unrelated observers active',options,async t=>{
  const f=await setup(t);
  const lease=f.gateway.grant({via:'wechat',role:'send',actor:f.room.tag('test','temporary'),ttl:120000});
  const draft=await f.preview('time limited',nonce(),lease);
  assert.equal((await f.confirm(draft,lease)).status,'queued');
  const mock=t.mock.method(Date,'now',()=>lease.until+1);
  try{f.grant('desktop','view','observer');}
  finally{mock.mock.restore();}
  await assert.rejects(f.call({op:'state'},lease),error=>error.kind==='denied');
  await until(async()=>(await f.call({op:'get',id:draft.id})).status==='cancelled','lease expiry');
  await f.worker.step();
  assert.equal(turns(f.receiver),0);
});

test('cloud mode requires an explicit HTTPS origin and uses isolated secure browser sessions',options,async t=>{
  const f=await setup(t);
  const external='https://service.example.invalid';
  for(const opts of [{cloud:true},{external},{external:'http://service.example.invalid',cloud:true},
    {external:external+'/api',cloud:true},{external:external+'?leak=1',cloud:true}]){
    assert.throws(()=>new Mobile(f.gateway,f.room,opts));
  }
  const cloud=new Mobile(f.gateway,f.room,{external,cloud:true});
  t.after(()=>cloud.close());
  const {origin,port,mode}=await cloud.listen();
  assert.equal(origin,external);assert.equal(mode,'cloud');
  const headers={'Content-Type':'application/json','X-Crush':'1','X-Crush-Tab':nonce(),Origin:external,Host:new URL(external).host};
  const body=Buffer.from(JSON.stringify({code:cloud.issue('read')}));
  const blocked=await exchange(port,'/pair',body,{...headers,Host:'proxy.local','X-Forwarded-Host':headers.Host});
  assert.equal(blocked.status,403);
  const result=await exchange(port,'/pair',body,headers);
  assert.equal(result.status,200);
  assert.equal(JSON.parse(result.data).data.mode,'cloud');
  assert.match(result.headers['set-cookie'][0],/; Secure$/);
  assert.equal(turns(f.receiver),0);
});
