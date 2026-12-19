'use strict';
// Only the disposable user in packaged-history.sh may receive this fixture.
const assert=require('node:assert/strict');
const fs=require('node:fs');
module.exports=async function checkPluginSettings({page,home,workspace,find,until,changePlugin,artifact}) {
  assert.equal(process.env.HOME,'/home/test');
  assert.equal(__filename,'/qa/settings-plugins.cjs');
  assert.equal(home,'/home/test');
  assert.equal(workspace,home+'/public-repo');
  const imId='qa-im-test', title='QA 离线消息插件';
  const manifest={schemaVersion:3,id:imId,name:title,version:'1.0.0',minCindyVersion:'0.1.184',
    imEntrance:true,agent:{tasks:true,targets:true},entry:'main.js',launch:'on-demand',
    panel:{title,html:'panel.html',position:'tab'}};
  const file=workspace+'/fixture.crush';
  require('node:child_process').execFileSync('/usr/bin/python3',['-B','-c',
    "import zipfile,sys\nwith zipfile.ZipFile(sys.argv[1], 'x') as z:\n z.writestr('ghost.json',sys.stdin.buffer.read())\n z.writestr('main.js',\"'use strict';\\n\")\n z.writestr('panel.html','<html><body>Local IM fixture</body></html>')",file],
    {input:JSON.stringify(manifest)});
  const group=page.locator('#im-bot-group-plugins');
  const installed=()=>page.evaluate(id=>window.electronAPI.ghosts.listSync().ghosts
    .find(g=>g.manifest.id===id)?.enabled,imId);
  await find('imBot.plugins');
  assert.equal(await installed(),undefined);
  assert.equal(await group.count(),0);
  const identity=await page.evaluate(async file=>{
    const p=await window.electronAPI.ghosts.inspect(file);
    return {id:p.manifest.id,hash:p.packageSha256};
  },file);
  assert.equal(identity.id,imId);
  assert.equal(identity.hash,require('node:crypto').createHash('sha256').update(fs.readFileSync(file)).digest('hex'));
  const accepted=page.evaluate(async([p,hash])=>{
    const {ghost}=await window.electronAPI.ghosts.install(p,{enable:true,expectedPackageSha256:hash});
    return ghost.manifest.id;
  },[file,identity.hash]).catch(e=>String(e.message).slice(0,155));
  const install=page.getByRole('button',{name:'安装',exact:true});
  await Promise.race([accepted.then(result=>{throw Error('install completed before consent: '+result);}),install.waitFor({timeout:15000})]);
  assert.equal(await installed(),undefined);
  await install.click();
  assert.equal(await accepted,imId);
  await group.waitFor({timeout:15000});
  await group.getByText(title,{exact:true}).waitFor();
  const open=group.locator('[data-settings-search-action^="Open this IM plugin"]');
  assert.equal(await open.isEnabled(),true);
  await open.click();
  // The router can consume the query before the next poll. Check the actual detail page.
  await page.getByText('返回插件列表',{exact:true}).first().waitFor({timeout:12000});
  await page.getByText(imId,{exact:true}).first().waitFor({timeout:10000});
  await page.getByText(title,{exact:true}).first().waitFor({timeout:10000});
  await page.evaluate(()=>{location.hash='#/settings?tab=general';});
  await find('imBot.plugins');
  await group.waitFor({timeout:10000});
  await changePlugin(imId,'disable');
  await group.waitFor({state:'detached',timeout:10000});
  assert.equal(await installed(),false);
  await changePlugin(imId,'enable');
  await group.waitFor({timeout:10000});
  await changePlugin(imId,'uninstall');
  await group.waitFor({state:'detached',timeout:10000});
  assert.equal(await installed(),undefined);
  console.log('qa-im-entry confirmed install, navigation, disable, enable and removal');

  const mcp={id:'qa_dup',name:'QA duplicate',transport:'http',url:'http://127.0.0.1:33455/local-test',headers:{}};
  const nativeFile=home+'/.claude.json';
  const nativeData=JSON.stringify({mcpServers:{qa_native:{type:'http',url:mcp.url}},projects:{}});
  fs.writeFileSync(nativeFile,nativeData,{flag:'wx'});
  const listing=()=>page.evaluate(()=>window.electronAPI.maker.listMcpDuplicates());
  const first=await listing();
  assert.equal(first.connections.length,0);
  await page.evaluate(config=>window.electronAPI.maker.createCustomMcpServer(config),mcp);
  const pair=async()=>{
    const report=await listing();
    assert.equal(report.complete,true);
    assert.equal(report.connections.length,1);
    const [p]=report.connections;
    assert.equal(p.cindyId,mcp.id);
    assert.equal(p.claudeName,'qa_native');
    assert.equal(p.reason,'endpoint');
    return p;
  };
  assert.equal((await pair()).choice,undefined);
  await find('mcp.duplicates');
  const notice=page.locator('#settings-mcp-duplicates');
  await notice.waitFor({timeout:10000});
  await notice.getByText('QA duplicate',{exact:true}).first().waitFor();
  assert.match(await notice.innerText(),/qa_native/);
  const both=notice.locator('[data-settings-search-action^="Keep both"]');
  const reset=notice.locator('[data-settings-search-action^="Reset the retained"]');
  for(const [choice,button] of [
    ['cindy',notice.getByRole('button',{name:/crush · QA duplicate/i})],
    ['claude',notice.getByRole('button',{name:/Claude Code · qa_native/i})],
    ['both',both],
  ]){
    await button.click({timeout:8000});
    await until(async()=> (await pair()).choice===choice,12000,'retain '+choice);
    await reset.click({timeout:8000});
    await until(async()=> (await pair()).choice===undefined,12000,'reset MCP');
    assert.equal(fs.readFileSync(nativeFile,'utf8'),nativeData);
  }
  await page.evaluate(id=>window.electronAPI.maker.deleteCustomMcpServer(id),mcp.id);
  await notice.waitFor({state:'detached',timeout:12000});
  assert.equal((await listing()).connections.length,0);
  assert.equal(fs.readFileSync(nativeFile,'utf8'),nativeData);
  const evidence={artifact,version:await page.evaluate(()=>window.electronAPI.appDisplayVersion),
    rows:['imBot.plugins','mcp.duplicates'],im:['approved','opened','disabled','enabled','uninstalled'],
    mcp:['endpoint','cindy','claude','both','reset','removed'],preserved:true};
  fs.writeFileSync('/results/settings-plugins.json',JSON.stringify(evidence),{flag:'wx'});
  console.log('CRUSH_QA_OK settings-plugins observed IM entrance and duplicate MCP choices');
};
