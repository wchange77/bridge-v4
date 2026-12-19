'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const {pathToFileURL}=require('node:url');
const {stripTypeScriptTypes}=require('node:module');
const {fixture}=require('../fixture.cjs');

// Compile the actual desktop integration. Actions are sentinels, not git or rm.
const host=path.resolve(process.env.CINDY_SOURCE||path.join(__dirname,'../../.work/cindy-100'),
  'apps/desktop/src/main/localDb/crushFileClient.ts');
function prepare(t){
  const f=fixture(t);
  const mod=path.join(f.home,'guard.mjs');
  fs.writeFileSync(mod,'const __dirname=import.meta.dirname;\n'+stripTypeScriptTypes(fs.readFileSync(host,'utf8')),{flag:'wx'});
  const worker=path.join(path.dirname(host),'crushFileWorker.ts');
  fs.writeFileSync(path.join(f.home,'crushFileWorker.js'),stripTypeScriptTypes(fs.readFileSync(worker,'utf8')),{flag:'wx'});
  fs.mkdirSync(path.join(f.workspace,'sub'));
  const prelude=[
    "const assert=require('node:assert/strict'),path=require('node:path'),fs=require('node:fs');",
    'const {Journal}=require('+JSON.stringify(require.resolve('../../packages/session-core/index.cjs'))+');',
    'const {identity,workspace,scope}=require('+JSON.stringify(require.resolve('../../packages/session-core/identity.cjs'))+');',
    'const {digest}=require('+JSON.stringify(require.resolve('../../packages/protocol/index.cjs'))+');',
    'const meta='+JSON.stringify(require('../../adapters/codex/manifest.json'))+';',
    "const root=process.cwd(),sub=path.join(root,'sub'),owner=identity(meta),project=workspace(sub),bound=scope(owner,project,false);",
    "const key=owner.key('fixture-1');const action={kind:'send',key,bound,signature:digest(['qa']),requestId:'work-1'};",
    "const state=path.join(require('node:os').homedir(),'.crush-runtime');",
    'let count=0;const called=async()=>++count;const denied=/工作树/;',
    '(async()=>{',
    'const {withRuntimeGuard:guard,guardGitMutation:git,readRecentCodexThreads:recent}=await import('+JSON.stringify(pathToFileURL(mod).href)+');',
  ].join('\n');
  return (code,personal='1')=>{
    const r=f.run(prelude+'\n'+code+'\n})().catch(e=>{console.error(e);process.exitCode=1;});',[],
      {BRIDGE_PERSONAL_BUILD:personal});
    assert.equal(r.status,0,String(r.stderr).slice(0,850));
  };
}
test('desktop blocks worktree and multibox removal, quarantine moves and residual cleanup above an opening or active session',t=>{
  const run=prepare(t);
  run([
    'const db=new Journal(),open=db.pin(project);assert.ok(db.projectBusy(workspace(root)));',
    'await assert.rejects(guard(root,called),denied);open();',
    "assert.equal(db.claim(owner,project,'fixture-1'),key);",
    "await assert.rejects(git(['worktree','remove','--force','--force',root],root,called),denied);",
    "await assert.rejects(git(['-c','core.longpaths=true','multibox','remove','--wait','-f',root],root,called),denied);",
    "await assert.rejects(git(['worktree','move',root,root+'-quarantine'],root,called),denied);",
    "await assert.rejects(guard(sub,called),denied);assert.equal(count,0);",
    "assert.equal(await git(['status'],sub,called),1);",
    'db.release(key);assert.equal(db.projectBusy(workspace(root)),false);assert.equal(await guard(root,called),2);db.close();',
  ].join('\n'));
});
test('cleanup claims exclude opens across processes and release on failure, including before the first session',t=>{
  const run=prepare(t);
  run([
    "await assert.rejects(guard(root,async()=>{const db=new Journal();",
    "assert.throws(()=>db.pin(project),e=>e.kind==='occupied');",
    "assert.throws(()=>db.claim(owner,project,'fixture-1'),e=>e.kind==='occupied');",
    'assert.deepEqual(db.list(bound),[]);await assert.rejects(guard(root,called),denied);',
    "db.close();throw Error('synthetic');}),/synthetic/);",
    "const db=new Journal();db.claim(owner,project,'fixture-1');db.close();",
    'assert.equal(await guard(root,called),1);',
  ].join('\n'));
  run("await guard(root,async()=>process.exit(0));");
  run("const db=new Journal();db.claim(owner,project,'fixture-1');db.close();");
});
for(const mutation of [
  'DROP TABLE worktree_guards',
  'DROP TABLE operations',
  'PRAGMA user_version=0',
  'CREATE TRIGGER extra BEFORE INSERT ON worktree_guards BEGIN SELECT 1; END',
  'missing main file',
])test('desktop refuses worktree cleanup with damaged session state: '+mutation,t=>{
  const run=prepare(t);
  run([
    "new Journal().close();",
    "const file=path.join(state,'sessions-v1.sqlite');",
    mutation==='missing main file'?
      "fs.renameSync(file,file+'.original');":
      "const db=new (require('node:sqlite').DatabaseSync)(file);try{db.exec("+JSON.stringify(mutation)+");}finally{db.close();}",
    "const before=fs.existsSync(file)?fs.readFileSync(file):null;",
    "await assert.rejects(guard(root,called),denied);assert.equal(count,0);",
    "if(before)assert.ok(fs.readFileSync(file).equals(before));else assert.ok(!fs.existsSync(file));",
  ].join('\n'));
});

test('a crash during a native turn keeps the worktree protected until review, even without a desktop process',t=>{
  const run=prepare(t);
  run("const db=new Journal();db.claim(owner,project,'fixture-1');db.begin(action);process.exit(0);");
  run([
    'await assert.rejects(guard(root,called),denied);',
    'const db=new Journal();const snapshot=db.outcome(owner,key,false);assert.ok(snapshot.pending);',
    'await assert.rejects(guard(root,called),denied);',
    'assert.throws(()=>db.outcome(owner,key,false,snapshot.updated-1));',
    'await assert.rejects(guard(root,called),denied);assert.equal(count,0);',
    'db.outcome(owner,key,false,snapshot.updated);db.close();assert.equal(await guard(root,called),1);',
  ].join('\n'));
});
test('a competing ledger writer can release on the desktop event loop during a worktree claim',t=>{
  const run=prepare(t);
  run([
    "new Journal().close();",
    "const {DatabaseSync}=require('node:sqlite');",
    "const writer=new DatabaseSync(path.join(state,'sessions-v1.sqlite'));",
    "writer.exec('BEGIN IMMEDIATE');let held=true;",
    "const release=()=>{if(held){writer.exec('ROLLBACK');writer.close();held=false;}};",
    "const wake=setTimeout(release,60);",
    "try {await guard(root,async()=>{assert.equal(held,false);await called();});}",
    "finally {clearTimeout(wake);release();}",
    "assert.equal(count,1);",
  ].join('\n'));
});

test('does not mutate a directory substituted while its claim is pending',t=>{
  const run=prepare(t);
  run([
    "new Journal().close();",
    "const {DatabaseSync}=require('node:sqlite');",
    "const writer=new DatabaseSync(path.join(state,'sessions-v1.sqlite'));",
    "writer.exec('BEGIN IMMEDIATE');",
    "const pending=guard(sub,called);",
    "fs.renameSync(sub,sub+'-initial');fs.mkdirSync(sub);",
    "writer.exec('ROLLBACK');writer.close();",
    "await assert.rejects(pending,denied);assert.equal(count,0);",
    "assert.equal(await guard(sub,called),1);",
  ].join('\n'));
});

test('recent history reads only bounded public metadata and never creates a missing database',t=>{
  const run=prepare(t);
  run([
    "const {DatabaseSync}=require('node:sqlite');",
    "const file=path.join(root,'synthetic.sqlite');",
    "assert.deepEqual(await recent(file,2),[]);assert.equal(fs.existsSync(file),false);",
    "const db=new DatabaseSync(file);",
    "db.exec('CREATE TABLE threads (id TEXT, rollout_path TEXT, title TEXT, updated_at_ms INTEGER, archived INTEGER, body TEXT)');",
    "const insert=db.prepare('INSERT INTO threads VALUES (?,?,?,?,?,?)');",
    "for(let n=0;n<4;n++)insert.run(String(n),'synthetic-'+n,'Title '+n,n,n===3?1:0,'not part of the preview');",
    "db.close();const initial=fs.readFileSync(file);",
    "const rows=await recent(file,2);assert.deepEqual(rows.map(row=>row.id),['2','1']);",
    "assert.deepEqual(Object.keys(rows[0]).sort(),['archived','id','rollout_path','title','updated_at_ms']);",
    "for(const bad of [0,-1,1.2,301,Infinity])assert.deepEqual(await recent(file,bad),[]);",
    "assert.deepEqual(await recent(file,3,AbortSignal.abort()),[]);",
    "const owner=new AbortController();const pending=recent(file,1,owner.signal);owner.abort();",
    "assert.deepEqual(await pending,[]);assert.deepEqual(fs.readFileSync(file),initial);",
    "const link=path.join(root,'link.sqlite');fs.symlinkSync(file,link);assert.deepEqual(await recent(link,1),[]);",
    "assert.deepEqual(fs.readdirSync(root).sort(),['link.sqlite','sub','synthetic.sqlite']);",
  ].join('\n'));
});

test('a missing worker never grants a worktree operation or invents history',t=>{
  const run=prepare(t);
  run([
    "fs.renameSync(path.join(path.dirname(root),'crushFileWorker.js'),path.join(path.dirname(root),'offline.js'));",
    "await assert.rejects(guard(root,called),denied);assert.equal(count,0);",
    "assert.deepEqual(await recent(path.join(root,'test.sqlite'),4),[]);",
  ].join('\n'));
});

test('the desktop skips unrelated operations and refuses unsafe runtime storage',t=>{
  const run=prepare(t);
  run('assert.equal(await guard(root,called),1);assert.equal(fs.existsSync(state),false);','0');
  run([
    "assert.equal(await git(['diff','--','worktree','remove',root],root,called),1);",
    "assert.equal(fs.existsSync(state),false);fs.writeFileSync(state,'fixture');",
    "await assert.rejects(guard(root,called),denied);assert.equal(count,1);",
    "assert.equal(fs.readFileSync(state,'utf8'),'fixture');",
  ].join('\n'));
});
