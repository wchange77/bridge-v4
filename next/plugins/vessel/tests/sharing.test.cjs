const {test}=require('node:test');
const assert=require('node:assert/strict');
const {share,onlineDevices,seatFingerprint,handle}=require('../bridge-vessel/node/vessel.cjs');

test('only fixed workspace operations reach the service',async()=>{
  const seen=[];
  const post=async(path,method,body)=>{
    assert.equal(path,'/api/vessel/shared-tasks');
    assert.equal(method,'POST');
    seen.push(JSON.parse(body));
    return {ok:true,data:{}};
  };
  for(const bad of [{op:'upload'},{op:'read',id:'../test'},{op:'list',file:'elsewhere'},
    {op:'publish',title:'hello',note:'no audience'},{op:'publish',note:'large',title:'x'.repeat(150),audience:'f'.repeat(64)}]){
    assert.equal((await share(bad,post)).ok,false);
  }
  assert.equal(seen.length,0);
  const item={op:'publish',title:'Planning',note:'check fixture',audience:'c'.repeat(64)};
  await share(item,post);
  assert.deepEqual(seen,[item]);
  assert((await handle({jsonrpc:'2.0',id:1,method:'vessel/share',params:item})).error);
});

test('online peers are unique to the current authenticated device group',async()=>{
 const state={schema:'bridge.workspace/1',current:'self',devices:[
   {name:'self',current:true,age:2},{name:'peer',current:false,age:20},
   {name:'another.invalid',current:false,age:10}
 ]};
 assert.deepEqual(await onlineDevices(async()=>state),['peer']);
 await assert.rejects(onlineDevices(async()=>({...state,devices:[{name:'unknown',current:false,age:99}]})));
 await assert.rejects(onlineDevices(async()=>({...state,devices:[{name:'--invalid',current:false,age:1}]})));
});

test('device membership is based on the service identity and does not expose the binding',async()=>{
 const mock=id=>async()=>({ok:true,who:'node',member:'owner',device:id});
 const one=await seatFingerprint(mock('one'));
 assert.match(one,/^[a-f0-9]{64}$/);
 assert.equal(await seatFingerprint(mock('one')),one);
 assert.notEqual(await seatFingerprint(mock('two')),one);
 await assert.rejects(seatFingerprint(async()=>({ok:true,who:'guest',member:'owner',device:'one'})));
});
