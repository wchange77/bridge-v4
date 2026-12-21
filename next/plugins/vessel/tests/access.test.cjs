'use strict';
const {test} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const http = require('node:http');
const {once} = require('node:events');
const crypto = require('node:crypto');
const {after} = require('node:test');
const dir = fs.mkdtempSync(path.join(os.tmpdir(),'crush-connector-'));
after(()=>fs.rmSync(dir,{recursive:true,force:true}));
const file = path.join(dir,'desktop.cjs');
fs.writeFileSync(file,require('../../../cindy/desktop-connector.cjs')(),{flag:'wx'});
const {inspectDevice,handle} = require(file);
test('independent plugin has no desktop inspection API',()=>{
  assert.equal(require('../bridge-vessel/node/vessel.cjs').inspectDevice,undefined);
});

// Bind the connector only to an ephemeral loopback service. Never use the
// user's state directory, including on hosts with XDG/Windows overrides.
async function fixture(t) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'crush-access-'));
  const original = {...process.env};
  for (const k of ['HOME','USERPROFILE','APPDATA','LOCALAPPDATA','XDG_DATA_HOME']) process.env[k] = tmp;
  const location = process.platform==='darwin' ? path.join(tmp,'Library','Application Support') : tmp;
  const session = path.join(location,'work.bridge.desktop','vessel-session.json');
  fs.mkdirSync(path.dirname(session), {recursive:true});
  const state = {ok:true, calls:[], member:'qa', device:'new', projects:[{project_id:'example',repo:'demo/code',access:'ro'}]};
  const key = 'bvl_'+crypto.randomBytes(28).toString('hex');
  const server = http.createServer((req,res)=>{
    state.calls.push([req.method,req.url]);
    if(!state.ok || req.headers.authorization!=='Bearer '+key) return res.writeHead(403).end();
    if (req.url==='/api/vessel/link/whoami') {
      state.interrupt?.();
      return res.end(JSON.stringify({ok:true,who:'node',member:state.member,device:state.device}));
    }
    if(req.url==='/api/vessel/workspace') return res.end(JSON.stringify({schema:'bridge.workspace/1',current:'new',version:'1.0.0',devices:[],projects:state.projects}));
    res.writeHead(404).end();
  });
  t.after(async()=>{
    await new Promise(resolve=>server.close(resolve));
    for(const k of ['HOME','USERPROFILE','APPDATA','LOCALAPPDATA','XDG_DATA_HOME']) {
      if(k in original) process.env[k]=original[k]; else delete process.env[k];
    }
    fs.rmSync(tmp,{recursive:true,force:true});
  });
  server.listen(0,'127.0.0.1'); await once(server,'listening');
  const target = 'http://127.0.0.1:'+server.address().port;
  assert.equal(os.homedir(),tmp);
  const issue=()=>fs.writeFileSync(session,JSON.stringify({endpoint:target,token:key}),{mode:0o600});
  return {state,session,target,issue,key};
}

test('unbound or mismatched address never sends a request, including alternate spellings',async t=>{
  const {state,target,issue}=await fixture(t);
  assert.deepEqual(await inspectDevice(target,()=>true),{status:'missing'});
  issue();
  for(const host of [target+'/path',target+'?code=1',target.replace('127.0.0.1','127.1'),'https://192.168.22.12',target+'@bad',{},null]){
    assert.equal((await inspectDevice(host,()=>true)).status,'mismatch');
  }
  assert.equal((await inspectDevice('',()=>false)).status,'inactive');
  assert.deepEqual(state.calls,[]);
});

test('pre-authorized join is read-only, repeatable and filters returned fields',async t=>{
  const {state,target,issue,session,key}=await fixture(t);
  issue();state.projects[0].path='/never-return';const before=fs.readFileSync(session);
  for(const typed of ['',target,target+'/']){
    const result=await inspectDevice(typed,()=>true);
    assert.equal(result.status,'verified');assert.equal(result.target,target);
    assert.equal(result.count,1);assert.ok(result.current());
    assert.deepEqual(result.projects,process.platform==='darwin'?[]:[{project_id:'example',repo:'demo/code',access:'ro'}]);
    assert.ok(!JSON.stringify(result).includes(key));
  }
  assert.equal(state.calls.length,6);assert.ok(state.calls.every(c=>c[0]==='GET'));
  assert.deepEqual(fs.readFileSync(session),before);
  assert.ok((await handle({id:1,jsonrpc:'2.0',method:'inspectDevice',params:{}})).error);
});

test('revocation, invalid project and switched identities disclose no project',async t=>{
  const {state,issue,session}=await fixture(t);issue();
  let active=true;const inspect=()=>inspectDevice('',()=>active);
  const view=await inspect();assert.ok(view.current());
  state.ok=false;assert.deepEqual(await inspect(),{status:'denied'});
  state.ok=true;state.device='another';assert.deepEqual(await inspect(),{status:'denied'});
  state.device='new';state.projects[0].project_id='private-qa';assert.equal((await inspect()).projects,undefined);
  state.interrupt=()=>{active=false;};
  assert.deepEqual(await inspect(),{status:'inactive'});assert.equal(view.current(),false);
  active=true;state.interrupt=()=>fs.unlinkSync(session);
  assert.deepEqual(await inspect(),{status:'inactive'});assert.equal(view.current(),false);
});
