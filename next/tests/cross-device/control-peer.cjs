'use strict';
// Only a two-message echo process and a software framebuffer. No OS input,
// display, clipboard, shell, accounts or user profile are opened by the probe.
const assert=require('node:assert/strict');
const {setTimeout:delay}=require('node:timers/promises');
const {stripVTControlCharacters:strip}=require('node:util');
const {createInterface}=require('node:readline');
const {basename}=require('node:path');
const {randomBytes}=require('node:crypto');
assert.equal(process.cwd(),__dirname);
assert.equal(process.env.HOME,__dirname);
assert.match(basename(__dirname),/^crush-qa-/);
assert.equal(process.env.DISPLAY,undefined);

if(process.argv[2]==='--echo'){
  let count=0;
  const marker=randomBytes(5).toString('hex');
  const io=createInterface({input:process.stdin,terminal:false});
  io.on('line',line=>{
    if(line==='CLOSE'){io.close();process.exit(0);}
    if(line!=='NEXT'||count>=2)process.exit(12);
    process.stdout.write('QA_REPLY_'+marker+'_'+(++count)+'\n');
  });
  process.stdout.write('QA_READY_'+marker+'\n');
}else{
  main().catch(()=>{process.exitCode=1;});
}

async function main(){
  const send=data=>process.stdout.write('MATRIX '+JSON.stringify(data)+'\n');
  const device=process.argv[2];
  assert.match(device,/^station-[a-d]$/);
  const {Station}=require('./bundle/services/control/station.cjs');
  const {jpegjs}=require('./surface/codec/lib/utilsBundle.js');
  const {spawn}=require('./surface/pty/lib/index.js');
  const {releaseWindowsPtyOnExit,killWindowsPty,releaseWindowsPtyOnDispose}=await import('./surface/pty/factory.mjs');
  const station=new Station();
  const note=Buffer.alloc(32768,43).toString('base64');
  const fileName='public-example.bin';
  let session,row,proof,prior,host,kind,surface,painted;
  let stage=0;

  async function wait(predicate){
    const end=performance.now()+4500;
    while(!predicate()){
      if(performance.now()>end)throw Error('echo timeout');
      await delay(14);
    }
  }
  async function terminal(){
    const pty=spawn(process.execPath,[__filename,'--echo'],{name:'xterm-256color',cols:100,rows:30,
      env:{...process.env},cwd:__dirname,useConpty:true,useConptyDll:false});
    const win=process.platform==='win32';
    if(win)releaseWindowsPtyOnExit(pty);
    function stop(){
      if(win){
        try{killWindowsPty(pty);}finally{releaseWindowsPtyOnDispose(pty);}
      }else pty.kill();
    }
    let output='',ended=false;
    pty.onData(data=>{output=(output+data).slice(-2048);});
    pty.onExit(()=>{ended=true;});
    const marker=()=>strip(output).match(/QA_READY_([0-9a-f]{10})/)?.[1];
    const pid=pty.pid;
    const result={
      count:0,held:false,
      same:()=>pid>0&&pid===pty.pid&&!ended&&!!marker(),
      read:()=>({kind:'terminal',cols:100,rows:30,text:strip(output),offset:0}),
      async write(input){
        assert.deepEqual(input,[{kind:'write',text:'NEXT\r'}]);
        assert(result.same());
        pty.write('NEXT\r');
        const expected='QA_REPLY_'+marker()+'_'+(++result.count);
        await wait(()=>strip(output).includes(expected));
        assert.equal(strip(output).split(expected).length,2);
      },
      release(){},
      async close(){
        if(ended)return;
        pty.write('CLOSE\r');
        try{await wait(()=>ended);}finally{if(!ended)stop();}
      },
    };
    try{await wait(result.same);}catch(error){stop();throw error;}
    return result;
  }

  function framebuffer(){
    const width=320,height=180;
    return {
      count:0,held:false,releases:0,
      read(){
        const bytes=Buffer.alloc(width*height*4);
        for(let i=0;i<width*height;i++){
          const mark=i%width>=64&&i%width<96&&i>=width*96&&i<width*128;
          bytes[i*4]=32+this.count*70;
          bytes[i*4+1]=this.held&&mark?224:40;
          bytes[i*4+2]=100;bytes[i*4+3]=255;
        }
        return {kind:'screen',display:1,quality:'balanced',width,height,
          jpeg:jpegjs.encode({data:bytes,width,height},72).data.toString('base64')};
      },
      write(input){
        assert.deepEqual(input,events('screen'));
        assert(!this.held);
        this.held=true;this.count++;
      },
      release(){
        if(this.held)this.releases++;
        this.held=false;
      },
      close(){this.release();},
    };
  }
  function events(type){
    return type==='terminal'?[{kind:'write',text:'NEXT\r'}]:[
      {kind:'move',x:.25,y:.6},{kind:'key',code:'ShiftLeft',down:true},
      {kind:'button',x:.25,y:.6,button:0,down:true}];
  }
  function inspect(sample){
    const frame=sample.frame;
    assert.equal(frame.kind,kind);
    if(kind==='terminal'){
      const marker=frame.text.match(/QA_READY_([0-9a-f]{10})/)?.[1];
      assert(marker);
      if(painted)assert.equal(marker,painted);
      painted=marker;
      if(stage)assert(frame.text.includes('QA_REPLY_'+marker+'_'+stage));
    }else{
      const decoded=jpegjs.decode(Buffer.from(frame.jpeg,'base64'),{maxMemoryUsageInMB:16,maxResolutionInMP:1});
      assert.deepEqual([decoded.width,decoded.height],[320,180]);
      const pixel=(108*320+80)*4;
      assert(Math.abs(decoded.data[pixel]-(32+stage*70))<8);
      if(session.armed&&stage&&afterInput)assert(decoded.data[pixel+1]>200);
    }
    proof=sample.proof;
  }
  let afterInput=false;
  async function tick(data={}){
    session=await station.call({op:'tick',id:session.id,...data});
    if(host&&session.release)surface.release();
    return session;
  }
  async function begin(peer,asHost,source,resume){
    assert(['terminal','screen'].includes(source));
    if(!resume){
      assert(!surface&&!session);
      host=asHost;kind=source;stage=0;painted=null;
      if(host)surface=source==='terminal'?await terminal():framebuffer();
    }else{
      assert.equal(kind,source);assert.equal(host,asHost);
      assert(stage===1&&prior?.target);
    }
    afterInput=false;
    const list=await station.call({op:'list'});
    assert.equal(list.mode,'relay');
    row=list.routes.find(entry=>entry.route.source===kind);
    assert.equal(row.side,host?'host':'viewer');
    assert.equal(row.route.from,host?peer:device);
    assert.equal(row.route.to,host?device:peer);
    assert.equal(row.files,kind==='screen');
    session=await station.call({op:'begin',grant:row.grant,offer:host?null:row.offer.link,
      target:resume?prior.target:undefined,files:row.files});
    assert(!session.active&&!session.armed&&!session.confirmed&&!session.direct);
    if(resume){
      assert.equal(session.target,prior.target);
      assert.notEqual(session.id,prior.id);
      if(host&&kind==='terminal')assert(surface.same());
    }
    return {target:session.target,code:session.code};
  }
  async function action({command,peer,id}){
    assert.match(peer,/^station-[a-d]$/);
    assert.notEqual(peer,device);
    switch(command){
      case 'offer':case 'join':return begin(peer,command==='offer',id.source,id.resume);
      case 'code':{
        await tick();
        assert.match(session.code,/^[A-F0-9]{10}$/);
        if(prior)assert.notEqual(session.code,prior.code);
        return {code:session.code};
      }
      case 'confirm':{
        assert.equal(id,session.code);
        session=await station.call({op:'confirm',id:session.id,code:session.code});
        assert.equal(session.active,host);
        return {active:session.active};
      }
      case 'ready':{
        await tick();
        assert(session.active&&!session.armed&&!session.sample);
        if(prior){
          assert.notEqual(prior.code,session.code);
          await tick({shown:prior.proof,action:'arm'});
          assert(!session.armed&&!session.arming);
        }
        return {ready:true};
      }
      case 'picture':{
        if(!session.writable)await tick();
        assert(session.writable);
        const captured=Date.now();
        await tick({frame:surface.read(),captured});
        assert.equal(session.events.length,0);
        return {count:surface.count};
      }
      case 'show':{
        await tick();
        assert(session.sample);
        inspect(session.sample);
        return {armed:session.armed,stage};
      }
      case 'arm':{
        assert(!session.armed&&proof);
        await tick({action:'arm',shown:proof});
        assert(session.arming);
        return {arming:true};
      }
      case 'enable':{
        await tick();assert(session.armed);
        return {armed:session.armed};
      }
      case 'input':{
        assert(session.armed&&session.writable&&proof);
        await tick({shown:proof,events:events(kind)});
        stage++;afterInput=true;
        return {stage};
      }
      case 'consume':{
        await tick();
        assert(session.armed&&session.until>Date.now());
        await surface.write(session.events);stage++;
        assert.equal(surface.count,stage);
        return {count:stage};
      }
      case 'offer-file':{
        assert(!host&&session.files);
        session=await station.call({op:'file',id:session.id,file:{op:'offer',name:fileName,data:note}});
        await tick();return {offered:session.transfer.state==='offered'};
      }
      case 'accept-file':{
        await tick();
        const item=session.transfer;
        assert.equal(item.name,fileName);
        assert.equal(item.state,'incoming');
        assert.equal(item.offset,0);
        session=await station.call({op:'file',id:session.id,file:{op:'accept',id:item.id}});
        await tick();
        return {allowed:session.transfer.state==='receiving'};
      }
      case 'drain':{
        await tick();
        assert(!session.armed&&!session.events.length&&!surface.held);
        return {discarded:surface.count===1};
      }
      case 'pump':{
        if(!session.writable)await tick();
        await tick();return {state:session.transfer?.state};
      }
      case 'collect':{
        assert.equal(session.transfer.state,'received');
        session=await station.call({op:'file',id:session.id,file:{op:'collect',id:session.transfer.id}});
        assert.equal(session.file.data===note,true);
        return {size:session.file.size};
      }
      case 'freeze':{
        assert(host&&surface.held);
        const end=performance.now()+1260;
        let polls=0;
        while(performance.now()<end){await delay(90);await tick();polls++;}
        assert(!surface.held&&!session.armed&&surface.releases===1);
        return {polls,releases:surface.releases};
      }
      case 'stale':{
        await tick({shown:proof,events:events(kind)});
        return {paused:!session.armed};
      }
      case 'offline':case 'revoked':{
        const revoke=command==='revoked';
        const before=stage;
        prior={id:session.id,code:session.code,target:session.target,proof};
        const data=host?{frame:surface.read(),captured:Date.now()}:
          {shown:proof,events:events(kind)};
        const expected=revoke?'denied':'connection';
        try{
          await tick(session.writable?data:{});
          throw Error('unexpected delivery');
        }catch(error){
          if(error.message!==expected)throw error;
        }
        if(host){
          surface.release();
          assert.equal(surface.count,before);
          assert(!surface.held);
          if(kind==='terminal')assert(surface.same());
        }
        await assert.rejects(tick(),e=>e.kind==='stale');
        if(revoke){
          assert.equal((await station.call({op:'list'})).routes.length,0);
          await assert.rejects(station.call({op:'begin',grant:row.grant,offer:host?null:row.offer.link,
            target:prior.target,files:row.files}),e=>e.kind==='denied');
          if(surface)await surface.close();
          surface=session=prior=proof=null;
        }
        return {blocked:true,count:before};
      }
      default:throw Error('invalid action');
    }
  }
  send({ok:true,os:process.platform,node:process.versions.node});
  const reader=createInterface({input:process.stdin,terminal:false});
  try{
    for await(const line of reader){
      const request=JSON.parse(line);
      if(request.command==='close')break;
      try{send({ok:true,...await action(request)});}
      catch(error){
        const source=error.stack?.match(/matrix-peer.cjs:(\d+):/)?.[1]||'0';
        const why=[error.kind,error.code,error.message].find(x=>/^(?:[a-z]{2,18}|echo timeout)$/.test(x||''));
        send({ok:false,reason:why||'test condition',source});
      }
    }
  }finally{
    reader.close();
    await station.close();
    if(surface)await surface.close();
    process.stdin.destroy();
  }
}
