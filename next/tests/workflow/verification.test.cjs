'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path');
const {createHash}=require('node:crypto');
const {fixture}=require('../fixture.cjs');
const {digest}=require('../../packages/protocol/index.cjs');
const {nonce,proof,Evidence}=require('../../services/workflow/contract.cjs');
const {parse}=require('../../services/workflow/cli.cjs');
const {configure,execute,matches}=require('../../services/workflow/verification.cjs');

const hash=body=>createHash('sha256').update(body).digest('hex');
const body="const {test}=require('node:test'),assert=require('node:assert/strict');\n";
const ok=body+"test('check private local label',()=>assert.equal(require('node:fs').readFileSync('demo.txt','utf8'),'approved'))";
const entry=()=>({spec:{role:'verify',run:nonce(),task:nonce(),head:'c'.repeat(40)},key:'crush1.'+digest(nonce()),
  actor:digest(nonce()),requestId:nonce()});
function evidence(ctx,record,decision='pass'){
  const e=new Evidence();
  e.append(JSON.stringify({decision,summary:'仅为执行者自述，未运行测试。',head:ctx.spec.head}));
  return e.finish(ctx,record);
}
function setup(t,code=ok){
  const {workspace:root,home}=fixture(t);
  const file=path.join(home,'local suite.test.cjs');
  fs.writeFileSync(file,code,{mode:0o600});
  fs.writeFileSync(path.join(root,'demo.txt'),'approved');
  const config=configure(root,{file,sha256:hash(code)}),ctx=entry();
  const run=(checkProject=()=>{})=>execute({root,config,...ctx,checkProject});
  return {root,file,config,ctx,run};
}
test('a locally pinned test suite is required and a task or CLI fragment cannot supply arbitrary arguments',t=>{
  const {root,file,config}=setup(t);
  const args=['lead','--workspace',root,'--project','demo','--repo','demo','--allow','codex','--public'];
  assert.equal(parse(args).tests,undefined);
  const valid=['--test-suite',file,'--test-sha256',config.sha256];
  assert.deepEqual(parse([...args,...valid]).tests,config);
  for(const extra of [['--test-suite',file],['--test-sha256',config.sha256],
    [...valid,...valid],[...valid,'--shell'],['--test-suite','foo.test.cjs','--test-sha256',config.sha256],
    ['--test-suite',file,'--test-sha256','0'.repeat(64)]])
    assert.throws(()=>parse([...args,...extra]));
  assert.throws(()=>parse(['status',...valid]));
  const inside=path.join(root,'local.test.cjs');
  fs.writeFileSync(inside,ok,{mode:0o600});
  assert.throws(()=>configure(root,{...config,file:inside}),{kind:'denied'});
  assert.throws(()=>configure(root,{...config,sha256:digest('other')}),{kind:'integrity'});
  assert.throws(()=>configure(root,{...config,command:'shell'}));
  if(process.platform!=='win32'){
    const link=file+'.test.cjs';
    fs.symlinkSync(file,link);
    assert.throws(()=>configure(root,{...config,file:link}),{kind:'denied'});
  }
});
test('only one real execution can mint a passing receipt, with no model or test output attached',async t=>{
  const {ctx,run}=setup(t);
  const at=Date.now();
  let checks=0;
  const record=await run(()=>checks++);
  assert.equal(checks,2);
  const receipt=evidence(ctx,record);
  const p=receipt.proof;
  assert.equal(p.decision,'pass');
  assert.equal(p.execution.exitCode,0);
  assert.equal(p.execution.passed,1);
  assert.equal(p.execution.suite,hash(ok));
  assert.equal(p.execution.command,'node:test-v1');
  assert.match(p.execution.artifact,/^[0-9a-f]{64}$/);
  assert.deepEqual(proof(p,ctx.spec.head),p);
  assert(matches(p,ctx.spec,ctx.requestId,at,Date.now()));
  assert(!JSON.stringify(receipt).match(/local label|仅为执行者自述|demo\.txt|\.test\.cjs/));
  assert.equal(evidence(ctx,record).proof.decision,'blocked');
  assert.equal(evidence(ctx,{...record}).proof.decision,'blocked');
  for(const change of [{run:nonce()},{task:nonce()},{head:'f'.repeat(40)},{role:'review'}])
    assert(!matches(p,{...ctx.spec,...change},ctx.requestId,at,Date.now()));
  assert(!matches(p,ctx.spec,nonce(),at,Date.now()));
  assert(!matches(p,ctx.spec,ctx.requestId,at,record.finished+600001));
  assert(!matches(p,ctx.spec,ctx.requestId,record.started+60001,record.finished+65000));
  assert(!matches(p,ctx.spec,ctx.requestId,at,at-10));
  for(const patch of [{attempt:nonce()},{command:'node'},{exitCode:1},{suite:hash('else')},{passed:0},
    {passed:2},{artifact:digest('forged')},{report:digest('other')},{log:'untrusted text'}])
    assert.throws(()=>proof({...p,execution:{...p.execution,...patch}},ctx.spec.head));
  for(const patch of [{session:digest('another')},{actor:digest('another')},{decision:'changes'}])
    assert.throws(()=>proof({...p,...patch},ctx.spec.head));
});
test('failed, empty, skipped, cancelled, forged stdout and failing process results cannot approve',async t=>{
  for(const src of [
    "test('failure',()=>assert.fail('expected'))",
    "test('skipped',t=>t.skip())",
    "test('real',()=>{});test.todo('later')",
    "test('cancelled',()=>new Promise(()=>{}))",
    "test('failed exit',()=>{process.exitCode=4})",
    "test('blocked write',()=>require('node:fs').writeFileSync('changed','no'))",
    "test('blocked subprocess',()=>require('node:child_process').execFileSync(process.execPath,['-v']))",
    "process.stdout.write(JSON.stringify({ok:true,passed:1,results:'f'.repeat(64)}))",
    "process.exit(0)", "test('large',()=>console.log('x'.repeat(1048577)))",
  ]){
    const {run,root}=setup(t,body+src);
    await assert.rejects(run(),undefined,src);
    assert.equal(fs.existsSync(path.join(root,'changed')),false);
  }
});
test('suite replacement, checkout drift and approval re-use cannot bless a different attempt',async t=>{
  const {file,run,ctx}=setup(t);
  let checks=0;
  await assert.rejects(run(()=>{if(++checks>1)throw Error('stale');}),/stale/);
  const record=await run();
  assert.equal(evidence({...ctx,requestId:nonce()},record).proof.decision,'blocked');
  fs.writeFileSync(file,body+"test('new',()=>{})");
  await assert.rejects(run(),{kind:'integrity'});
});
test('model changes and blocked still win even if the trusted tests have passed',async t=>{
  for(const decision of ['changes','blocked']){
    const {ctx,run}=setup(t);
    const p=evidence(ctx,await run(),decision).proof;
    assert.equal(p.decision,decision);
    assert.equal(p.execution,undefined);
  }
});
