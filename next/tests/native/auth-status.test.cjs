'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const {nativeFixture,options,until}=require('./driver-fixtures.cjs');
const source='codex';
const select=(f,message)=>fs.writeFileSync(path.join(f.home,'login-result'),message);

test('a signed-out status embedded in a successful CLI reply cannot send or change the harness',options,async t=>{
  const f=nativeFixture(t);
  const c=f.start(['--enable','claude']);
  try{
    const {key}=await c.call('session/create',{source,requestId:'prepare'});
    const before=f.read('calls');
    select(f,'No user is logged in');
    const inspection=await c.call('adapter/inspect',{source});
    const outcome=await c.call('turn/send',{source,key,text:'fixture',requestId:'after-signout'})
      .then(result=>result.status,error=>error.kind);
    const status=(await c.call('operation/get',{source,requestId:'after-signout'})).status;
    assert.deepEqual({
      auth:inspection.auth,available:inspection.available,outcome,status,
      extraNativeCalls:f.read('calls').slice(before.length),fallback:f.read('claude-calls'),
    },{auth:'required',available:false,outcome:'login',status:'rejected',extraNativeCalls:[],fallback:[]});
  }finally{await c.stop();}
});

test('login proof needs a current positive status, never a help hint or expired-session warning',options,async t=>{
  const f=nativeFixture(t);
  const c=f.start();
  try{
    for(const [line,auth] of [
      ['Not currently signed in','required'],
      ['You are not yet logged in','required'],
      ['Logged in using account fixture-do-not-expose\nSession expired','required'],
      ['Signed in previously. Please sign in again.','required'],
      ['已登录状态已失效，请重新登录','required'],
      ['To start, make sure you are logged in.','unconfirmed'],
      ['Account is not verified (was logged in yesterday)','unconfirmed'],
      ['Unknown login state','unconfirmed'],
      ['Logged in with ChatGPT (authentication required)','required'],
      ['Logged in with ChatGPT, token revoked','required'],
      ['Logged in using ChatGPT yesterday','unconfirmed'],
      ['Logged in using an API key but validation failed','unconfirmed'],
      ['Logged in as a test, run login status to check','unconfirmed'],
      ['Logged in via unknown provider','unconfirmed'],
      ['已登录，凭据已过期','required'],
      ['已登录（示例）','unconfirmed'],
      ['Logged in using ChatGPT\nunknown response','unconfirmed'],
      ['\u001b[32mLogged in using ChatGPT\u001b[0m','confirmed'],
      ['Logged in with an account · fixture-do-not-expose','confirmed'],
      ['Logged in using API key - fixture-do-not-expose','confirmed'],
      ['Logged in using an API key - sk-fixture...qZ','confirmed'],
      ['Logged in using account fixture-do-not-expose','confirmed'],
      ['Logged in as fixture-do-not-expose@example.invalid','confirmed'],
      ['Signed in','confirmed'],
      ['已登录','confirmed'],
    ]){
      select(f,line);
      const info=await c.call('adapter/inspect',{source});
      assert.equal(info.auth,auth,line);
      assert.equal(info.available,auth==='confirmed',line);
      assert.equal(info.capabilities.send,auth==='confirmed',line);
      assert.doesNotMatch(JSON.stringify(info),/fixture-do-not-expose/);
    }
    assert.deepEqual(f.read('calls'),[]);
  }finally{await c.stop();}
});

test('logout during an approval cannot authorize a pending native write',options,async t=>{
  const f=nativeFixture(t),c=f.start(['--allow-write']);
  try{
    const {key}=await c.call('session/create',{source,requestId:'open'});
    const turn='pending-permission';
    const sending=c.call('turn/send',{key,source,text:'permission',requestId:turn,write:true});
    const event=await until(()=>c.events.find(e=>e.params.type==='approval'));
    f.touch('logout');
    const decision={key,turn,token:event.params.token,allow:true};
    const result=await c.call('approval/decide',decision).then(v=>v.status,e=>e.kind);
    await sending;
    assert.deepEqual(f.read('calls').filter(v=>v==='accept'||v==='decline'),['decline']);
    assert.equal(result,'login');
    assert.equal((await c.call('runtime/status')).approvals,0);
    await assert.rejects(c.call('approval/decide',decision),e=>e.kind==='stale');
  }finally{await c.stop();}
});


for(const change of ['deny','cancel','replace'])test('a delayed login result cannot revive a permission after '+change,options,async t=>{
  const f=nativeFixture(t);
  const profile=path.join(f.home,'original');
  fs.mkdirSync(profile,{mode:0o700});
  const c=f.start(['--allow-write'],{CODEX_HOME:profile});
  try{
    const {key}=await c.call('session/create',{source,requestId:'open'});
    const turn='delayed';
    const send=c.call('turn/send',{key,source,text:'permission',requestId:turn,write:true})
      .then(v=>v.status,e=>e.kind);
    const event=await until(()=>c.events.find(e=>e.params.type==='approval'));
    f.touch('hold-login');
    const decision={token:event.params.token,key,turn,allow:true};
    const pending=c.call('approval/decide',decision).then(v=>v.status,e=>e.kind);
    await until(()=>fs.existsSync(path.join(f.home,'checking-login')));
    await assert.rejects(c.call('approval/decide',decision),e=>e.kind==='stale');
    if(change==='deny'){
      assert.deepEqual(await c.call('approval/decide',{...decision,allow:false}),{status:'denied'});
    }else if(change==='cancel'){
      await c.call('turn/interrupt',{key,turn});
    }else{
      fs.renameSync(profile,profile+'-old');
      fs.mkdirSync(profile,{mode:0o700});
    }
    f.touch('continue-login');
    const outcome=await pending;
    assert.equal(outcome,change==='replace'?'mismatch':'stale');
    await send;
    const actions=f.read('calls');
    assert.ok(!actions.includes('accept'));
    if(change!=='cancel')assert.equal(actions.filter(a=>a==='decline').length,1);
    assert.equal((await c.call('runtime/status')).approvals,0);
  }finally{f.touch('continue-login');await c.stop();}
});

for(const legacy of [true,false]){
  test('Gemini CLI logout blocks a live turn independently of web login, list-models='+!legacy,options,async t=>{
    const f=nativeFixture(t);
    if(legacy)f.touch('legacy-gemini');
    const source='gemini';
    const c=f.start(['--enable',source,'--enable','antigravity'],{GEMINI_WEB_SESSION:'fixture-only'});
    try{
      const {key}=await c.call('session/create',{source,requestId:'open-gemini'});
      assert.deepEqual(f.read('acp-calls'),['session/new']);
      f.touch('gemini-signed-out');
      const info=await c.call('adapter/inspect',{source});
      const outcome=await c.call('turn/send',{key,source,text:'fixture',requestId:'signed-out-gemini'})
        .then(result=>result.status,error=>error.kind);
      assert.doesNotMatch(JSON.stringify(info),/fixture-do-not-expose/);
      assert.deepEqual({
        auth:info.auth,available:info.available,send:info.capabilities.send,outcome,
        acp:f.read('acp-calls'),codex:f.read('calls'),
      },{auth:'required',available:false,send:false,outcome:'login',acp:['session/new'],codex:[]});
    }finally{await c.stop();}
  });
}
