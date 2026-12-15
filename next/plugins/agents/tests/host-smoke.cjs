'use strict';
const path = require('node:path');
const fs = require('node:fs');
const assert = require('node:assert/strict');
const base = path.resolve(__dirname,'..');
const repo = process.env.CINDY_SOURCE;
if(!repo || !path.isAbsolute(repo))throw new Error('CINDY_SOURCE must point to a local Cindy source tree');
const load = require('node:module').createRequire(path.join(repo,'package.json'));
load('tsx/cjs');
const {GhostManager} = load('./apps/desktop/src/main/cindy-brain/GhostManager.ts');
const {runGhostSnapshotWorkerRequest} = load('./apps/desktop/src/main/cindy-brain/ghostSnapshotWorkerProcess.ts');
const {installedGhostPhysicalRelId} = load('./apps/desktop/src/shared/pluginIdentity.ts');
function verify(r) {
  assert(!r?.rejection,r?.rejection?.reason);
  return r;
}

async function verifyPackage(name) {
  const dir=fs.mkdtempSync(path.join(base,'.host-'));
  const manifest=require(path.join(base,name,'ghost.json'));
  const source=path.join(base,'out',name.replace('bridge-', 'crush-')+'-'+manifest.version+'.crush');
  const make=()=>new GhostManager({
    getRootDir:()=>path.join(dir,'ghosts'),
    getLocale:()=>'zh-CN',
    onChanged:()=>{},
    mutateSnapshot:async({parentDir,...operation})=>runGhostSnapshotWorkerRequest(operation,parentDir)
  });
  let mgr=make();
  try {
    const inspected=verify(await mgr.inspect(source));
    assert.equal(mgr.list().length,0);
    const localFixtureGrants=manifest.harnesses?.map(entry=>entry.id);
    verify(await mgr.install(source,{namespace:null,installOrigin:'manual',
      expectedPackageSha256:inspected.packageSha256,approvedHarnesses:localFixtureGrants}));
    const [g]=mgr.list();
    const id=installedGhostPhysicalRelId(g);
    assert.equal(g.manifest.id,name);
    assert.equal(g.enabled,true);
    assert.equal(g.manifest.tools?.length??0,0);
    assert.equal(g.manifest.harnesses?.length??0,name==='bridge-claude'?0:1);
    verify(await mgr.setEnabled(id,false));
    mgr.disposeNotificationIndex();
    mgr=make();
    assert.equal(mgr.list()[0].enabled,false);
    verify(await mgr.setEnabled(id,true));
    assert.equal(mgr.list()[0].enabled,true);
    verify(await mgr.uninstall(id));
    assert.equal(mgr.list().length,0);
    console.log('OK',name);
  } finally {
    mgr.disposeNotificationIndex();
    fs.rmSync(dir,{recursive:true,force:true});
  }
}
(async()=>{
  for (const plugin of ['bridge-codex','bridge-gemini','bridge-agy','bridge-deepseek','bridge-claude'])await verifyPackage(plugin);
})().catch(err=>{console.error(err.message.slice(0,190));process.exitCode=1});
