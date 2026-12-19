'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const {DatabaseSync}=require('node:sqlite');
const {nativeFixture,options,runtime}=require('../native/driver-fixtures.cjs');
const enable=['--enable','claude'];
const fails=kind=>error=>error.kind===kind;
async function prepare(f,flags=[]){
  const c=f.start([...enable,...flags]);
  const source='codex',target='claude';
  const {key:from}=await c.call('session/create',{source,requestId:'from'});
  const {key:to}=await c.call('session/create',{source:target,requestId:'to'});
  const draft={from,to,source,target,requestId:'picked',text:'只提交这一段。offline-test-body-7ab1'};
  const read={source:target,requestId:draft.requestId};
  return {c,draft,read};
}
async function open(f,p,extra={}){
  const c=f.start(enable,extra);
  for(const [source,key] of [[p.source,p.from],[p.target,p.to]]){
    await c.call('session/resume',{source,key,requestId:'resume-'+source+'-'+require('node:crypto').randomUUID()});
  }
  return c;
}
function confirmation({token,hash,requestId}){
  return {token,hash,requestId,confirmed:true};
}
function inspect(f,fn){
  const file=path.join(f.state,'sessions-v1.sqlite');
  const db=new DatabaseSync(file);
  try{return fn(db);}finally{db.close();}
}
test('offline selection is a receipt, never a queue or transcript, including a cold restart',options,async t=>{
  const f=nativeFixture(t),{c,draft,read}=await prepare(f);
  await c.stop();
  const idle=f.start(enable);
  const saved=await idle.call('handoff/save',draft);
  assert.equal(saved.status,'draft');
  assert.equal(saved.requestId,draft.requestId);
  assert.ok(saved.expires>Date.now());
  assert.equal(saved.characters,Array.from(draft.text).length);
  assert.equal((await idle.call('handoff/save',draft)).expires,saved.expires);
  assert.equal((await idle.call('operation/get',read)).status,'draft');
  await assert.rejects(idle.call('handoff/restore',draft),fails('missing'));
  assert.equal((await idle.call('runtime/list')).adapters.filter(x=>x.loaded).length,0);
  assert.deepEqual(f.read('claude-calls'),[]);
  await idle.stop();
  for(const name of fs.readdirSync(f.state)){
    const file=path.join(f.state,name);
    if(fs.statSync(file).isFile())assert.equal(fs.readFileSync(file).includes(draft.text),false);
  }
  assert.equal(JSON.stringify(saved).includes(draft.text),false);
  const first=await open(f,draft);
  const stale=await first.call('handoff/restore',draft);
  await first.stop();
  const second=await open(f,draft);
  await assert.rejects(second.call('handoff/confirm',confirmation(stale)),fails('stale'));
  const fresh=await second.call('handoff/restore',draft);
  assert.notEqual(fresh.token,stale.token);
  assert.equal(fresh.hash,saved.hash);
  assert.equal(fresh.requestId,draft.requestId);
  assert.equal(fresh.from,'codex');assert.equal(fresh.to,'claude');
  for(const change of [{confirmed:false},{requestId:'bypass'},{hash:'0'.repeat(64)}]){
    await assert.rejects(second.call('handoff/confirm',{...confirmation(fresh),...change}),fails('denied'));
  }
  assert.deepEqual(f.read('claude-calls'),[]);
  const other=await second.call('handoff/restore',draft);
  const replies=await Promise.allSettled([fresh,other].map(item=>second.call('handoff/confirm',confirmation(item))));
  assert.equal(replies.filter(r=>r.value?.status==='done').length,1);
  assert.equal(replies.filter(r=>r.status==='rejected').length,1);
  assert.equal(f.read('claude-calls').length,1);
  assert.equal((await second.call('operation/get',read)).status,'done');
  await assert.rejects(second.call('handoff/restore',draft),fails('stale'));
  await second.stop();
  const last=f.start(enable);
  assert.equal((await last.call('operation/get',read)).status,'done');
  await assert.rejects(last.call('handoff/save',draft),fails('stale'));
  assert.equal(f.read('claude-calls').length,1);
  await last.stop();
});
test('a stored draft is pinned to one request, selection, project and pair of native accounts',options,async t=>{
  const f=nativeFixture(t),{c,draft}=await prepare(f);
  await c.call('handoff/save',draft);
  for(const patch of [{text:'替换'},{text:draft.text+' '}]){
    for(const op of ['save','restore'])await assert.rejects(c.call('handoff/'+op,{...draft,...patch}),fails('conflict'));
  }
  for(const patch of [{from:draft.to},{to:draft.from},{source:'claude'},{target:'codex'},
    {write:true},{text:'\0'},{text:'😉'.repeat(16385)},{requestId:'from'}]){
    await assert.rejects(c.call('handoff/save',{...draft,...patch}));
  }
  await assert.rejects(c.call('handoff/restore',{...draft,requestId:'new'}),fails('stale'));
  await assert.rejects(c.call('turn/send',{source:draft.target,key:draft.to,requestId:draft.requestId,text:draft.text}),fails('conflict'));
  await c.stop();
  const different=path.join(f.home,'second');fs.mkdirSync(different);
  for(const client of [f.start(enable,{CODEX_HOME:different}),f.launch([runtime,'stdio','--workspace',different,'--enable','codex',...enable])]){
    await assert.rejects(client.call('handoff/save',draft));
    await assert.rejects(client.call('handoff/restore',draft));
    await client.stop();
  }
  assert.deepEqual(f.read('claude-calls'),[]);
});
test('discard, plugin revocation and expiry invalidate a previously prepared handoff',options,async t=>{
  const f=nativeFixture(t),{c,draft,read}=await prepare(f);
  await c.call('handoff/save',draft);
  const undo=await c.call('handoff/restore',draft);
  assert.equal((await c.call('handoff/discard',read)).status,'cancelled');
  await assert.rejects(c.call('handoff/confirm',confirmation(undo)),fails('stale'));
  await assert.rejects(c.call('handoff/save',draft),fails('stale'));
  for(const [key,ms] of [['old',-86400001],['future',86400001]]){
    const entry={...draft,requestId:key};
    await c.call('handoff/save',entry);
    const expiring=await c.call('handoff/restore',entry);
    inspect(f,db=>assert.equal(db.prepare("UPDATE operations SET updated=? WHERE status='draft'").run(Date.now()+ms).changes,1));
    await assert.rejects(c.call('handoff/confirm',confirmation(expiring)),fails('stale'));
    assert.equal((await c.call('operation/get',{...read,requestId:key})).status,'expired');
    await assert.rejects(c.call('handoff/restore',entry),fails('stale'));
  }
  const other={...draft,requestId:'disable'};
  await c.call('handoff/save',other);
  const offer=await c.call('handoff/restore',other);
  await c.call('adapter/disable',{source:'codex'});
  await assert.rejects(c.call('handoff/confirm',confirmation(offer)),fails('stale'));
  await assert.rejects(c.call('handoff/restore',other));
  assert.deepEqual(f.read('claude-calls'),[]);
  await c.stop();
});
test('a short remaining lifetime also bounds the approval and its cancellation is local',options,async t=>{
  const f=nativeFixture(t),{c,draft,read}=await prepare(f);
  await c.call('handoff/save',draft);
  const expires=Date.now()+45000;
  inspect(f,db=>db.prepare("UPDATE operations SET updated=? WHERE status='draft'").run(expires-86400000));
  const token=await c.call('handoff/restore',draft);
  assert.equal(token.expires,expires);
  assert.equal((await c.call('operation/get',read)).expires,expires);
  await c.call('handoff/cancel',{token:token.token});
  await assert.rejects(c.call('handoff/confirm',confirmation(token)),fails('stale'));
  const pending=await c.call('handoff/restore',draft);
  assert.equal(pending.expires,expires);
  const other=f.start(enable);
  assert.equal((await other.call('handoff/discard',read)).status,'cancelled');
  await assert.rejects(c.call('handoff/confirm',confirmation(pending)),fails('stale'));
  assert.deepEqual(f.read('claude-calls'),[]);
  await other.stop();await c.stop();
});
test('an exhausted SQLite writer wait does not save or dispatch a handoff',options,async t=>{
  const f=nativeFixture(t),{c,draft,read}=await prepare(f);
  const peer=new DatabaseSync(path.join(f.state,'sessions-v1.sqlite'));
  try{
    peer.exec('BEGIN IMMEDIATE');
    const start=performance.now();
    await assert.rejects(c.call('handoff/save',draft),fails('state'));
    assert.ok(performance.now()-start>=2900,'writer wait ended before the busy timeout');
    assert.equal(peer.prepare("SELECT count(*) AS n FROM operations WHERE kind='handoff'").get().n,0);
    peer.exec('ROLLBACK');
    await assert.rejects(c.call('operation/get',read),fails('missing'));
    assert.deepEqual(f.read('claude-calls'),[]);
    const saved=await c.call('handoff/save',draft);
    assert.equal(saved.status,'draft');
    assert.deepEqual(await c.call('handoff/save',draft),saved);
    assert.equal(peer.prepare("SELECT count(*) AS n FROM operations WHERE kind='handoff'").get().n,1);
    assert.equal(peer.prepare('PRAGMA integrity_check').get().integrity_check,'ok');
    assert.deepEqual(f.read('claude-calls'),[]);
  }finally{
    peer.close();
    await c.stop();
  }
});
test('drafts share a bounded reservation count, never occupy a closed worktree, and do not cross identities',options,async t=>{
  const f=nativeFixture(t),{c,draft,read}=await prepare(f);
  await c.stop();
  const writer=f.start(enable),reader=f.start(enable);
  const saving=Array.from({length:32},(_,i)=>({...draft,requestId:'q-'+i}));
  await Promise.all(saving.map((entry,i)=>(i%2?reader:writer).call('handoff/save',entry)));
  await assert.rejects(reader.call('handoff/save',draft),fails('overflow'));
  const key={...read,requestId:saving[0].requestId};
  await assert.rejects(writer.call('handoff/discard',{...key,source:'codex'}),fails('stale'));
  await writer.call('handoff/discard',key);
  await reader.call('handoff/save',draft);
  assert.equal((await reader.call('runtime/status')).projectBusy,false);
  assert.deepEqual(f.read('claude-calls'),[]);
  await writer.stop();await reader.stop();
});
test('an inconclusive native reply consumes the saved draft exactly once across restarts',options,async t=>{
  const f=nativeFixture(t),{c,draft,read}=await prepare(f);
  await c.call('handoff/save',draft);
  const item=await c.call('handoff/restore',draft);
  f.touch('claude-mismatch');
  await assert.rejects(c.call('handoff/confirm',confirmation(item)),fails('unknown'));
  assert.equal(f.read('claude-calls').length,1);
  await c.stop();
  const next=f.start(enable);
  assert.equal((await next.call('operation/get',read)).status,'unknown');
  await assert.rejects(next.call('handoff/restore',draft),fails('stale'));
  await assert.rejects(next.call('handoff/save',draft),fails('unknown'));
  await assert.rejects(next.call('handoff/discard',read),fails('stale'));
  assert.equal(f.read('claude-calls').length,1);
  await next.stop();
});
test('rejected authorization sends no selection and leaves a queryable decision',options,async t=>{
  const f=nativeFixture(t),{c,draft,read}=await prepare(f);
  await c.call('handoff/save',draft);
  const item=await c.call('handoff/restore',draft);
  f.touch('claude-logout');
  await assert.rejects(c.call('handoff/confirm',confirmation(item)),fails('login'));
  assert.equal((await c.call('operation/get',read)).status,'rejected');
  await assert.rejects(c.call('handoff/restore',draft),fails('stale'));
  assert.deepEqual(f.read('claude-calls'),[]);
  await c.stop();
});
test('private workspace denies durable handoff even for a valid pair',options,async t=>{
  const f=nativeFixture(t),{c,draft}=await prepare(f,['--private']);
  for(const op of ['save','restore'])await assert.rejects(c.call('handoff/'+op,draft),fails('private'));
  assert.deepEqual(f.read('claude-calls'),[]);
  await c.stop();
});
