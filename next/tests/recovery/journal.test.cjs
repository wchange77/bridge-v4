'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const {once}=require('node:events');
const {fixture}=require('../fixture.cjs');
const prelude=[
  "const assert=require('node:assert/strict');",
  'const {Journal}=require('+JSON.stringify(require.resolve('../../packages/session-core/index.cjs'))+');',
  'const {identity,workspace,scope}=require('+JSON.stringify(require.resolve('../../packages/session-core/identity.cjs'))+');',
  'const {digest,check}=require('+JSON.stringify(require.resolve('../../packages/protocol/index.cjs'))+');',
  'const meta='+JSON.stringify(require('../../adapters/codex/manifest.json'))+';',
  "const owner=identity(meta),project=workspace(process.cwd()),bound=scope(owner,project,false);",
  "const key=owner.key('fixture-1');const action={kind:'send',key,bound,signature:digest(['synthetic private prompt']),requestId:'operation-001'};",
].join('\n');
function run(f,script){
  const r=f.run(prelude+script);
  assert.equal(r.status,0,String(r.stderr).slice(0,600));
  return r.stdout.trim();
}
test('separate processes contend for a native thread, never for a different profile',{timeout:16000},async t=>{
  const f=fixture(t);
  const other=f.child(['-e',prelude+"const j=new Journal();j.claim(owner,project,'fixture-1');console.log('held');setInterval(()=>{},1000)"]);
  assert.match(String((await once(other.stdout,'data'))[0]),/held/);
  run(f,[
    'const j=new Journal();assert.ok(j.projectBusy(project));',
    "assert.throws(()=>j.claim(owner,project,'fixture-1'),e=>e.kind==='occupied');",
    "assert.throws(()=>j.claim(owner,project,'fixture-1',true),e=>e.kind==='mismatch');",
    "const b=identity(meta,{CODEX_HOME:process.cwd()});assert.notEqual(key,j.claim(b,project,'fixture-1'));",
    "assert.equal(j.list(bound).length,1);assert.equal(j.list(bound)[0].owned,false);j.close();"
  ].join('\n'));
  const exit=once(other,'exit');other.kill('SIGKILL');await exit;
  run(f,"const j=new Journal();assert.equal(j.projectBusy(project),false);j.claim(owner,project,'fixture-1');j.close()");
});
test('lost sender requires review, same operation is never dispatched again after a restart',t=>{
  const f=fixture(t);
  run(f,"const j=new Journal();j.claim(owner,project,'fixture-1');j.begin(action);process.exit(0)");
  run(f,[
    'const j=new Journal();',
    "assert.throws(()=>j.claim(owner,project,'fixture-1'),e=>e.kind==='unknown');",
    "assert.equal(j.find(action.requestId,bound).status,'unknown');assert.ok(j.projectBusy(project));",
    "assert.equal(j.begin(action).duplicate,true);",
    "assert.throws(()=>j.review(key,bound,false));assert.throws(()=>j.review(key,'other',true));",
    "j.review(key,bound,true,j.resolve(key,bound).updated);assert.equal(j.projectBusy(project),false);j.claim(owner,project,'fixture-1');",
    "assert.equal(j.begin(action).status,'reviewed');",
    "assert.throws(()=>j.begin({...action,signature:digest('other content')}),e=>e.kind==='conflict');",
    "j.begin({...action,requestId:'q2'});assert.throws(()=>j.begin({...action,requestId:'q3'}),e=>e.kind==='occupied');",
    "j.finish('q2','done');j.close()"
  ].join('\n'));
  run(f,"const j=new Journal();assert.equal(j.begin({...action,requestId:'q2'}).status,'done');j.close()");
  for(const name of fs.readdirSync(f.state)){
    const bytes=fs.readFileSync(path.join(f.state,name));
    for(const value of ['synthetic private prompt','operation-001',f.home])assert.ok(!bytes.includes(value));
  }
});
test('failed profile recheck inside review leaves the original revision and quarantine intact',t=>{
  const f=fixture(t);
  run(f,[
    "const j=new Journal();j.claim(owner,project,'fixture-1');j.begin(action);j.finish(action.requestId,'unknown');j.release(key);",
    "const stamp=j.resolve(key,bound).updated;let calls=0;",
    "const refuse=()=>{calls++;check(false,'mismatch');};",
    "assert.throws(()=>j.outcome(owner,key,false,stamp,refuse),e=>e.kind==='mismatch');",
    "assert.equal(calls,1);assert.equal(j.resolve(key,bound).updated,stamp);",
    "assert.equal(j.find(action.requestId,bound).status,'unknown');assert.equal(j.projectBusy(project),true);",
    "assert.throws(()=>j.review(key,bound,true,stamp,refuse),e=>e.kind==='mismatch');assert.equal(calls,2);",
    "j.review(key,bound,true,stamp,()=>{calls++;});assert.equal(calls,3);assert.equal(j.find(action.requestId,bound).status,'reviewed');j.close();",
  ].join('\n'));
});
test('review needs a fresh revision even for consecutive failures in one clock tick',t=>{
  const f=fixture(t);
  run(f,[
    "const j=new Journal();Date.now=()=>1800000000000;",
    "function fail(requestId){j.claim(owner,project,'fixture-1');j.begin({...action,requestId});j.finish(requestId,'unknown');j.release(key);return j.resolve(key,bound).updated;}",
    "const before=fail('first');j.review(key,bound,true,before);",
    "const after=fail('second');assert.ok(after>before);",
    "assert.throws(()=>j.review(key,bound,true,before),e=>e.kind==='stale');",
    "assert.throws(()=>j.review(key,bound,true),e=>e.kind==='stale');",
    "assert.equal(j.projectBusy(project),true);j.review(key,bound,true,after);j.close();",
  ].join('\n'));
});
for(const [condition,mutation] of [
  ['missing operation history','DROP TABLE operations'],
  ['missing reservation','DROP TABLE reservations'],
  ['incompatible operation fields','ALTER TABLE operations RENAME COLUMN signature TO tag'],
  ['unknown schema version','PRAGMA user_version=2'],
  ['lost version on a nonempty database','PRAGMA user_version=0'],
  ['unexpected write rule','CREATE TRIGGER extra BEFORE DELETE ON operations BEGIN SELECT 1; END'],
]){
  test('reopening after partial restore refuses '+condition+' without changing the ledger',t=>{
    const f=fixture(t);
    run(f,"const j=new Journal();j.claim(owner,project,'fixture-1');j.begin(action);j.finish(action.requestId,'done');j.close()");
    const file=path.join(f.state,'sessions-v1.sqlite');
    const {DatabaseSync}=require('node:sqlite');
    const db=new DatabaseSync(file);
    try{db.exec(mutation);}finally{db.close();}
    const before=fs.readFileSync(file);
    const result=f.run(prelude+"assert.throws(()=>new Journal(),e=>e.kind==='state')");
    assert.equal(result.status,0,'unexpectedly opened '+condition);
    assert.ok(fs.readFileSync(file).equals(before),'rejected state must stay byte-identical');
  });
}
test('a clean reopen preserves completed receipts without a schema write',t=>{
  const f=fixture(t);
  run(f,"const j=new Journal();j.claim(owner,project,'fixture-1');j.begin(action);j.finish(action.requestId,'done');j.close()");
  const file=path.join(f.state,'sessions-v1.sqlite');
  const before=fs.readFileSync(file);
  run(f,"const j=new Journal();assert.equal(j.find(action.requestId,bound).status,'done');j.close()");
  assert.ok(fs.readFileSync(file).equals(before),'clean open changed the ledger');
});
test('state symlinks, invalid profile and a replaced worktree refuse access',t=>{
  const f=fixture(t);
  run(f,"assert.throws(()=>identity(meta,{CODEX_HOME:'relative'}));const j=new Journal();j.claim(owner,project,'fixture-1');j.close()");
  fs.renameSync(f.workspace,path.join(f.home,'original'));
  fs.mkdirSync(f.workspace);
  run(f,"const j=new Journal();assert.throws(()=>j.claim(owner,project,'fixture-1'),e=>e.kind==='mismatch');j.close()");
  if(process.platform==='win32')return;
  const db=path.join(f.state,'sessions-v1.sqlite');
  fs.renameSync(db,db+'.original');
  fs.symlinkSync(db+'.original',db);
  run(f,"assert.throws(()=>new Journal(),e=>e.kind==='state')");
  fs.renameSync(f.state,f.state+'.original');
  fs.symlinkSync(f.state+'.original',f.state);
  run(f,"assert.throws(()=>new Journal(),e=>e.kind==='state')");
});
