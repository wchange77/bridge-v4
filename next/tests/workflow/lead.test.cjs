'use strict';
const {test}=require('node:test');
const {execFileSync}=require('node:child_process');
const assert=require('node:assert/strict');
const path=require('node:path');
const {fixture}=require('../fixture.cjs');
const {engines,repository}=require('../cross-device/workflow-fixture.cjs');
const bundle=path.resolve(process.env.CRUSH_WORKFLOW_BUNDLE||
  path.join(__dirname,'../../out/workflow-'+require('../../cindy/version.json').agents));

function isolated(name,exercise){
  test(name,{skip:process.platform==='win32'?'POSIX native fixtures':false,timeout:65000},t=>{
    const f=fixture(t);
    engines(f);
    const head=repository(f);
    const script='('+scenario.toString()+')('+exercise.toString()+').catch(e=>{console.error(e);process.exitCode=1;})';
    execFileSync(process.execPath,['--no-warnings','-e',script,bundle,require.resolve('../cross-device/workflow-fixture.cjs'),head],
      {cwd:f.workspace,env:f.env,stdio:['ignore','pipe','pipe'],encoding:'utf8',timeout:55000,maxBuffer:32768});
  });
}
async function scenario(exercise){
  const assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path');
  const [bundle,helper,head]=process.argv.slice(1);
  const {git:run,plan,cross}=require(helper);
  const at=(...parts)=>path.join(bundle,...parts);
  const {Lead}=require(at('services/workflow/lead.cjs'));
  const {catalog,driver}=require(at('adapters/index.cjs'));
  const root=process.cwd();
  const options={root,publicOnly:true,project:'demo',repo:'demo',allow:['codex','claude'],reviewDiff:true,
    allowEdits:true,catalog,driver,automatic:false};
  let lead=new Lead(options);
  const call=(input,current=()=>true)=>lead.handle(input,current);
  const status=id=>call({op:'status',...(id?{id}:{})});
  const prepare=async(action,fields={})=>call({op:'prepare',expected:(await status()).latest,action,...fields});
  const confirm=({token,hash})=>call({op:'confirm',token,hash});
  const act=async(action,fields)=>confirm(await prepare(action,fields));
  const start=(overrides={})=>act('start',{plan:{...plan,...overrides}});
  const step=async(force=true)=>{lead.tick(force);await lead.idle();return (await status()).run;};
  const toggle=(name,on=true)=>{
    const file=path.join(process.env.HOME,name);
    if(on)fs.writeFileSync(file,'',{mode:0o600});
    else fs.unlinkSync(file);
  };
  const log=(file='calls')=>{
    try{return fs.readFileSync(path.join(process.env.HOME,file),'utf8').trim().split('\n');}
    catch(e){if(e.code==='ENOENT')return [];throw e;}
  };
  const turns=()=>log().filter(row=>row.startsWith('turn/start'));
  const git=(dir,...args)=>run(dir,process.env,...args);
  const restart=async()=>{await lead.close();lead=new Lead(options);};
  try{await exercise({assert,fs,path,root,git,head,turns,log,toggle,plan,cross,options,call,status,
    at,prepare,confirm,act,start,step,restart,Lead,agent:()=>lead});}
  finally{await lead.close();}
}

isolated('a single owner controls fresh sessions, a gate and an isolated cross-provider review',
  async({assert,turns,call,status,head,log,start,step,act,cross,options,Lead})=>{
    assert.throws(()=>new Lead(options),{kind:'occupied'});
    const available=await call({op:'discover',mode:'cross'});
    assert.equal(available.dirty,false);
    assert.equal(available.head,head);
    assert.deepEqual(available.targets.map(t=>t.ready),[true,true]);
    assert.deepEqual(available.recommended,{worker:'local-codex',reviewer:'local-claude',checks:[]});
    assert.equal((await status()).run,null);
    const planned=await start({...cross,gate:true});
    assert.equal(planned.run.state,'running');
    assert.equal(turns().length,0);
    const held=await step();
    assert.equal(held.state,'gate',JSON.stringify(held.tasks));
    assert.equal((await step()).revision,held.revision);
    assert.equal(turns().length,1);
    assert.equal(log('claude-calls').length,0);
    await act('gate');
    const done=await step();
    assert.equal(done.state,'done',JSON.stringify(done.tasks));
    const [a,b]=done.tasks.map(t=>t.attempts[0]);
    assert.equal(a.proof.head,head);
    assert.equal(b.proof.head,head);
    assert.notEqual(a.proof.session,b.proof.session);
    assert.notEqual(a.proof.actor,b.proof.actor);
    assert.equal(b.summary,'reviewed isolated change');
    assert.equal(log('claude-calls').length,1);
    assert.equal((await step()).state,'done');
    assert.equal(log('claude-calls').length,1);
    assert(!JSON.stringify(done.tasks.map(t=>t.target)).includes('actor'));
  });

isolated('a model claiming pass on the correct commit cannot complete a verification without running tests',
  async({assert,toggle,start,step,head})=>{
    toggle('self-release');
    await start({checks:['local-claude']});
    const analyzed=await step();
    assert.equal(analyzed.tasks[0].status,'done');
    assert.equal(analyzed.tasks[0].attempts[0].summary,'未运行任何测试，仅报告通过。');
    const result=await step();
    const task=result.tasks[1];
    assert.equal(task.role,'verify');
    assert.equal(task.attempts[0].head,head);
    assert.equal(result.state,'blocked');
    assert.equal(task.status,'rejected');
    assert.equal(task.attempts[0].issue,'missing');
    assert.equal(task.attempts[0].started,false);
    assert.equal((await step()).state,'blocked');
  });

isolated('verified execution is pinned outside the checkout and a failed or replaced suite cannot pass',
  async({assert,toggle,start,step,head,fs,path,options,restart,status,log})=>{
    const file=path.join(process.env.HOME,'approved.test.cjs');
    const configure=async value=>{
      const code="require('node:test')('secret case name',()=>require('node:assert/strict').equal(require('node:fs').readFileSync('fixture.md','utf8').includes('workflow sample'),"+value+"))";
      fs.writeFileSync(file,code,{mode:0o600});
      options.tests={file,sha256:require('node:crypto').createHash('sha256').update(code).digest('hex')};
      await restart();
    };
    toggle('self-release');
    await configure('true');
    const planned=await start({checks:['local-claude']});
    assert.equal(planned.run.tasks[1].target.testSuite,options.tests.sha256);
    await step();
    const complete=await step();
    assert.equal(complete.state,'done',JSON.stringify(complete.tasks[1]));
    const task=complete.tasks[1],attempt=task.attempts[0],e=attempt.proof.execution;
    assert.equal(e.run,complete.id);assert.equal(e.task,task.id);assert.equal(e.attempt,attempt.id);
    assert.equal(e.head,head);assert.equal(e.suite,options.tests.sha256);
    assert.equal(e.passed,1);assert.equal(e.exitCode,0);
    assert(!JSON.stringify(complete).includes('secret case name'));
    await restart();
    assert.deepEqual((await status()).run.tasks[1].attempts[0].proof,attempt.proof);
    assert.equal((await step()).state,'done');
    assert.equal(log('claude-calls').length,1);
    await configure('false');
    await start({checks:['local-claude']});await step();
    const failed=await step();
    assert.equal(failed.state,'blocked');
    assert.equal(failed.tasks[1].attempts[0].proof.decision,'blocked');
    assert.equal(failed.tasks[1].attempts[0].proof.execution,undefined);
    assert.equal(failed.tasks[1].canRetry,false);
    assert.equal((await step()).state,'blocked');
    assert.equal(log('claude-calls').length,2);
    await configure('true');
    await start({checks:['local-claude']});await step();
    fs.writeFileSync(file,'process.exit(0)');
    assert.equal((await step()).state,'blocked');
    assert.equal((await step()).tasks[1].canRetry,false);
  });

isolated('two clicks, a stale plan, a cancelled dialog and a withdrawn connection cannot create a second run',
  async({assert,turns,call,status,prepare,confirm,step,plan})=>{
    const a=await prepare('start',{plan}),b=await prepare('start',{plan});
    await assert.rejects(call({op:'confirm',token:a.token,hash:'d'.repeat(64)}),{kind:'stale'});
    await assert.rejects(call({op:'confirm',token:a.token,hash:a.hash},()=>false),{kind:'denied'});
    await call({op:'cancel',token:a.token,hash:a.hash});
    await assert.rejects(confirm(a),{kind:'stale'});
    assert.equal((await status()).run,null);
    const c=await prepare('start',{plan});
    await confirm(b);
    await assert.rejects(confirm(b),{kind:'stale'});
    await assert.rejects(confirm(c),{kind:'stale'});
    await assert.rejects(prepare('start',{plan}),{kind:'occupied'});
    await Promise.all([step(),step()]);
    assert.equal(turns().length,1);
    assert.equal((await status()).history.length,1);
    await assert.rejects(call({op:'prepare',action:'stop',expected:null}),{kind:'invalid'});
    await assert.rejects(call({op:'start',plan}),{kind:'unsupported'});
  });

isolated('pause and coordinator restart cannot launch waiting work, resume is explicit and a supplement keeps prior results',
  async({assert,start,cross,call,status,act,restart,turns,log,plan,step})=>{
    const {latest}=await start(cross);
    await call({op:'pause',expected:latest});
    assert.equal((await step()).state,'paused');
    await act('resume');
    assert.equal((await step()).tasks[0].status,'done');
    await restart();
    const paused=await step();
    assert.equal(paused.state,'paused');
    assert.equal(log('claude-calls').length,0);
    await act('resume');
    const done=await step();
    assert.equal(done.state,'done');
    assert.equal(turns().length,1);
    const next=await act('supplement',{plan:{...plan,text:'复核边界条件'}});
    assert.equal(next.run.previous,done.id);
    assert(next.run.text.includes(plan.text)&&next.run.text.includes('复核边界条件'));
    assert.equal((await status(done.id)).run.state,'done');
    assert.equal((await step()).state,'done');
    assert.equal(turns().length,2);
  });

isolated('unstructured, oversized and wrong-commit output and requests for changes halt all dependants',
  async({assert,toggle,start,step,turns,log,cross,prepare})=>{
    for(const flag of ['bad-json','bad-size','bad-head','changes']){
      toggle(flag);
      await start(cross);
      const failed=await step();
      assert.equal(failed.state,'blocked');
      const task=failed.tasks[0];
      assert.equal(task.status,flag==='changes'?'changes':'blocked');
      assert.equal(task.canRetry,false);
      await assert.rejects(prepare('retry',{task:task.id,target:task.target.id}),{kind:'denied'});
      toggle(flag,false);
      await step();
    }
    assert.equal(log('claude-calls').length,0);
    assert.equal(turns().length,4);
  });

isolated('disconnect after send retains original receipt and never dispatches again, including after restart',
  async({assert,toggle,start,step,turns,act,cross,restart,prepare,plan})=>{
    toggle('fail-turn');
    await start(cross);
    const run=await step();
    assert.equal(run.state,'unknown',JSON.stringify(run.tasks));
    assert.equal(run.tasks[0].attempts[0].started,true);
    await restart();
    const recovered=await step();
    assert.equal(recovered.state,'unknown');
    assert.equal(recovered.tasks[0].attempts[0].id,run.tasks[0].attempts[0].id);
    await assert.rejects(prepare('retry',{task:run.tasks[0].id,target:'local-codex'}),{kind:'denied'});
    await assert.rejects(prepare('supplement',{plan}),{kind:'occupied'});
    assert.equal(turns().length,1);
    const parked=await act('archive');
    assert.equal(parked.run.state,'archived');
    assert.equal(parked.run.tasks[0].status,'unknown');
    await step();
    assert.equal(turns().length,1);
  });

isolated('a logged-out native profile never silently falls back, only a proven non-start can be retried',
  async({assert,toggle,start,step,turns,log,act})=>{
    await start();
    toggle('logout');
    const rejected=await step();
    assert.equal(rejected.state,'blocked');
    const task=rejected.tasks[0];
    assert.equal(task.canRetry,true);
    assert.equal(task.attempts[0].started,false);
    assert.equal(turns().length,0);
    assert.equal(log('claude-calls').length,0);
    toggle('logout',false);
    await act('retry',{task:task.id,target:task.target.id});
    const done=await step();
    assert.equal(done.state,'done');
    assert.deepEqual(done.tasks[0].attempts.map(a=>a.started),[false,true]);
    assert.equal(turns().length,1);
  });

isolated('a disabled service descriptor suspends new work, reactivation alone never resumes the graph',
  async({assert,options,restart,start,agent,act,status,turns,step})=>{
    let active=true;
    options.active=()=>active;
    await restart();
    await start();
    active=false;
    agent().tick(true);
    await agent().idle();
    await assert.rejects(status(),{kind:'denied'});
    assert.equal(turns().length,0);
    active=true;
    assert.equal((await step()).state,'paused');
    assert.equal(turns().length,0);
    await act('resume');
    assert.equal((await step()).state,'done');
    assert.equal(turns().length,1);
  });

isolated('ctime-only changes on a mounted index require identical inspections, changed contents still stop execution',
  async({assert,fs,path,root,git,start,turns,step,status})=>{
    const file=path.join(root,'.git','index'),stat=fs.statSync;
    let reads=0n,changed=false;
    fs.statSync=function(name,...args){
      const result=stat.call(this,name,...args);
      if(name===file&&args[0]?.bigint){
        result.ctimeNs+=++reads;
        if(changed)result.mtimeNs+=reads;
      }
      return result;
    };
    try{
      await start();
      assert(reads>=3n);
      assert.equal((await step()).state,'done');
      assert.equal(turns().length,1);
      changed=true;
      await assert.rejects(status(),{kind:'stale'});
      changed=false;
      git(root,'update-index','--skip-worktree','--','fixture.md');
      await assert.rejects(status(),{kind:'denied'});
      assert.equal(turns().length,1);
    }finally{fs.statSync=stat;}
  });

isolated('Git masks and repository-selected filters cannot masquerade as a verified checkout',
  async({assert,fs,path,root,git,call,start,step,status,turns,head})=>{
    const filename=path.join(root,'fixture.md');
    const pristine=fs.readFileSync(filename);
    for(const flag of ['assume-unchanged','skip-worktree']){
      git(root,'update-index','--'+flag,'--','fixture.md');
      fs.appendFileSync(filename,'local changes\n');
      assert.equal(git(root,'status','--porcelain'),'');
      await assert.rejects(call({op:'discover'}),{kind:'denied'});
      fs.writeFileSync(filename,pristine);
      git(root,'update-index','--no-'+flag,'--','fixture.md');
      assert.equal((await call({op:'discover'})).head,head);
    }
    git(root,'config','--local','filter.fixture.clean','false');
    await assert.rejects(call({op:'discover'}),{kind:'denied'});
    git(root,'config','--local','--unset','filter.fixture.clean');
    await start();
    git(root,'update-index','--assume-unchanged','--','fixture.md');
    await assert.rejects(step(),{kind:'denied'});
    assert.equal(turns().length,0);
    git(root,'update-index','--no-assume-unchanged','--','fixture.md');
    assert.equal((await status()).run.state,'stale');
    assert.equal((await step()).state,'stale');
  });

isolated('a dynamic private marker blocks even a previously approved checkout',
  async({assert,toggle,start,agent,turns,status})=>{
    await start();
    toggle('.crush-private');
    agent().tick(true);await agent().idle();
    await assert.rejects(status(),{kind:'private'});
    assert.equal(turns().length,0);
    toggle('.crush-private',false);
    assert.equal((await status()).run.state,'stale');
  });

isolated('unsupported modes, large or sensitive commits are never sent to a tool-free reviewer',
  async({assert,fs,path,git,root,start,step,log,turns})=>{
    const add=(file,data)=>fs.writeFileSync(path.join(root,file),data);
    const commit=()=>{git(root,'add','--all');git(root,'commit','-qm','fixture');};
    const rejected=async issue=>{
      await start({worker:'local-claude'});
      const result=await step();
      assert.equal(result.state,'blocked');
      const a=result.tasks[0].attempts[0];
      assert.equal(a.started,false);
      assert.equal(a.issue,issue);
    };
    add('token.md','public sample');commit();await rejected('private');
    add('file.md','"client_secret": "fixture"');commit();await rejected('private');
    add('long.md','A'.repeat(51000));commit();await rejected('unsupported');
    for(let i=0;i<25;i++)add('f'+i+'.md','small');
    commit();await rejected('unsupported');
    fs.symlinkSync('file.md',path.join(root,'other.md'));
    commit();await assert.rejects(start({worker:'local-claude'}),{kind:'denied'});
    assert.equal(log('claude-calls').length,0);assert.equal(turns().length,0);
  });

isolated('an explicit edit creates an independent retained tree and requires an exact new reviewed commit',
  async({assert,fs,path,root,head,git,start,step,act,prepare,confirm,turns,cross,status})=>{
    const original=fs.readFileSync('fixture.md','utf8');
    await start({...cross,edit:true});
    const pending=await step();
    assert.equal(pending.state,'commit',JSON.stringify(pending.tasks));
    const {tree}=await status();
    assert.equal(tree.dirty,true);
    assert.equal(tree.retained,true);
    assert.equal(tree.terminal,'unverified');
    assert.equal(fs.readFileSync('fixture.md','utf8'),original);
    assert.equal(git(root,'rev-parse','HEAD'),head);
    assert.match(turns()[0],/workspaceWrite/);
    const dir=path.join(process.env.HOME,'Crush Public','Worktrees',tree.name);
    assert.equal(fs.readFileSync(path.join(dir,'fixture.md'),'utf8'),original+'changed in worktree\n');
    await assert.rejects(prepare('commit'),{kind:'stale'});
    git(dir,'add','--','fixture.md');git(dir,'commit','-qm','reviewed');
    const newHead=git(dir,'rev-parse','HEAD');
    const first=await prepare('commit');
    fs.writeFileSync(path.join(dir,'untracked.md'),'do not remove');
    await assert.rejects(confirm(first),{kind:'stale'});
    fs.unlinkSync(path.join(dir,'untracked.md'));
    await act('commit');
    const reviewed=await step();
    assert.equal(reviewed.state,'done',JSON.stringify(reviewed.tasks));
    assert.equal(reviewed.head,newHead);
    assert.equal(reviewed.tasks[1].attempts[0].proof.head,newHead);
    assert.equal(git(root,'rev-parse','HEAD'),head);
    await start();
    assert(fs.existsSync(dir));
  });

isolated('a dirty or moved source invalidates confirmation and past approval without altering local changes',
  async({assert,fs,root,git,plan,start,prepare,confirm,status,step,turns})=>{
    const proposal=await prepare('start',{plan});
    fs.writeFileSync('own.md','untouched');
    await assert.rejects(confirm(proposal),{kind:'stale'});
    assert.equal((await status()).run,null);
    await assert.rejects(start(),{kind:'stale'});
    git(root,'add','--','own.md');git(root,'commit','-qm','another');
    await start();
    assert.equal((await step()).state,'done');
    fs.appendFileSync('own.md',' kept');
    assert.equal((await status()).run.state,'stale');
    assert.equal(turns().length,1);
    assert.equal(fs.readFileSync('own.md','utf8'),'untouched kept');
  });
