'use strict';
const fs=require('node:fs');
const path=require('node:path');
const {once}=require('node:events');
const {createInterface}=require('node:readline');
const {fleet,bind,route,write,until,nonce}=require('./vessel-fixture.cjs');
const {Gateway}=require('/bundle/services/messages/gateway.cjs');
const {initRoom}=require('/bundle/services/messages/room.cjs');
const {runLink}=require('/bundle/plugins/vessel/bridge-vessel/node/vessel.cjs');

const {fixtureCodex}=require('./message-driver.cjs');

function runner(peer,mode='normal'){
  const p=peer.child(['/qa/tests/cross-device/message-worker.cjs',mode]);
  const events=[];
  p.stderr.resume();
  createInterface({input:p.stdout}).on('line',line=>events.push(JSON.parse(line)));
  async function step(){
    const start=events.length;
    p.stdin.write('tick\n');
    return until(()=>{
      if(p.exitCode!==null)throw Error('message worker exited');
      return events.slice(start).find(e=>e.event==='step');
    },'message step');
  }
  async function stop(signal){
    if(p.exitCode!==null||p.signalCode!==null)return;
    const done=once(p,'exit');
    if(signal)p.kill(signal);
    else p.stdin.end('stop\n');
    await done;
  }
  return {step,stop,events,p};
}
async function setup(t,{source='codex',mode='normal',send,skipWorker=false,desktop=false}={}){
  const r={...route,source};
  const f=await fleet(t,[r]);
  const old=process.env.HOME;
  if(desktop){
    if(old!=='/home/test')throw Error('isolated desktop required');
    bind({home:old},f.endpoint,f.credentials[route.from]);
  }else process.env.HOME=f.sender.home;
  t.after(()=>{process.env.HOME=old;});
  const room=initRoom('demo',r);
  fs.mkdirSync(f.receiver.state,{mode:0o700});
  const file='room-demo.json';
  fs.copyFileSync(path.join(desktop?path.join(old,'.crush-runtime'):f.sender.state,file),path.join(f.receiver.state,file),fs.constants.COPYFILE_EXCL);
  f.permissions.routes[0].stream=room.stream;
  write(f.policy,f.permissions);
  fs.writeFileSync(path.join(f.receiver.bin,'codex'),'#!'+process.execPath+'\n'+fixtureCodex());
  const raw=runLink();
  const post=send?payload=>send(payload,raw):raw;
  const server=async()=>{
    const g=new Gateway(room,post);
    t.after(()=>g.close());
    return g.start();
  };
  const gateway=await server();
  const grant=(via='mobile',role='send',user='operator',g=gateway)=>
    g.grant({via,role,actor:room.tag('actor',via,user)});
  const lease=grant();
  const call=(input,who=lease)=>gateway.call(who,input);
  const preview=(text='synthetic question',event=nonce(),who=lease,reply=true)=>call({op:'preview',text,event,reply},who);
  const confirm=({id,ticket},who=lease)=>call({op:'confirm',id,ticket},who);
  const worker=skipWorker?null:runner(f.receiver,mode);
  if(worker&&!(await worker.step()).ready)throw Error('missing message worker');
  return {...f,server,gateway,call,preview,confirm,worker,room,lease,grant,post};
}
module.exports={setup,runner,fixtureCodex};
