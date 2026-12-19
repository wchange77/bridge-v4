'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const {randomBytes}=require('node:crypto');
const {once}=require('node:events');
const net=require('node:net');
const {setTimeout:delay}=require('node:timers/promises');
const {exchangeKeys,Cipher,routes,nonce}=require('../../services/control/crypto.cjs');
const {Direct,endpoint}=require('../../services/control/direct.cjs');
const {options}=require('../../services/control/cli.cjs');

const grant='a'.repeat(64);
const route={from:'alpha',to:'bravo',project:'demo',repo:'demo',source:'screen'};
const row={grant,route,side:'host',busy:false,files:true,offer:null};
const message={data:{ok:true},transfer:null,version:1};
const privateAddress='127.0.0.1';
async function server(port=0){
  const listener=net.createServer(socket=>socket.destroy());
  listener.listen(port,privateAddress);
  await once(listener,'listening');
  return listener;
}
function shutdown(listener){return new Promise(resolve=>listener.close(resolve));}
async function address(){
  const listener=await server();
  const {port}=listener.address();
  await shutdown(listener);
  return privateAddress+':'+port;
}
async function wait(fn){
  const end=performance.now()+3000;
  while(!fn()){
    assert(performance.now()<end,'expected connection state');
    await delay(10);
  }
}
test('control requires explicit foreground opt-in and one canonical private endpoint',()=>{
  const serve=['serve','--public'];
  for(const valid of ['127.0.0.1:1024','[::1]:4500','[fd01::12]:4040','100.99.1.1:3200',
    '10.1.2.3:6000','192.168.150.12:62000','172.31.40.2:65535']){
    const {host,port}=endpoint(valid);
    assert(net.isIP(host)&&port>=1024);
    assert.equal(options([...serve,'--listen',valid]).listen,valid);
    assert.equal(options([...serve,'--connect',valid]).dial,valid);
  }
  for(const invalid of ['0.0.0.0:2300','[::]:2048','[::ffff:127.0.0.1]:4500','127.1:1300','gateway:2300',
    '203.0.113.3:3000','https://10.1.2.3:9000','172.32.0.1:8787','100.128.0.1:8976','127.0.0.1:0013',
    '127.0.0.1:99999','127.0.0.1:08080','127.0.0.1:9090/path','127.0.0.1:999','127.0.0.1:4000?x']){
    assert.throws(()=>options([...serve,'--listen',invalid]));
  }
  for(const args of [[],['serve'],['list','--public'],['--public','serve'],['serve','--connect','127.0.0.1:2300'],
    [...serve,'--listen','127.0.0.1:5000','--connect','127.0.0.1:5001']])assert.throws(()=>options(args));
});
test('ambiguous, private or incorrectly scoped grants are rejected before pairing',()=>{
  assert.deepEqual(routes({routes:[row]}),[row]);
  for(const invalid of [
    {...row,side:'sender'},{...row,grant:'a'},{...row,route:{...route,source:'terminal'}},
    {...row,route:{...route,from:'bravo'}},{...row,route:{...route,project:'private-work'}},
    {...row,route:{...route,repo:'deepseek'}},{...row,route:{...route,source:'files'}},
    {...row,route:{...route,project:'../test'}},{...row,command:'unused'},
    {...row,offer:{host:grant,target:nonce(),link:nonce(),files:true,direct:false}},
  ])assert.throws(()=>routes({routes:[invalid]}));
  assert.throws(()=>routes({routes:[row,row]}));
});
for(const direct of [true,false]){
  test((direct?'direct':'relay')+' has separate keys, strict packet order, authentication and canonical text',()=>{
    const a=exchangeKeys(),b=exchangeKeys();
    const context=[route,grant,nonce(),nonce(),a.hex,b.hex,true,direct];
    const left=a.derive(b.hex,context),right=b.derive(a.hex,context);
    assert.match(left.code,/^[A-F0-9]{10}$/);
    assert.equal(left.code,right.code);
    assert.notDeepEqual(left.host,left.viewer);
    assert.notDeepEqual(left.host,left.direct);
    const tx=new Cipher(left,true,direct),rx=new Cipher(right,false,direct);
    const packet=tx.seal(message);
    if(!direct)assert.match(packet.body,/^(?:[0-9a-f]{2})+$/);
    assert.throws(()=>tx.open(packet,1024));
    const changed={...packet,body:(packet.body[0]==='1'?'2':'1')+packet.body.slice(1)};
    assert.throws(()=>rx.open(changed,1024));
    assert.throws(()=>rx.open({...packet,seq:2},1024));
    assert.throws(()=>rx.open(packet,packet.body.length-1));
    assert.throws(()=>rx.open({...packet,body:packet.body+'='},1024));
    assert.throws(()=>rx.open({...packet,extra:1},1024));
    assert.deepEqual(rx.open(packet,1024),message);
    assert.throws(()=>rx.open(packet,1024));
    assert.deepEqual(tx.open(rx.seal(message),1024),message);
    tx.destroy();left.clear();right.clear();
    assert(left.host.every(b=>!b)&&left.viewer.every(b=>!b)&&left.direct.every(b=>!b));
    assert.throws(()=>tx.seal(message));
  });
}
test('a change to any consent property invalidates both transport keys',()=>{
  const a=exchangeKeys(),b=exchangeKeys();
  const context=[route,grant,nonce(),nonce(),a.hex,b.hex,true,false];
  const original=a.derive(b.hex,context);
  for(const i of context.keys()){
    const values=context.slice();
    values[i]=typeof values[i]==='boolean'?!values[i]:nonce();
    const fresh=b.derive(a.hex,values);
    for(const field of ['host','viewer','direct'])assert.notDeepEqual(fresh[field],original[field]);
  }
  assert.throws(()=>a.derive(a.hex,context));
  assert.throws(()=>a.derive('0'.repeat(64),context));
});
test('a listener stopped in the same turn does not keep a port open',async()=>{
  const addr=await address();
  const direct=new Direct(addr,randomBytes(32),true);
  direct.close();
  await delay(60);
  assert.throws(()=>direct.exchange(null));
  const same=await server(endpoint(addr).port);
  await shutdown(same);
});
test('waiting in a local consent dialog does not kill a healthy paired direct channel',async t=>{
  const addr=await address(),key=randomBytes(32);
  const a=new Direct(addr,key,true);
  const b=new Direct(addr,Buffer.from(key),false);
  t.after(()=>{b.close();a.close();});
  await wait(()=>a.available&&b.available);
  await delay(3710);
  assert(a.available&&b.available);
  const packet={seq:1,body:'a'.repeat(410000)};
  a.exchange(packet);
  assert(!a.available);
  assert.throws(()=>a.exchange(packet));
  let data;
  await wait(()=>!!(data=b.exchange(null)));
  assert.equal(data.body.length,packet.body.length);
  await wait(()=>a.available);
  b.close();
  await wait(()=>!a.available);
  assert.throws(()=>a.exchange(null));
});
test('unmatched direct authentication terminates both endpoints',async t=>{
  const addr=await address();
  const a=new Direct(addr,randomBytes(32),true);
  const b=new Direct(addr,randomBytes(32),false);
  t.after(()=>{b.close();a.close();});
  await wait(()=>{
    try{a.exchange(null);}catch{return true;}
    return false;
  });
  assert(!a.available&&!b.available);
});
