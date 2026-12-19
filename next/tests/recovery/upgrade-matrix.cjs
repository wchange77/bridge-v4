'use strict';
// Offline upgrade rehearsal with real checked package bytes and synthetic state.
// No real registry, owner data or install locations are opened.
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const {createHash}=require('node:crypto');
const {releases,decide}=require('../../packages/plugin-sdk/releases.mjs');
const previous=require('../../cindy/component-revisions.json');
const id=/^crush-(agy|claude|codex|deepseek|gemini|history|vessel|net-kit)-\d+\.\d+\.\d+\.crush$/;
function read(dir){
  const sums=path.join(dir,'SHA256SUMS');
  const inventory=fs.lstatSync(sums);
  assert(inventory.isFile()&&inventory.size>0&&inventory.size<8192);
  const lines=fs.readFileSync(sums,'utf8').replace(/\r?\n$/,'').split(/\r?\n/);
  assert.equal(lines.length,8);
  const entries=lines.map(line=>{
    const match=/^([0-9a-f]{64})  (.+)$/.exec(line);
    assert(match&&id.test(match[2]));
    const [,expected,name]=match;
    const file=path.join(dir,name);
    const meta=fs.lstatSync(file);
    assert(meta.isFile()&&meta.size>0&&meta.size<128*1024*1024);
    const actual=createHash('sha256').update(fs.readFileSync(file)).digest('hex');
    assert.equal(actual,expected,name);
    return [name,actual];
  });
  assert.equal(new Set(entries.map(([name])=>name)).size,entries.length);
  return releases(Object.fromEntries(entries),previous);
}
function checkUpgrade(before,after){
  const next=read(after);
  const prior=read(before);
  const counts={upgrade:0,current:0};
  const from=prior.map(row=>[row.id,row.version]);
  for(const old of prior){
    const target=next.find(row=>row.id===old.id);
    assert(target,old.id);
    const installed={id:old.id,version:old.version,instance:old.id,enabled:true,approved:true,
      digest:old.digest,revision:'test-version',retired:false,ambiguous:false};
    const result=decide(target,installed,true);
    assert.equal(result,old.version===target.version?'current':'upgrade',old.id+' '+old.version);
    counts[result]++;
    assert.equal(decide(target,{...installed,enabled:false},true),'disabled');
    assert.equal(decide(target,{...installed,approved:false},true),'unapproved');
    assert.equal(decide(target,{...installed,retired:true},true),'unapproved');
    assert.equal(decide(target,{...installed,ambiguous:true},true),'foreign');
    assert.equal(decide(target,{...installed,digest:'0'.repeat(64)},true),'foreign');
    assert.equal(decide(target,null,true),'removed');
    assert.equal(decide(old,{...installed,version:target.version,digest:target.digest},true),
      result==='upgrade'?'foreign':'current');
  }
  return {from,counts};
}
if(require.main===module){
  const [, ,before,after,...extra]=process.argv;
  assert(before&&after&&!extra.length);
  console.log(JSON.stringify(checkUpgrade(before,after)));
}
module.exports={checkUpgrade};
