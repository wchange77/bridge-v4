'use strict';
// Only the throwaway desktop created by packaged-history.sh may receive events.
const assert=require('node:assert/strict');
const {spawn}=require('node:child_process');
const {setTimeout:delay}=require('node:timers/promises');
const path=require('node:path');
const fs=require('node:fs');
const {fleet,bind,route,manual,until,write}=require('./tests/cross-device/vessel-fixture.cjs');
const {answer,focus,x}=require('./packaged-vessel.cjs').dialog;
const {Station,codeOf}=require('/bundle/services/control/station.cjs');
const {LocalPort}=require('/bundle/services/vessel/port.cjs');

function watchEvents(after){
  const process=spawn('/usr/bin/stdbuf',['-oL','xev','-name','Crush Input Fixture','-geometry',
    '360x320+90+140','-event','keyboard','-event','mouse'],{stdio:['ignore','pipe','ignore']});
  after.push(()=>process.kill());
  let log='';
  process.stdout.on('data',data=>{log=(log+data).slice(-12000);});
  return {
    async start(){
      const id=await until(()=>x('xdotool','search','--onlyvisible','--name','Crush Input Fixture'),'xev window');
      x('xdotool','windowraise',id);
      focus(id);
    },
    async seen(...labels){
      await until(()=>labels.every(name=>log.includes(name+' event')),'X11 '+labels.join(' '),3200);
    },
    count(label){return log.split(label+' event').length-1;},
  };
}

module.exports=async({page,changePlugin,observations})=>{
  assert.equal(__filename,'/qa/packaged-control.cjs');
  assert.equal(process.env.CRUSH_ISOLATED_VESSEL,'1');
  assert.equal(process.env.HOME,'/home/test');
  assert.match(process.env.DISPLAY,/^:\d+$/);
  fs.writeFileSync('/results/display',process.env.DISPLAY,{flag:'wx'});
  let phase='start';
  const after=[];
  await require('./packaged-control-title.cjs')(page);
  const view=page.getByTestId('bridge-control');
  const button=name=>view.getByRole('button',{name,exact:true});
  const status=async text=>view.getByText(text,{exact:true}).waitFor({timeout:6500});
  const gateway=async()=>{
    await page.evaluate(()=>{location.hash='#/settings?tab=shared-tasks';});
    await page.getByTestId('bridge-shares').getByRole('button',{name:'远程控制'}).click({timeout:14000});
  };
  try{
    const f=await fleet({after:fn=>after.push(fn)});
    const policyfile=path.join(f.directory,'vessel-control.json');
    let generation=0;
    const allow=(...sources)=>write(policyfile,{schema:'crush.control-policy/1',generation:++generation,
      routes:sources.map(source=>({member:'alice',route:{...route,source}}))});
    const starts=()=>observations().filter(r=>r.key==='turn/start'||r.key==='thread/start').length;
    const count=starts();
    const local=new Station();
    const port=new LocalPort('control',(_,input,current)=>local.call(input,current),codeOf);
    const remote=device=>{
      const s=new Station({connect:()=>async body=>{
        const {code,body:result}=await manual(f.port,f.credentials[device],body,{},'','control');
        if(code!==200)throw Error('fixture service '+code+' on '+body.op+' '+body.action?.op+' at '+phase);
        return result;
      }});
      after.push(()=>s.close());
      return body=>s.call(body);
    };
    allow('screen','terminal','files');
    bind({home:'/home/test'},f.endpoint,f.credentials[route.to]);
    await port.listen();
    after.push(()=>port.close(),()=>local.close());
    const viewer=remote(route.from);
    await page.setViewportSize({width:1060,height:790});
    await gateway();
    await status('提供连接');
    await page.screenshot({path:'/results/control.png'});
    await answer(page,button('提供连接'),false);
    await status('已取消，未批准本次操作。');
    assert((await viewer({op:'list'})).routes.every(row=>!row.offer));
    const host=async (source,previous,{background=false,files=false}={})=>{
      if(previous)await answer(page,button('重新配对'),true);
      else{
        await view.getByRole('button',{name:source==='terminal'?/终端.*本机提供/:/整屏.*本机提供/}).click({timeout:5000});
        if(files)await view.getByRole('checkbox',{name:/逐份确认/}).check();
        if(background)await view.getByRole('checkbox',{name:/隐藏后保持/}).check();
        await answer(page,button('提供连接'),true);
      }
      await status('等待另一台设备加入');
      const row=(await viewer({op:'list'})).routes.find(r=>r.route.source===source);
      const v=await viewer({op:'begin',grant:row.grant,offer:row.offer.link,files});
      if(previous){
        assert.equal(row.offer.target,previous.target);
        assert.notEqual(v.code,previous.code);
      }
      const code=view.getByTestId('control-code');
      await code.waitFor({timeout:5000});
      assert.equal(await code.innerText(),v.code);
      await viewer({op:'confirm',id:v.id,code:v.code});
      await answer(page,button('核对短码'),true);
      const tick=(data={})=>viewer({op:'tick',id:v.id,...data});
      let sample;
      const read=async(accept=()=>true)=>{
        const before=sample?.proof;
        return until(async()=>{
          const next=await tick();
          if(next.sample)sample=next.sample;
          return sample&&sample.proof!==before&&next.writable&&accept(sample.frame,next)&&sample;
        },phase+' new '+source+' sample',5500);
      };
      const first=await read();
      assert.equal(first.frame.kind,source);
      const arm=async()=>{
        await read();
        await tick({shown:sample.proof,action:'arm'});
        await read((_frame,s)=>s.armed);
      };
      const send=async events=>{
        await read((_frame,s)=>s.armed);
        await tick({shown:sample.proof,events});
      };
      const file=value=>viewer({op:'file',id:v.id,file:value});
      return {arm,send,read,tick,first,file,code:v.code,target:row.offer.target,stop:()=>viewer({op:'stop',id:v.id})};
    };
    const term=await host('terminal');
    await term.arm();
    await term.send([{kind:'write',text:"printf 'CRUSH_RESULT_%d\\n' $((40+2))\r"}]);
    await term.read(frame=>frame.text.includes('CRUSH_RESULT_42'));
    assert(fs.statSync('/home/test/Crush Public/demo').isDirectory());
    await page.screenshot({path:'/results/terminal-host.png'});
    await term.send([{kind:'write',text:"RET=$((100+23)); printf 'LINK_%d\\n' $RET\r"}]);
    await term.read(frame=>frame.text.includes('LINK_123'));
    await f.stop();
    await status('连接已断开');
    await assert.rejects(term.tick());
    await f.start();
    const resumed=await host('terminal',term);
    assert(resumed.first.frame.text.includes('CRUSH_RESULT_42'));
    assert.equal((await resumed.tick()).armed,false);
    await resumed.arm();
    await resumed.send([{kind:'write',text:"printf 'RESUMED_%d\\n' $RET\r"}]);
    await resumed.read(frame=>frame.text.includes('RESUMED_123'));
    await button('结束连接').click();
    await resumed.stop();
    await status('提供连接');
    console.log('qa-control native cancellation, two approvals, matching code and original PTY resume');
    phase='screen pairing';
    const screen=await host('screen',null,{files:true});
    assert(screen.first.frame.width>600);
    assert(Buffer.from(screen.first.frame.jpeg,'base64').length>2048);
    await view.getByRole('combobox',{name:'画质'}).selectOption('economy');
    const smaller=await screen.read(frame=>frame.quality==='economy');
    assert(smaller.frame.width<screen.first.frame.width);
    const events=watchEvents(after);
    await events.start();
    phase='screen arm';
    await screen.arm();
    await screen.send([{kind:'move',x:.15,y:.24},{kind:'key',code:'ShiftLeft',down:true},
      {kind:'button',x:.15,y:.24,down:true,button:0}]);
    await events.seen('KeyPress','ButtonPress');
    // Keep polling but never acknowledge a new presentation.
    phase='freeze';
    const end=Date.now()+1600;
    while(Date.now()<end){await screen.tick();await delay(45);}
    await events.seen('KeyRelease','ButtonRelease');
    assert.equal((await screen.tick()).armed,false);
    assert.equal(events.count('ButtonPress'),1);
    await page.screenshot({path:'/results/screen-host.png'});
    phase='file';
    const data=Buffer.alloc(262144,98);
    const saved='/home/test/Crush Public/demo/public.bin';
    await screen.file({op:'offer',name:'public.bin',data:data.toString('base64')});
    const readUntil=async predicate=>until(async()=>{
      await screen.tick();
      return predicate();
    },'file state',8500);
    await readUntil(()=>button('核对并接收').isVisible());
    await answer(page,button('核对并接收'),false);
    assert(!fs.existsSync(saved));
    await screen.tick();
    await answer(page,button('核对并接收'),true);
    await readUntil(()=>button('核对并保存').isVisible());
    assert(!fs.existsSync(saved));
    await answer(page,button('核对并保存'),true);
    await readUntil(()=>fs.existsSync(saved)&&fs.statSync(saved).size===data.length);
    assert(fs.readFileSync(saved).equals(data));
    assert.equal(fs.statSync(saved).mode&0o077,0);
    console.log('qa-control native file refusal, acceptance, 256 KiB integrity and explicit save');
    phase='revoke';
    allow();
    await status('连接已断开');
    await assert.rejects(screen.tick());
    await status('没有当前方向的访问权限，请核对项目和设备授权。');
    assert.equal(await button('重新配对').count(),0);
    await button('结束连接').click();
    await status('尚无已授权方向。请先在舰艇分别授权终端或整屏。');
    assert.equal(starts(),count);
    console.log('qa-control Xvfb capture, quality, native down/up, frozen screen and revoke');
    phase='background';
    allow('terminal');
    await button('刷新').click();
    await status('提供连接');
    const hidden=await host('terminal',null,{background:true});
    await button('共享任务').click();
    await view.waitFor({state:'detached',timeout:4000});
    const untilAfter=Date.now()+2770;
    while(Date.now()<untilAfter){await hidden.tick();await delay(85);}
    phase='background arm';
    await hidden.arm();
    phase='background input';
    await hidden.send([{kind:'write',text:"printf 'BACKGROUND_%d\\n' $((6*7))\r"}]);
    phase='background echo';
    await hidden.read(frame=>frame.text.includes('BACKGROUND_42'));
    const overlays=x('xdotool','search','--onlyvisible','--name','.*').split('\n').map(id=>{
      const row=x('xdotool','getwindowgeometry','--shell',id);
      return {id,w:Number(/^WIDTH=(\d+)/m.exec(row)?.[1]),h:Number(/^HEIGHT=(\d+)/m.exec(row)?.[1]),
        y:Number(/^Y=(\d+)/m.exec(row)?.[1])};
    }).filter(w=>w.h===36&&w.w>=130&&w.w<=680&&w.y===12);
    assert.equal(overlays.length,1);
    const overlay=overlays[0];
    x('xdotool','mousemove','--window',overlay.id,String(overlay.w-25),'18');
    await delay(120);
    x('xdotool','click','1');
    await until(()=>!x('xdotool','search','--onlyvisible','--name','.*').split('\n').includes(overlay.id),
      'host stop overlay',4000);
    await until(async()=>!(await viewer({op:'list'})).routes.some(r=>r.busy),'host stop receipt');
    await assert.rejects(hidden.tick());
    await page.getByTestId('bridge-shares').getByRole('button',{name:'远程控制'}).click({timeout:6000});
    await status('提供连接');
    console.log('qa-control opt-in background host, on-screen stop and invalidated link');
    phase='login lock';
    const watched=await host('terminal',null,{background:true});
    await watched.arm();
    fs.writeFileSync('/results/lock','locked',{flag:'wx'});
    await status('远程控制已结束。需要再次连接时请刷新方向。');
    await until(async()=>!(await viewer({op:'list'})).routes.some(r=>r.busy),'lock ends active share',3000);
    await assert.rejects(watched.tick());
    assert.equal(await button('重新配对').count(),0);
    fs.unlinkSync('/results/lock');
    await button('刷新').click();
    await status('提供连接');
    console.log('qa-control simulated logind lock terminated active background terminal without resume');
    async function exerciseViewer(source){
      write(policyfile,{schema:'crush.control-policy/1',generation:++generation,routes:[
        {member:'alice',route:{...route,from:route.to,to:route.from,source}}]});
      phase='viewer '+source;
      const origin=remote(route.from);
      const [row]=(await origin({op:'list'})).routes;
      const h=await origin({op:'begin',grant:row.grant,offer:null,files:false});
      const tick=async data=>origin({op:'tick',id:h.id,...data});
      await button('刷新').click();
      await status('等待配对');
      await answer(page,button('申请连接'),true);
      const state=await until(async()=>{const r=await tick();return r.code&&r;},'matching short code',4500);
      assert.equal(await view.getByTestId('control-code').innerText({timeout:4000}),state.code);
      await origin({op:'confirm',id:h.id,code:state.code});
      await answer(page,button('核对短码'),true);
      const frame=source==='terminal'?{kind:source,cols:100,rows:30,text:'Isolated terminal\r\nready $ ',offset:0}:
        await page.evaluate(()=>{
          const el=document.createElement('canvas');
          el.width=640;el.height=360;
          const pen=el.getContext('2d');
          pen.fillStyle='#316592';pen.fillRect(0,0,640,360);
          pen.fillStyle='white';pen.font='22px sans-serif';pen.fillText('Isolated viewer',55,60);
          return {kind:'screen',width:640,height:360,display:1,quality:'balanced',
            jpeg:el.toDataURL('image/jpeg',.8).split(',')[1]};
        });
      let running=true,deliver=true,armed=false,loopError,released=false;
      const received=[];
      const loop=(async()=>{
        let writable=false;
        while(running){
          const r=await tick(deliver&&writable?{frame,captured:Date.now()}:{});
          received.push(...r.events);
          writable=r.writable;
          if(r.release)released=true;
          armed=r.armed;
          await delay(85);
        }
      })().catch(error=>{loopError=error;});
      try{
        const area=view.getByTestId('control-'+source);
        const pressed=button('启用输入');
        await pressed.click({timeout:7800});
        await status('已启用输入');
        await until(()=>armed,'viewer is armed');
        if(source==='terminal'){
          await area.press('a');await area.press('Enter');
          await until(()=>received.length>=2,'remote terminal input',3500);
          assert.equal(received.map(e=>e.text).join(''),'a\r');
          await area.press('Escape');
          await until(()=>released&&!armed,'escape releases input',3500);
        }else{
          assert(await area.evaluate(el=>el.width===640&&el.getContext('2d').getImageData(20,20,1,1).data[2]>120));
          const timings=[];
          const start=performance.now();
          const counts=kind=>received.filter(e=>e.kind===kind).length;
          const progress=()=>({ms:Math.round(performance.now()-start),buttons:counts('button'),keys:counts('key'),armed,released});
          try{
            for(let index=0;index<6;index++){
              await area.click({position:{x:50+index,y:70}});
              await area.press('k');
              timings.push(progress());
            }
            await until(()=>counts('key')>=12,'remote keyboard',3200);
          }finally{
            // Counts and elapsed time only. Never log keys, frame data or confirmation codes.
            console.log('qa-control batches',JSON.stringify(timings.concat(progress())));
          }
          for(const name of ['button','key']){
            assert.deepEqual(received.filter(e=>e.kind===name).map(e=>e.down),Array.from({length:12},(_,i)=>i%2===0),name);
          }
          deliver=false;
          await until(()=>released&&!armed,'viewer freeze',3300);
          await status('画面未更新，输入已暂停');
          await area.press('x');
          deliver=true;
          await until(()=>pressed.isEnabled(),'new picture but no automatic re-arm',3700);
          assert(!armed);
          assert(!received.some(e=>e.code==='KeyX'));
        }
        await page.screenshot({path:'/results/'+source+'-viewer.png'});
      }finally{
        running=false;
        await loop;
      }
      if(loopError)throw loopError;
      await button('结束连接').click();
      await origin({op:'stop',id:h.id});
      await status('等待主机');
    }
    await exerciseViewer('terminal');
    await exerciseViewer('screen');
    assert.equal(starts(),count);
    console.log('qa-control real renderer terminal, JPEG, paused input, key and pointer');
    const marker='/home/test/Crush Public/demo/.crush-private';
    fs.writeFileSync(marker,'',{flag:'wx'});
    allow('terminal');
    await button('刷新').click();
    await status('提供连接');
    await button('提供连接').click();
    await status('私有用户、私有项目和受保护目录不能参与远控。');
    assert((await viewer({op:'list'})).routes.every(r=>!r.busy));
    fs.unlinkSync(marker);
    await changePlugin('bridge-vessel','disable');
    await button('刷新').click();
    await status('请启用舰艇插件，并在公开系统用户下启动远控服务。');
    console.log('CRUSH_QA_OK control isolated PTY, Xvfb frame, native keys/buttons, frozen proof, revoke and plugin disable');
  }catch(error){
    console.error('qa-control',((await view.innerText({timeout:900}).catch(()=>''))||'no panel')
      .replace(/[A-F0-9]{10,}/g,'[redacted]').replace(/\s+/g,' ').slice(0,300));
    await page.screenshot({path:'/results/control-failure.png'}).catch(()=>{});
    throw error;
  }finally{
    for(const close of after.reverse())await Promise.resolve().then(close).catch(()=>{});
  }
};
module.exports.watchEvents=watchEvents;
