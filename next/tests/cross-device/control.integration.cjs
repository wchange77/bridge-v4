'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const {once}=require('node:events');
const path=require('node:path');
const net=require('node:net');
const fs=require('node:fs');
const {setTimeout:delay}=require('node:timers/promises');
const {createInterface}=require('node:readline');
const {route,manual,write,fleet,nonce,until}=require('./vessel-fixture.cjs');
const {Station}=require('/bundle/services/control/station.cjs');
const {Peer}=require('/bundle/services/control/peer.cjs');
const control=source=>({...route,source});
const terminal={kind:'terminal',text:'public terminal',offset:0,cols:80,rows:24};
const frame={kind:'screen',display:1,quality:'balanced',width:1600,height:900,
  jpeg:Buffer.from([255,216,255,42,255,217]).toString('base64')};
const click={kind:'button',x:.4,y:.7,down:true,button:0};
const writeEvent={kind:'write',text:'public\r'};
const opts={timeout:30000};

async function port(){
  const server=net.createServer();
  server.listen(0,'127.0.0.1');
  await once(server,'listening');
  const {port}=server.address();
  await new Promise(resolve=>server.close(resolve));
  return '127.0.0.1:'+port;
}
async function setup(t,allowed=['screen','terminal','files']){
  const f=await fleet(t);
  const filename=path.join(f.directory,'vessel-control.json');
  const policy={schema:'crush.control-policy/1',generation:1,
    routes:allowed.map(source=>({member:'alice',route:control(source)}))};
  const apply=()=>write(filename,policy);
  apply();
  const raw=(device,body,headers,query)=>manual(f.port,f.credentials[device]||'missing',body,headers,query,'control');
  const traffic=[];
  const link=device=>async body=>{
    const {code,body:result,reason}=await raw(device,body);
    assert.equal(code,200,device+' '+body.op+' '+(body.action?.op||'')+' '+code+' '+(reason||''));
    traffic.push(JSON.stringify([body,result]));
    return result;
  };
  const host=link(route.to),viewer=link(route.from);
  return {...f,host,viewer,filename,policy,apply,raw,traffic};
}
function station(t,send,address,now){
  const s=new Station({connect:()=>send,...address,now});
  t.after(()=>s.close());
  return input=>s.call(input);
}
async function start(host,viewer,source,files=false,target){
  const find=result=>result.routes.find(r=>r.route.source===source);
  const r=find(await host({op:'list'}));
  const h=await host({op:'begin',grant:r.grant,offer:null,target,files});
  assert.equal(h.active,false);
  const row=find(await viewer({op:'list'}));
  assert.equal(row.offer.target,h.target);
  const v=await viewer({op:'begin',grant:row.grant,offer:row.offer.link,files,target});
  assert.equal(v.active,false);
  const paired=await host({op:'tick',id:h.id});
  assert.match(v.code,/^[A-F0-9]{10}$/);
  assert.equal(paired.code,v.code);
  const half=await viewer({op:'confirm',id:v.id,code:v.code});
  assert.equal(half.active,false);
  const ready=await host({op:'confirm',id:h.id,code:paired.code});
  assert.equal(ready.active,true);
  assert.equal(ready.files,files);
  const hostTick=(data={})=>host({op:'tick',id:h.id,...data});
  const viewerTick=(data={})=>viewer({op:'tick',id:v.id,...data});
  const active=await viewerTick();
  assert.equal(active.active,true);
  return {host,viewer,h,v,hostTick,viewerTick,target:h.target,
    hFile:file=>host({op:'file',id:h.id,file}),vFile:file=>viewer({op:'file',id:v.id,file})};
}
async function pair(t,f,source='screen',files=false,{address,now,target}={}){
  const host=station(t,f.host,address?{listen:address}:null,now);
  const viewer=station(t,f.viewer,address?{dial:address}:null,now);
  return start(host,viewer,source,files,target);
}
async function tickReady(tick,accept=x=>x.writable){
  return until(async()=>{const state=await tick();return accept(state)&&state;},'peer readiness',4000);
}
async function picture(p,sample=frame,time=Date.now()){
  await tickReady(p.hostTick);
  await p.hostTick({frame:sample,captured:time});
  return (await tickReady(p.viewerTick,x=>x.sample)).sample;
}
async function arm(p,sample=frame,time=Date.now()){
  const first=await picture(p,sample,time);
  assert.deepEqual(first.frame,sample);
  await tickReady(p.viewerTick);
  await p.viewerTick({shown:first.proof,action:'arm'});
  await tickReady(p.hostTick,s=>s.armed);
  const second=await picture(p,sample,time);
  const ready=await tickReady(p.viewerTick,s=>s.armed&&s.writable);
  assert(ready.until>time);
  return second.proof;
}
async function input(p,shown,event){
  await p.viewerTick({shown,events:[event]});
  const result=await tickReady(p.hostTick,s=>s.events.length);
  assert.deepEqual(result.events,[event]);
  assert.equal((await p.hostTick()).events.length,0);
}

test('run permissions, a chat stream and a working link do not authorize a control route',opts,async t=>{
  const f=await setup(t);
  fs.unlinkSync(f.filename);
  assert.equal((await f.raw(route.from,{op:'list'})).code,403);
  write(f.filename,f.permissions);
  assert.equal((await f.raw(route.from,{op:'list'})).code,403);
  f.policy.routes[0].stream=nonce();f.apply();
  assert.equal((await f.raw(route.from,{op:'list'})).code,403);
  assert.equal((await f.request(route.from,{op:'list'})).code,200);
  delete f.policy.routes[0].stream;
  f.policy.routes[0].route.source='codex';f.apply();
  assert.equal((await f.raw(route.to,{op:'list'})).code,403);
});
test('reject invalid identities, browser origins and ambiguous commands',opts,async t=>{
  const f=await setup(t);
  const list={op:'list'};
  for(const headers of [{Origin:'https://localhost'},{Cookie:'x=y'},{'X-Bridge':'0'},{'Sec-Fetch-Site':'same-site'},
    {'Content-Type':'text/plain'},{'Content-Encoding':'identity'}]){
    assert.equal((await f.raw(route.to,list,headers)).code,403);
  }
  assert.equal((await f.raw(route.to,list,{},'?read')).code,403);
  assert.equal((await f.raw(route.to,{...list,source:'terminal'})).code,400);
  assert([401,403].includes((await f.raw('missing',list)).code));
  assert.deepEqual((await f.raw('other',list)).body.routes,[]);
  assert.equal((await f.raw(route.to,' '.repeat(500000))).code,400);
});
test('only named public projects and current bindings can be paired',opts,async t=>{
  const f=await setup(t);
  const list=async()=>assert.deepEqual((await f.viewer({op:'list'})).routes,[]);
  f.registry.grants.alice.demo='ro';write(f.members,f.registry);await list();
  f.registry.grants.alice.demo='handback';f.registry.projects.demo.public=false;
  write(f.members,f.registry);await list();
  f.registry.projects.demo.public=true;write(f.members,f.registry);
  assert.equal((await f.viewer({op:'list'})).routes.length,2);
  f.enroll(route.to,'alice','duplicate');
  const response=await f.raw(route.from,{op:'list'});
  assert(response.code===403||response.body?.routes.length===0);
});
test('host, viewer and document scope cannot be swapped at approval',opts,async t=>{
  const f=await setup(t,['terminal']);
  const row=(await f.host({op:'list'})).routes[0];
  assert(!row.files);
  assert.throws(()=>new Peer(f.host,row,{files:true}));
  const host=new Peer(f.host,row);
  const h=await host.start();
  t.after(()=>host.close());
  const viewerRow=(await f.viewer({op:'list'})).routes[0];
  assert.throws(()=>new Peer(f.viewer,viewerRow,{target:nonce()}));
  const viewer=new Peer(f.viewer,viewerRow,{target:h.target});
  const v=await viewer.start();
  t.after(()=>viewer.close());
  await host.exchange();
  await assert.rejects(()=>viewer.confirm('different'));
  await viewer.confirm(v.code);
  assert(!viewer.status.active);
  assert.equal(await host.exchange(),null);
  await assert.rejects(()=>host.confirm('different'));
  assert(!host.status.active);
});
for(const source of ['terminal','screen']){
  for(const direct of [false,true]){
    test(source+' requires an acknowledged sample before input over '+(direct?'direct':'relay'),opts,async t=>{
      const f=await setup(t);
      const p=await pair(t,f,source,false,{address:direct?await port():null});
      const shown=await arm(p,source==='terminal'?terminal:frame);
      await input(p,shown,source==='terminal'?writeEvent:click);
      const wire=f.traffic.join('\n');
      assert(!wire.includes('public terminal')&&!wire.includes(frame.jpeg)&&!wire.includes('button'));
      assert.equal(wire.includes('"body":'),!direct);
      await p.host({op:'stop',id:p.h.id});
      await assert.rejects(p.viewerTick);
    });
  }
}

for(const direct of [false,true]){
  for(const phase of ['exchange','idle interval']){
    test('before input, a screen times out during '+(phase==='exchange'?'an exchange':'an idle interval')+' over '+(direct?'direct':'relay'),opts,async t=>{
      const f=await setup(t,['screen']);
      let clock=Date.now(),transit=0,exchanges=0,closes=0;
      const now=()=>({wall:clock,mono:clock});
      // Advance only the disposable Station clock. The kernel still checks the
      // real grant, the matching short codes and each individual exchange.
      const viewer=async body=>{
        const reply=await f.viewer(body);
        if(body.action?.op==='close')closes++;
        if(body.action?.op==='exchange'){
          exchanges++;
          clock+=transit;
          transit=0;
        }
        return reply;
      };
      const p=await pair(t,{...f,viewer},'screen',false,{now,address:direct?await port():null});
      const first=await picture(p,frame,clock);
      const presented=await p.viewerTick({shown:first.proof});
      assert(presented.active&&!presented.armed&&!presented.arming&&!presented.files);
      const gap=ms=>{if(phase==='exchange')transit=ms;else clock+=ms;};
      const limit=phase==='exchange'?1200:2800;
      gap(limit-1);
      const live=await p.viewerTick();
      assert(live.active&&!live.armed&&!live.arming);
      assert.equal(closes,0);
      const before=exchanges;
      gap(limit);
      await assert.rejects(p.viewerTick(),{kind:'timeout'});
      assert.equal(exchanges,before+(phase==='exchange'?1:0));
      assert.equal(closes,1);
      // No implicit reconnection, replay or second close on a stale tick.
      await assert.rejects(p.viewerTick(),{kind:'stale'});
      assert.equal(exchanges,before+(phase==='exchange'?1:0));
      assert.equal(closes,1);
      await assert.rejects(p.hostTick());
    });
  }
  test('a slow authorization round trip ends an unarmed screen over '+(direct?'direct':'relay'),opts,async t=>{
    const f=await setup(t,['screen']);
    let stall=false,stalled=0,closed=0;
    const viewer=async body=>{
      const result=await f.viewer(body);
      if(body.action?.op==='close')closed++;
      if(stall&&body.action?.op==='exchange'){
        stalled++;
        await delay(1250);
      }
      return result;
    };
    const p=await pair(t,{...f,viewer},'screen',false,{address:direct?await port():null});
    const first=await picture(p);
    const shown=await p.viewerTick({shown:first.proof});
    assert(shown.active&&!shown.armed&&!shown.arming&&!shown.files);
    stall=true;
    const start=performance.now();
    await assert.rejects(p.viewerTick(),{kind:'timeout'});
    assert(performance.now()-start>=1200);
    await assert.rejects(p.viewerTick(),{kind:'stale'});
    assert.equal(stalled,1);
    assert.equal(closed,1);
    await assert.rejects(p.hostTick());
  });
}

test('a stalled image while network heartbeats continue releases the host and requires a new paint and arm',opts,async t=>{
  const f=await setup(t);
  let mono=0,wall=Date.now();
  const now=()=>({mono,wall});
  const p=await pair(t,f,'screen',false,{now});
  const shown=await arm(p,frame,wall);
  await input(p,shown,click);
  await tickReady(p.viewerTick);
  await p.viewerTick({shown,events:[click]});
  mono+=1200;wall+=1200;
  const frozen=await p.hostTick();
  assert(frozen.release&&!frozen.armed);
  assert.deepEqual(frozen.events,[]);
  const stopped=await p.viewerTick();
  assert(!stopped.armed);
  const unarmed=await picture(p,frame,wall);
  assert.notEqual(shown,unarmed.proof);
  await p.viewerTick({shown:unarmed.proof});
  assert(!(await p.hostTick()).armed);
  const next=await arm(p,frame,wall);
  assert.notEqual(next,shown);
  await input(p,next,click);
});
test('a blur releases held keys and delayed input cannot restore the viewer',opts,async t=>{
  const f=await setup(t);
  const p=await pair(t,f);
  const shown=await arm(p);
  await input(p,shown,{kind:'key',code:'ShiftLeft',down:true});
  await tickReady(p.viewerTick);
  assert(!(await p.viewerTick({action:'release'})).armed);
  const result=await tickReady(p.hostTick,a=>a.release);
  assert(!result.armed);
  const writable=await tickReady(p.viewerTick);
  assert(!writable.armed);
  const old=await p.viewerTick({shown,events:[click]});
  assert(!old.armed);
  assert(!(await p.hostTick()).events.length);
});
for(const change of ['policy','project','binding','access','private','restart']){
  test('refuse pending input, fresh reads and attachment after loss of '+change,opts,async t=>{
    const f=await setup(t);
    const p=await pair(t,f,'terminal');
    const shown=await arm(p,terminal);
    await p.viewerTick({shown,events:[writeEvent]});
    switch(change){
      case 'policy':f.apply();break;
      case 'project':f.registry.projects.demo.repo='changed';write(f.members,f.registry);break;
      case 'binding':f.enroll(route.from,'alice','duplicate');break;
      case 'access':f.registry.grants.alice.demo='ro';write(f.members,f.registry);break;
      case 'private':f.registry.projects.demo.public=false;write(f.members,f.registry);break;
      case 'restart':await f.stop();await f.start();break;
    }
    await assert.rejects(p.hostTick);
    await assert.rejects(p.viewerTick);
    await assert.rejects(()=>p.host({op:'confirm',id:p.h.id,code:p.v.code}));
    await assert.rejects(p.viewerTick);
    if(change==='policy'||change==='restart'){
      const r=(await f.viewer({op:'list'})).routes.find(r=>r.route.source==='terminal');
      assert.equal(r.offer,null);
      await assert.rejects(()=>p.viewer({op:'begin',grant:r.grant,offer:nonce(),files:false,target:p.target}));
    }
  });
}
test('reconnect with a fresh handshake, retaining only the original host terminal identity',opts,async t=>{
  const f=await setup(t);
  const p=await pair(t,f,'terminal');
  const shown=await arm(p,terminal);
  await p.viewer({op:'stop',id:p.v.id});
  await assert.rejects(p.hostTick);
  const r=await pair(t,f,'terminal',false,{target:p.target});
  assert.equal(p.target,r.target);
  assert.notEqual(p.v.code,r.v.code);
  assert.notEqual(p.h.id,r.h.id);
  assert(!(await r.viewerTick({shown,events:[writeEvent]})).armed);
  const next=await arm(r,terminal);
  assert.notEqual(next,shown);
  await input(r,next,writeEvent);
});
test('file transfer requires separate grant and bilateral consent, then approval of an exact file',opts,async t=>{
  const f=await setup(t);
  const p=await pair(t,f,'screen',true);
  const data=Buffer.alloc(256*1024,17).toString('base64');
  const offer={op:'offer',data,name:'公开测试.txt'};
  const {transfer}=await p.vFile(offer);
  assert.equal(transfer.state,'offered');
  await tickReady(p.viewerTick,x=>x.transfer&&!x.writable);
  const pending=await p.hostTick();
  assert.equal(pending.transfer.state,'incoming');
  assert(!JSON.stringify(pending).includes(data.substring(0,44)));
  const id=transfer.id;
  assert.equal(pending.transfer.id,id);
  assert.equal((await p.hFile({op:'accept',id})).transfer.state,'receiving');
  for(let i=0;i<50;i++){
    await p.viewerTick();
    const h=await p.hostTick();
    if(h.transfer?.state==='received')break;
  }
  const saved=await p.hFile({op:'collect',id});
  assert.equal(saved.file.data,data);
  assert.equal(saved.file.sha,transfer.sha);
  assert.equal(saved.file.name,offer.name);
  await p.hostTick();
  assert.equal((await p.viewerTick()).transfer,null);
  assert(!f.traffic.join('').includes('公开测试'));
});
test('file denial is independent of screen authority',opts,async t=>{
  const f=await setup(t,['screen']);
  const p=await pair(t,f);
  await assert.rejects(()=>p.vFile({op:'offer',name:'public.txt',data:'YQ=='}));
  await assert.rejects(p.hostTick);
});
test('terminal accepts no pointer input and a screen peer cannot submit terminal data',opts,async t=>{
  const f=await setup(t);
  for(const source of ['screen','terminal']){
    const p=await pair(t,f,source);
    const shown=await arm(p,source==='terminal'?terminal:frame);
    await assert.rejects(()=>p.viewerTick({shown,events:[source==='terminal'?click:writeEvent]}));
    await assert.rejects(p.hostTick);
  }
});
for(const fault of ['feedback','exchange']){
  test('a rejected '+fault+' waits for the same delayed close before returning',opts,async t=>{
    const f=await setup(t);
    const hold=Promise.withResolvers();
    let closing=0,broken=false,settled=false;
    const viewer=station(t,async body=>{
      if(body.action?.op==='close'){
        closing++;
        await hold.promise;
      }
      if(broken&&body.action?.op==='exchange')throw Error('connection');
      return f.viewer(body);
    });
    const p=await start(station(t,f.host),viewer,'screen');
    const shown=await arm(p);
    broken=fault==='exchange';
    const rejected=assert.rejects(()=>p.viewerTick(broken?{}:{shown,events:[writeEvent]}))
      .finally(()=>{settled=true;});
    try{
      await until(()=>closing,'closing the rejected control link');
      await new Promise(resolve=>setImmediate(resolve));
      assert.equal(settled,false,'control failure returned before the close was processed');
      await assert.rejects(p.viewerTick);
    }finally{
      hold.resolve();
      await rejected;
    }
    assert.equal(closing,1);
    await assert.rejects(p.hostTick);
  });
}
test('active media cannot be smuggled before the second approval',opts,async t=>{
  const f=await setup(t);
  const host=station(t,f.host);
  const grant=(await host({op:'list'})).routes[0].grant;
  const h=await host({op:'begin',grant,files:false,offer:null});
  await assert.rejects(()=>host({op:'tick',id:h.id,frame,captured:Date.now()}));
  assert(!f.traffic.join('').includes(frame.jpeg));
});
test('private permissions, symlinks, invalid allowlist shape and duplicate rules fail closed',opts,async t=>{
  const f=await setup(t);
  const denied=async()=>assert.equal((await f.raw(route.to,{op:'list'})).code,403);
  fs.chmodSync(f.filename,0o644);await denied();
  const alt=f.filename+'.test';
  fs.renameSync(f.filename,alt);
  fs.symlinkSync(alt,f.filename);await denied();
  f.policy.routes.push(f.policy.routes[0]);f.apply();await denied();
  f.policy.routes.pop();
  f.policy.generation=0;f.apply();await denied();
  f.policy.generation=2;f.policy.routes[0].unexpected=true;f.apply();await denied();
});
async function service(t,device){
  const child=device.child(['/bundle/control.cjs','serve','--public']);
  child.stderr.resume();
  t.after(async()=>{
    if(child.exitCode===null&&child.signalCode===null){
      const exit=once(child,'exit');child.kill('SIGTERM');await exit;
    }
  });
  const [line]=await once(createInterface({input:child.stdout}),'line');
  assert.equal(JSON.parse(line).event,'listening');
  const client=device.child(['-e',String.raw`
    const {controlCall}=require('/bundle/plugins/vessel/bridge-vessel/node/vessel.cjs');
    const input=require('node:readline').createInterface({input:process.stdin});
    input.on('line',async line=>{
      try{console.log(JSON.stringify({ok:await controlCall(JSON.parse(line),()=>true)}));}
      catch(e){console.log(JSON.stringify({error:e.message}));}
    });
  `]);
  const results=createInterface({input:client.stdout});
  return async input=>{
    const result=once(results,'line');
    client.stdin.write(JSON.stringify(input)+'\n');
    const [line]=await result;
    const response=JSON.parse(line);
    if(response.error)throw Error(response.error);
    return response.ok;
  };
}
test('two standalone services and the packaged local IPC deliver a real encrypted frame round trip',opts,async t=>{
  const f=await setup(t);
  const host=await service(t,f.receiver),viewer=await service(t,f.sender);
  const p=await start(host,viewer,'screen',false);
  const stamped={...frame,jpeg:Buffer.concat([Buffer.from([255,216,255]),Buffer.alloc(190000,70),
    Buffer.from([255,217])]).toString('base64')};
  const proof=await arm(p,stamped);
  await input(p,proof,click);
  const result=f.receiver.run("require('/bundle/plugins/vessel/bridge-vessel/node/vessel.cjs').gatewayCall('control',{},()=>true).catch(e=>console.log(e.message))");
  assert.equal(result.stdout.trim(),'denied');
  const stopped=await p.host({op:'stop',id:p.h.id});
  assert.equal(stopped.closed,true);
  await assert.rejects(p.viewerTick);
});

test('sustained high-entropy screen data crosses the vessel with outbound checks enabled',{timeout:45000},async t=>{
  const f=await setup(t);
  const p=await pair(t,f);
  const large={...frame,jpeg:Buffer.concat([Buffer.from([255,216,255]),Buffer.alloc(200000,73),
    Buffer.from([255,217])]).toString('base64')};
  for(let i=0;i<96;i++){
    const sample=await picture(p,large);
    assert.equal(sample.frame.jpeg===large.jpeg,true);
    f.traffic.length=0;
    await delay(22); // Faster than the desktop, within the unacknowledged proof window.
  }
});
