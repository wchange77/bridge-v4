'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const {createHash}=require('node:crypto');
const {checkUpgrade}=require('./upgrade-matrix.cjs');
const {fixture}=require('../fixture.cjs');

function bundles(t){
  const {workspace:dir}=fixture(t);
  const items=['agy','claude','codex','deepseek','gemini','history','vessel','net-kit'].map(key=>{
    const name='crush-'+key+'-1.0.0.crush';
    fs.writeFileSync(path.join(dir,name),key);
    return createHash('sha256').update(key).digest('hex')+'  '+name;
  });
  const save=rows=>fs.writeFileSync(path.join(dir,'SHA256SUMS'),rows.join('\n')+'\n');
  save(items);
  return {dir,items,save};
}
test('upgrade rehearsal selects only the issued set when an older build is still present',t=>{
  const {dir}=bundles(t);
  fs.writeFileSync(path.join(dir,'crush-codex-0.9.9.crush'),'untouched');
  assert.deepEqual(checkUpgrade(dir,dir).counts,{current:8,upgrade:0});
});
test('upgrade rehearsal refuses omitted, duplicate, malformed, redirected and mismatched entries',t=>{
  const {dir,items,save}=bundles(t);
  const [first,...rest]=items;
  for(const entries of [rest,[first,first,...rest],[first,...rest.slice(1),first],
    [first.replace('crush-', '../crush-'),...rest],[first.replace(/^.{64}/,'0'.repeat(64)),...rest]]){
    save(entries);
    assert.throws(()=>checkUpgrade(dir,dir));
  }
  save(items);
  const file=path.join(dir,'crush-codex-1.0.0.crush');
  fs.writeFileSync(file,'changed');
  assert.throws(()=>checkUpgrade(dir,dir));
  if(process.platform!=='win32'){
    fs.renameSync(file,file+'.outside');
    fs.writeFileSync(file+'.outside','codex');
    fs.symlinkSync(file+'.outside',file);
    assert.throws(()=>checkUpgrade(dir,dir));
  }
});
