'use strict';
const fs=require('node:fs'),path=require('node:path');
const {execFileSync}=require('node:child_process');
const assert=require('node:assert/strict');
const {syntheticCodex}=require('./vessel-fixture.cjs');
const {claude}=require('../native/driver-fixtures.cjs');

function result(text,actor,job){
  const fs=require('node:fs'),path=require('node:path');
  const home=process.env.HOME;
  const mode=flag=>fs.existsSync(path.join(home,flag));
  const head=/\n提交 ([a-f0-9]{40,64})\n/.exec(text)?.[1];
  if(!head||!text.includes('以下是本次公开需求'))throw Error('invalid task');
  if(actor==='claude'&&(!text.includes('diff --git')||!text.includes('fixture.md')||text.includes('only-codex-saw-this')))throw Error('review missing isolation');
  if(actor==='codex'&&text.startsWith('只在分配的工作树')){
    if(!path.basename(job.cwd).startsWith('work-')||job.sandboxPolicy.type!=='workspaceWrite'||
       job.sandboxPolicy.writableRoots.length!==1||job.sandboxPolicy.writableRoots[0]!==job.cwd)
      throw Error('wrong directory');
    fs.appendFileSync(path.join(job.cwd,'fixture.md'),'changed in worktree\n');
  }
  if(mode('fail-turn'))process.exit(41);
  if(mode('bad-json'))return 'unstructured answer';
  if(mode('bad-size'))return 'x'.repeat(33000);
  return JSON.stringify({head:mode('bad-head')?'0'.repeat(40):head,
    decision:mode('changes')?'changes':'pass',
    summary:mode('self-release')?'未运行任何测试，仅报告通过。':actor==='codex'?'checked only-codex-saw-this':'reviewed isolated change'});
}
// Operator-owned, untracked suite outside the public checkout. Neither the
// fixture model nor the sender can supply its contents through a task.
function suite(home,pass=true){
  const {createHash}=require('node:crypto');
  const file=path.join(home,'public.test.cjs');
  const body="const {test}=require('node:test'),assert=require('node:assert/strict');\n"+
    "test('local case name',()=>assert.equal(require('node:fs').readFileSync('fixture.md','utf8').includes('workflow sample'),"+pass+"));\n";
  if(!fs.existsSync(file))fs.writeFileSync(file,body,{mode:0o600,flag:'wx'});
  assert.equal(fs.readFileSync(file,'utf8'),body);
  return {file,sha256:createHash('sha256').update(body).digest('hex')};
}
function codexBody(){
  const body=syntheticCodex().replace("delta:'ok '+p.model","delta:("+result.toString()+")(text,'codex',p)")
    .replace("if(text==='hold')","if(fs.existsSync(home+'/hold-workflow'))");
  assert(body.includes('only-codex-saw-this')&&body.includes('hold-workflow'));
  return body;
}
function claudeBody(){
  const body=claude.toString().replace("result:'claude success'","result:("+result.toString()+")(text,'claude')");
  assert(body.includes('only-codex-saw-this'));
  return '('+body+')()';
}
function engines(peer){
  peer.executable('codex',codexBody());
  peer.executable('claude',claudeBody());
}
function git(root,env,...args){
  const old=process.umask(0o077);
  try{
    return execFileSync('git',['-c','user.email=fixture@example.invalid','-c','user.name=Fixture',
      '-c','commit.gpgsign=false','-c','core.hooksPath=/dev/null','-c','core.autocrlf=false',...args],
      {cwd:root,env:{...env,GIT_CONFIG_NOSYSTEM:'1',GIT_CONFIG_GLOBAL:'/dev/null',
        GIT_ALLOW_PROTOCOL:'',GIT_AUTHOR_DATE:'2026-01-15T10:00:00Z',GIT_COMMITTER_DATE:'2026-01-15T10:00:00Z'},
        stdio:['ignore','pipe','pipe'],encoding:'utf8',timeout:5000}).trim();
  }finally{process.umask(old);}
}
function repository({workspace,env}){
  const call=(...args)=>git(workspace,env,...args);
  call('init','-q','-b','main');
  for(const text of ['fixture','workflow sample']){
    fs.appendFileSync(path.join(workspace,'fixture.md'),text+'\n');
    call('add','--','fixture.md');
    call('commit','-qm',text);
  }
  return call('rev-parse','HEAD');
}

const plan={text:'请检查这次公开修改，报告验证结果。',worker:'local-codex',mode:'single',
  reviewer:'',checks:[],order:'parallel',gate:false,edit:false};
const cross={...plan,reviewer:'local-claude',mode:'cross'};
module.exports={codexBody,claudeBody,engines,git,repository,plan,cross,suite};
