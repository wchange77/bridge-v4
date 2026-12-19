'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const {Registry,manifest}=require('../../packages/plugin-sdk/index.cjs');
const {METHODS}=require('../../packages/protocol/index.cjs');
const codex=require('../../adapters/codex/manifest.json');
const gemini=require('../../adapters/gemini/manifest.json');
const pi=require('../../adapters/pi/manifest.json');
const adapter=()=>Object.fromEntries(METHODS.map(k=>[k,async()=>{}]));

test('lazy activation, drain on update and immediate refusal of new clients',()=>{
  let loads=0,stops=0;
  const registry=new Registry([codex,gemini,pi],['codex','gemini'],meta=>({
    ...adapter(),revision:meta.version,serial:++loads,dispose(){stops++;}
  }));
  assert.equal(loads,0);
  assert.throws(()=>registry.retain('pi'));
  const a=registry.retain('codex'),b=registry.retain('codex');
  assert.equal(a.adapter,b.adapter);
  assert.equal(loads,1);
  assert.equal(registry.replace({...codex,version:'2.0'}).status,'draining');
  assert.throws(()=>registry.retain('codex'));
  b.release();b.release();
  assert.equal(stops,0);
  a.release();assert.equal(stops,1);
  const c=registry.retain('codex');
  assert.equal(c.adapter.revision,'2.0');
  c.release();
  assert.equal(registry.list()[0].loaded,false);
});
test('removal overrides pending upgrades and isolates failures during unload',()=>{
  const reg=new Registry([codex,gemini],['codex','gemini'],()=>({...adapter(),dispose(){throw Error();}}));
  const active=reg.retain('codex');
  reg.replace({...codex,version:'2'});
  reg.stop('codex','remove');
  reg.stop('codex');
  active.release();
  assert.throws(()=>reg.retain('codex'));
  assert.deepEqual(reg.list().map(e=>e.source),['gemini']);
  reg.retain('gemini').release();
  assert.equal(reg.stop('gemini').status,'disabled');
  assert.throws(()=>reg.retain('gemini'));
});
test('only the active revision retains approval rights, and revocation overrides an update',()=>{
  const reg=new Registry([codex,gemini],['codex','gemini'],adapter);
  const original=reg.get('codex');
  assert.equal(reg.permitsApproval(original),false);
  const task=reg.retain('codex');
  assert.equal(reg.permitsApproval(original),true);
  assert.equal(reg.permitsApproval({...original}),false);
  const next={...codex,version:'2.0'};
  reg.replace(next);
  assert.equal(reg.permitsApproval(original),true);
  assert.equal(reg.permitsApproval(next),false);
  task.release();
  const newer=reg.retain('codex');
  const current=reg.get('codex');
  assert.equal(reg.permitsApproval(original),false);
  assert.equal(reg.permitsApproval(current),true);
  reg.replace({...codex,version:'3.0'});
  reg.stop('codex');
  assert.equal(reg.permitsApproval(current),false);
  reg.stop('codex','remove');
  newer.release();
  assert.equal(reg.permitsApproval(current),false);
});
test('incompatible, duplicate, overprivileged or incomplete extensions fail closed',()=>{
  assert.throws(()=>new Registry([codex,codex],[],adapter));
  assert.throws(()=>new Registry([pi],['pi'],adapter));
  assert.throws(()=>new Registry([codex],['other'],adapter));
  for(const update of [{protocol:99},{tools:['run']},{hostProtocol:{min:5,max:8}},{permissions:['all']},
    {folder:'../../other'},{launch:'resident'},{data:'external'},
    {profile:'PATH'},{profile:'OTHER_API_KEY'},{folder:'Z:/profiles'},{program:'cli'},
    {hostProtocol:{min:'1',max:1}},{argv:['--log=/tmp/bad']},{surfaces:['public-network']},
    {title:'Codex\u202e'},{version:'1.0\nmore'}])assert.throws(()=>manifest({...codex,...update}));
  const r=new Registry([codex],['codex'],()=>({}));
  assert.throws(()=>r.retain('codex'));
  assert.throws(()=>r.replace({...codex,plugin:'other'}));
  assert.throws(()=>r.replace({...codex,argv:['other']}));
  assert.equal(r.list()[0].loaded,false);
});
test('a malformed update never poisons passive status or drains a healthy adapter',()=>{
  let loads=0;
  const registry=new Registry([codex,gemini],['codex','gemini'],()=>({...adapter(),serial:++loads}));
  const live=registry.retain('codex');
  const before=registry.describe();
  for(const fields of [
    {permissions:[...codex.permissions,codex.permissions[0]]},
    {platforms:[...codex.platforms,codex.platforms[0]]},
    {permissions:codex.permissions.filter(p=>p!=='program:discover')},
    {argv:new Array(1)},
  ]){
    const meta={...codex,version:'2.0',...fields};
    assert.throws(()=>new Registry([meta],['codex'],adapter),{kind:'integrity'});
    assert.throws(()=>registry.replace(meta),{kind:'integrity'});
    assert.deepEqual(registry.describe(),before);
    const again=registry.retain('codex');
    assert.equal(live.adapter,again.adapter);
    again.release();
  }
  assert.equal(loads,1);
  assert.equal(registry.describe()[1].loaded,false);
  registry.retain('gemini').release();
  live.release();
  assert.equal(loads,2);
  assert.equal(registry.list().every(a=>!a.loaded&&!a.pending),true);
});
test('passive metadata follows the installed revision and isolates caller mutations',()=>{
  const registry=new Registry([codex],['codex'],adapter);
  const session=registry.retain('codex');
  const replacement=structuredClone({...codex,version:'2.0'});
  const first=registry.describe()[0].extension;
  assert.throws(()=>{first.permissions.push('other');});
  assert.throws(()=>{first.version='3.0';});
  registry.replace(replacement);
  replacement.permissions.push('other');
  assert.deepEqual(registry.describe()[0].extension,first);
  session.release();
  const current=registry.describe()[0].extension;
  assert.equal(current.version,'2.0');
  assert.deepEqual(current.permissions,first.permissions);
});
