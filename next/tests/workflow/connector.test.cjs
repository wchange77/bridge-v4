'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const path=require('node:path');
const {execFileSync}=require('node:child_process');
const {fixture}=require('../fixture.cjs');
const {engines,repository,plan}=require('../cross-device/workflow-fixture.cjs');
const version=require('../../cindy/version.json').agents;
const root=path.resolve(__dirname,'../../out');

// The disposable CLI records only fixed identifiers in its own QA home.
// Dropping its acknowledgement must never result in a second dispatch.
function fakeOrca(){
  const fs=require('node:fs'),path=require('node:path'),assert=require('node:assert/strict');
  const home=process.env.HOME;
  const args=process.argv.slice(2);
  assert.equal(args.pop(),'--json');
  assert(!args.some(x=>x.includes('public goal marker')||/only-codex|inject|terminal (?:read|send)/i.test(x)));
  const name=args.shift();
  if(name==='agent-context'){
    const list=[
      ['worktree current'],['orchestration run-show','id'],
      ['orchestration task-create','run','from','spec'],['orchestration task-list','run'],
      ['orchestration dispatch','task','run','to','from','dry-run'],['orchestration dispatch-show','task'],
    ];
    return console.log(JSON.stringify({schemaVersion:1,commandCount:list.length,commands:list.map(([command,...flags])=>
      ({command,flags:[...flags,'json'],argumentMode:'parsed'}))}));
  }
  const command=name+' '+args.shift();
  const arg=key=>args[args.indexOf('--'+key)+1];
  const files=file=>path.join(home,file);
  const read=file=>JSON.parse(fs.readFileSync(files(file)));
  const create=(file,data)=>fs.writeFileSync(files(file),JSON.stringify(data),{flag:'wx'});
  const sent=fs.existsSync(files('sent'));
  const task=()=>read('task');
  const ack=result=>console.log(JSON.stringify({ok:true,result,_meta:{runtimeId:'runtime-1'}}));
  switch(command){
    case 'worktree current':return ack({worktree:{path:process.cwd()}});
    case 'orchestration run-show':
      assert.equal(arg('id'),'public-1');return ack({run:{id:'public-1',consumer_generation:4}});
    case 'orchestration task-create':{
      assert.equal(arg('from'),'lead');
      const spec=arg('spec');
      assert(spec.startsWith('Crush review v1\n'));
      create('task',{id:'work-1',status:'ready',spec});
      return ack({task:task()});
    }
    case 'orchestration dispatch':{
      assert.equal(arg('run'),'public-1');assert.equal(arg('to'),'worker');assert.equal(arg('from'),'lead');
      assert.equal(arg('task'),task().id);
      if(args.includes('--dry-run')){create('dry',true);return ack({dryRun:true});}
      assert(read('dry'));
      create('sent',{id:'dispatch-1',task_id:'work-1',run_id:'public-1'});
      process.exit(19);
      break;
    }
    case 'orchestration task-list':{
      assert(sent);
      const report={decision:'pass',head:task().spec.split('\n')[4],summary:'checked this exact public commit'};
      return ack({runId:'public-1',tasks:[{...task(),status:'completed',dispatch_id:'dispatch-1',
        assignee_handle:'worker',result:JSON.stringify(report)}]});
    }
    case 'orchestration dispatch-show':assert(sent);return ack({dispatch:read('sent')});
    default:throw Error('unsupported command');
  }
}

async function client(){
  const {spawn}=require('node:child_process');
  const {once}=require('node:events');
  const fs=require('node:fs'),assert=require('node:assert/strict'),path=require('node:path');
  const wait=require('node:timers/promises').setTimeout;
  const [addon,base,engine,raw,head]=process.argv.slice(1);
  const {workflowCall}=require(base+'/plugins/vessel/bridge-vessel/node/vessel.cjs');
  const call=q=>workflowCall(q,()=>true);
  const status=()=>call({op:'status'});
  const plan=JSON.parse(raw);
  const change=async(action,fields={})=>{
    const draft=await call({op:'prepare',action,expected:(await status()).latest,...fields});
    return call({op:'confirm',token:draft.token,hash:draft.hash});
  };
  async function withLead(file,args,fn){
    const child=spawn(process.execPath,[file,'lead','--public','--project','demo','--repo','demo',
      '--workspace',process.cwd(),'--allow','codex',...args],{stdio:['ignore','pipe','pipe']});
    const end=once(child,'exit');
    let ready=false;
    child.stderr.resume();
    child.stdout.on('data',s=>{if(s.toString().includes('"ready"'))ready=true;});
    try{
      for(let n=0;n<250&&!ready&&child.exitCode===null;n++)await wait(40);
      assert(ready);
      await fn();
    }finally{
      if(child.exitCode===null)child.kill('SIGINT');
      const [code]=await end;
      assert.equal(code,0);
    }
    await assert.rejects(status());
  }
  async function until(predicate){
    const start=Date.now();
    do{
      const {run}=await status();
      if(predicate(run))return run;
      await wait(120);
    }while(Date.now()-start<27000);
    throw Error('workflow timeout');
  }
  let original;
  await withLead(addon+'/orca.cjs',['--orca-run','public-1','--orca-from','lead','--orca-to','worker','--orca-bin',engine],async()=>{
    const available=await call({op:'discover'});
    assert(available.targets.some(h=>h.external&&h.ready));
    assert.deepEqual(available.recommended,{worker:'local-codex',checks:[],reviewer:''});
    original=(await change('start',{plan:{...plan,text:'public goal marker',checks:['orca-review']}})).run.id;
    const observed=await until(r=>r.state==='unknown'||r.state==='manual');
    if(observed.state==='unknown')await call({op:'reconcile',expected:(await status()).latest});
    const run=await until(r=>r.state==='manual');
    assert.equal(run.id,original);
    const review=run.tasks[1];
    assert.equal(review.attempts.length,1);
    assert.equal(review.attempts[0].proof.head,head);
    assert.equal(review.attempts[0].external.dispatch,'dispatch-1');
    assert.equal(review.attempts[0].summary,'checked this exact public commit');
    assert.equal(review.canRetry,false);
    assert.equal((await change('accept')).run.state,'done');
  });
  await withLead(base+'/workflow.cjs',[],async()=>{
    assert.equal((await status()).run.id,original);
    assert(!(await call({op:'discover'})).targets.some(h=>h.external));
    await change('start',{plan});
    const result=await until(r=>r.state==='done');
    assert.notEqual(result.id,original);
    assert.equal(result.tasks.length,1);
    assert.equal((await call({op:'status',id:original})).run.state,'done');
  });
  const turns=fs.readFileSync(path.join(process.env.HOME,'calls'),'utf8').split('\n').filter(s=>s.startsWith('turn/start '));
  assert.equal(turns.length,2);
}

test('packaged Orca adapter recovers the one dispatch, requires manual acceptance and detaches cleanly',
  {skip:process.platform==='win32'?'POSIX synthetic executable':false,timeout:85000},t=>{
    const f=fixture(t);engines(f);
    const head=repository(f);
    f.executable('orca-demo','('+fakeOrca.toString()+')()');
    const code='('+client.toString()+')().catch(e=>{console.error(e);process.exitCode=1;})';
    const output=execFileSync(process.execPath,['--no-warnings','-e',code,path.join(root,'orca-'+version),
      path.join(root,'workflow-'+version),path.join(f.bin,'orca-demo'),JSON.stringify(plan),head],
      {cwd:f.workspace,env:f.env,encoding:'utf8',timeout:78000,stdio:['ignore','pipe','pipe']});
    assert.equal(output,'');
  });
