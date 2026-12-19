'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const {SharedView}=require('../../packages/plugin-sdk/shared-view.cjs');

const descriptor={id:'sample',kind:'service',protocol:1,surfaces:['desktop','im'],capabilities:['summary']};
const live=()=>true;
const issue=kind=>error=>error.kind===kind;
function sample(){
  const grants=new Map();
  const grant=surface=>{
    const key=Object.freeze({surface:'desktop'});
    grants.set(key,surface);
    return key;
  };
  const loads=[];
  const hooks={
    id:'sample',capability:'summary',
    authenticate:key=>grants.get(key),
    load:()=>{const work=Promise.withResolvers();loads.push(work);return work.promise;},
    project:(key,data)=>{data.via=grants.get(key);return data;},
  };
  return {hooks,grant,grants,loads,view:new SharedView(descriptor,hooks)};
}

test('the host binds each view to a declared service read and a live surface, even for the same manifest',async()=>{
  const {view,hooks,grant,loads}=sample();
  for(const variant of [{protocol:0},{kind:'agent'},{id:'another'},{capabilities:['write']},{surfaces:null}]){
    assert.throws(()=>new SharedView({...descriptor,...variant},hooks),issue('integrity'));
  }
  await assert.rejects(view.read(grant('mobile'),live),issue('denied'));
  await assert.rejects(view.read({...grant('im')},live),issue('denied'));
  await assert.rejects(view.read(grant('im'),async()=>true),issue('stale'));
  assert.equal(loads.length,0);
  const a=view.read(grant('desktop'),live),b=view.read(grant('im'),live);
  assert.equal(loads.length,1);
  loads[0].resolve({count:1});
  assert.deepEqual(await a,{count:1,via:'desktop'});
  assert.deepEqual(await b,{count:1,via:'im'});
});

test('new grants start fresh, old completions cannot detach a newer read, revoked grants never receive data',async()=>{
  const {view,grant,loads,grants}=sample();
  const key=grant('desktop'),removed=grant('im');
  const a=view.read(key,live),b=assert.rejects(view.read(removed,live),issue('denied'));
  grants.delete(removed);
  view.detach();
  const c=view.read(grant('im'),live);
  assert.equal(loads.length,2);
  loads[0].resolve({count:1});
  assert.equal((await a).count,1);
  await b;
  const d=view.read(key,live);
  assert.equal(loads.length,2);
  loads[1].resolve({count:2});
  assert.equal((await c).count,2);
  assert.equal((await d).count,2);
});

test('invalidated, stopped or disconnected reads never return previous state',async()=>{
  const {view,grant,loads}=sample();
  const key=grant('im');
  let connected=true;
  const a=assert.rejects(view.read(key,()=>connected),issue('stale'));
  connected=false;
  loads[0].resolve({});
  await a;
  const b=assert.rejects(view.read(key,live),issue('stale'));
  view.invalidate();
  const c=assert.rejects(view.read(key,live),issue('disabled'));
  loads[1].resolve({});
  await b;
  view.close();
  loads[2].reject(new Error('connection'));
  await c;
  await assert.rejects(view.read(key,live),issue('disabled'));
  assert.equal(loads.length,3);
});
