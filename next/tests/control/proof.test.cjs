'use strict';
const assert=require('node:assert/strict');
const {test}=require('node:test');
const {HostGate,ViewerGate,FRESH,events,sample}=require('../../services/control/guard.cjs');
const {nonce}=require('../../services/control/crypto.cjs');
const frame={kind:'terminal',text:'public',offset:0,cols:100,rows:30};
const write={kind:'write',text:'next\r'};
function setup(){
  const time={mono:3000,wall:9000};
  const clock=()=>({...time});
  const host=new HostGate('terminal',clock);
  const viewer=new ViewerGate('terminal',clock);
  function paint(age=0){return viewer.receive(host.publish(frame,time.wall-age)).proof;}
  function arm(age=0){
    const shown=paint(age);
    const feedback=viewer.feedback({action:'arm',shown});
    assert.deepEqual(host.receive(feedback),[]);
    assert(host.armed&&!viewer.armed);
    const ready=paint(age);
    assert(viewer.armed);
    return ready;
  }
  return {time,host,viewer,paint,arm};
}

test('a viewer cannot enable input before an authenticated armed frame',()=>{
  const {host,viewer,paint}=setup();
  const shown=paint();
  assert.throws(()=>viewer.feedback({shown,events:[write]}));
  assert.deepEqual(host.receive(viewer.feedback({shown,action:'arm'})),[]);
  assert.throws(()=>viewer.feedback({shown,action:'arm'}));
  assert.throws(()=>viewer.feedback({shown,events:[write]}));
  assert.equal(viewer.armed,false);
  const second=paint();
  assert.deepEqual(host.receive(viewer.feedback({shown:second,events:[write]})),[write]);
});
for(const [key,delta] of [['mono',FRESH],['wall',FRESH],['wall',-1],['mono',-1]]){
  test(key+' time jump '+delta+' revokes authorization on both sides',()=>{
    const {time,host,viewer,arm}=setup();
    const shown=arm();
    const held=viewer.feedback({shown,events:[write]});
    time[key]+=delta;
    assert.equal(host.armed,false);
    assert.equal(viewer.armed,false);
    assert.deepEqual(host.receive(held),[]);
    assert(host.release&&!host.release);
    assert.equal(host.until,0);
    assert.equal(viewer.until,0);
  });
}
test('repeating the last proof cannot keep a stalled image alive',()=>{
  const {time,host,viewer,arm}=setup();
  const shown=arm(500);
  const until=host.until;
  for(let i=0;i<6;i++){
    time.mono+=100;time.wall+=100;
    host.receive(viewer.feedback({shown}));
    assert.equal(host.until,until);
  }
  time.mono+=101;time.wall+=101;
  assert.deepEqual(host.receive(viewer.feedback({shown,events:[write]})),[]);
  assert(!host.armed&&host.release);
});
test('old proof, server reordering and duplicate frame ids cannot restore input',()=>{
  const {time,host,viewer,arm,paint}=setup();
  const old=arm();
  const delayed=viewer.feedback({shown:old,events:[write]});
  time.mono+=4;time.wall+=4;
  host.receive(viewer.feedback({shown:paint()}));
  assert.deepEqual(host.receive(delayed),[]);
  assert(!host.armed&&host.release);
  const packet=host.publish(frame,time.wall);
  viewer.receive(packet);
  assert.throws(()=>viewer.receive(packet));
  assert.equal(viewer.feedback({shown:old,events:[write]}),null);
  assert.deepEqual(host.receive(delayed),[]);
  assert(!viewer.armed&&!host.armed);
});
test('release invalidates old epoch even on a new armed link',()=>{
  const {host,viewer,arm,paint}=setup();
  const shown=arm();
  const previous=viewer.feedback({shown,events:[write]});
  viewer.pause();
  host.receive(viewer.feedback());
  assert(!host.armed&&host.release);
  paint();
  const current=arm();
  assert.deepEqual(host.receive(previous),[]);
  assert.deepEqual(host.receive(viewer.feedback({shown:current,events:[write]})),[write]);
});
test('after a pause, a late paint cannot keep invalidating newer frames',()=>{
  const {host,viewer,paint}=setup();
  const first=paint();
  // Confirmation can finish after the first sample was decoded. A queued
  // pause retires that sample while the renderer is still presenting it.
  viewer.pause();
  assert.equal(viewer.feedback(),null);
  const next=paint();
  for(const feedback of [{action:'hold'},{action:'arm'},{action:'hold',events:[write]}]){
    assert.equal(viewer.feedback({shown:first,...feedback}),null);
    assert(!viewer.arming&&!viewer.armed&&!host.armed);
  }
  assert.equal(viewer.feedback({shown:next}),null);
  assert(!viewer.armed&&!host.armed);
  const request=viewer.feedback({shown:next,action:'arm'});
  assert.equal(request?.action,'arm');
  assert.deepEqual(host.receive(request),[]);
  assert(!viewer.armed&&host.armed);
  assert.deepEqual(host.receive(viewer.feedback({shown:paint(),events:[write]})),[write]);
});
test('while armed, an unknown proof still causes an immediate release',()=>{
  const {viewer,host,arm,paint}=setup();
  arm();
  const pending=paint();
  const release=viewer.feedback({shown:nonce(),events:[write]});
  assert.equal(release.action,'release');
  assert.deepEqual(host.receive(release),[]);
  assert(!viewer.armed&&!host.armed&&host.release);
  assert.equal(viewer.feedback({shown:pending,action:'arm'}),null);
});
test('unpresented frames stay bounded even when the renderer is overwhelmed',()=>{
  const {host,viewer,time,paint}=setup();
  for(let i=0;i<64;i++)paint();
  assert.throws(()=>paint(),e=>e.kind==='overflow');
  assert.throws(()=>host.publish(frame,time.wall+1));
  assert.throws(()=>host.publish(frame,time.wall-FRESH));
  assert(!viewer.armed&&!host.armed);
});
test('strict frame types and input limits protect both PTY and screen adapters',()=>{
  for(const bad of [{cols:19},{rows:0},{text:'\uDC00'},{text:'a'.repeat(32769)},{offset:-1},{cmd:'noop'}]){
    assert.throws(()=>sample('terminal',{...frame,...bad}));
  }
  const image={kind:'screen',display:1,quality:'detail',width:1280,height:720,jpeg:'/9j/AN//2Q=='};
  sample('screen',image);
  for(const bad of [{width:4097},{height:0},{display:0},{width:4096,height:4096},
    {jpeg:'AA=='},{jpeg:'/9j/AABB'},{jpeg:image.jpeg+'\n'},{quality:'auto'}]){
    assert.throws(()=>sample('screen',{...image,...bad}));
  }
  for(const event of [write,{kind:'move',x:NaN,y:.3},{kind:'move',x:1.2,y:.3},
    {kind:'button',x:.2,y:1,button:9,down:true},{kind:'key',code:'unknown',down:true},
    {kind:'key',code:'KeyA',down:true,path:'x'},{kind:'scroll',dx:2001,dy:1}]){
    assert.throws(()=>events('screen',[event]));
  }
  for(const bad of [Array(65).fill(write),Array(4).fill({...write,text:'x'.repeat(2048)}),
    [{kind:'write',text:'\uD800'}],[{kind:'key',code:'Enter',down:true}]]){
    assert.throws(()=>events('terminal',bad));
  }
  assert.throws(()=>new HostGate('screen').receive({epoch:nonce(),proof:nonce(),action:'arm',events:[write]}));
});
