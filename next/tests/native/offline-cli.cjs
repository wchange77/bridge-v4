'use strict';
// This test uses a new OS namespace per CLI. Never run a real program in a
// test runner's normal login environment.
const fs=require('node:fs');
const {spawn}=require('node:child_process');
const assert=require('node:assert/strict');
const {once}=require('node:events');
const {client}=require('./driver-fixtures.cjs');

async function run(source){
  assert.equal(__filename,'/qa/tests/native/offline-cli.cjs');
  assert.equal(process.env.HOME,'/home/test');
  assert.equal(process.cwd(),'/home/test');
  assert.deepEqual(fs.readdirSync(process.cwd()),[]);
  assert.ok(['codex','claude','zcode'].includes(source));
  const root='/home/test/fixture',bin='/home/test/.local/bin';
  fs.mkdirSync(root);
  fs.mkdirSync(bin,{recursive:true});
  if(source==='zcode'){
    fs.writeFileSync(bin+'/zcode','#!/bin/sh\nexec /opt/node/bin/node /vendor/zcode.cjs "$@"\n',
      {flag:'wx',mode:0o700});
  }else fs.symlinkSync('/vendor/'+source,bin+'/'+source);
  const child=spawn(process.execPath,['/bundle/runtime.cjs','stdio','--workspace',root,'--enable',source],{
    cwd:root,stdio:['pipe','pipe','ignore'],
  });
  const c=client(child.stdout,child.stdin);
  const exit=once(child,'close');
  const failure=expected=>error=>error.kind===expected;
  let label;
  try{
    const info=await c.call('adapter/inspect',{source});
    assert.equal(info.installed,true);
    assert.equal(info.source,source);
    const create={source,requestId:'initial'};
    if(source!=='zcode'){
      assert.equal(info.auth,'required');
      assert.equal(info.available,false);
      assert.equal(info.capabilities.resume,null);
      await assert.rejects(c.call('session/create',create),failure('login'));
      assert.equal((await c.call('session/list',{source})).sessions.length,0);
      label='signed-out blocked';
    }else{
      assert.equal(info.auth,'unconfirmed');
      assert.equal(info.version,'0.18.0');
      assert.equal(info.capabilities.resume,'session/resume');
      const {key}=await c.call('session/create',create);
      const current=async()=> (await c.call('session/list',{source})).sessions[0];
      assert.equal((await current()).firstMessagePending,true);
      await c.call('session/close',{key});
      assert.equal((await c.call('session/resume',{source,key,requestId:'draft'})).key,key);
      // Empty isolated profile, no network. The app server can ACK before
      // reporting that no model is configured. Never mistake this for success.
      const first={source,key,requestId:'offline',text:'local offline fixture'};
      await assert.rejects(c.call('turn/send',first),failure('unknown'));
      const duplicate=await c.call('turn/send',first);
      assert.equal(duplicate.duplicate,true);
      assert.equal(duplicate.status,'unknown');
      assert.equal(c.events.some(e=>e.params?.type==='message'),false);
      const item=await current();
      assert.equal(item.state,'unknown');
      assert.equal(item.firstMessagePending,undefined);
      assert.equal(item.occupied,false);
      await c.call('session/review',{source,key,updated:item.updated,confirmed:true});
      assert.equal((await c.call('session/resume',{source,key,requestId:'resume'})).key,key);
      assert.equal((await c.call('operation/get',{source,requestId:'offline'})).status,'reviewed');
      await c.call('session/close',{key});
      label='0.18.0 draft receipt review resume';
    }
    assert.equal((await c.call('runtime/status')).projectBusy,false);
    child.stdin.end();
    assert.equal((await exit)[0],0);
    console.log('OFFLINE_CLI_OK',source,label);
  }finally{
    if(child.exitCode===null&&child.signalCode===null)child.kill();
  }
}
run(process.argv[2]).catch(error=>{
  console.error('OFFLINE_CLI_FAIL',error.kind||error.code||error.name,
    error.stack?.match(/offline-cli\.cjs:\d+/)?.[0]);
  process.exitCode=1;
});
