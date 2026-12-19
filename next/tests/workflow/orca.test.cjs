'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const path=require('node:path');
const {fixture}=require('../fixture.cjs');
const {connect,instructions}=require('../../services/orca/adapter.cjs');
const {schema,program}=require('../../services/orca/command.cjs');
const {parse}=require('../../services/orca/cli.cjs');
const {digest}=require('../../packages/protocol/index.cjs');
const {nonce}=require('../../services/workflow/contract.cjs');
const {build,record,first,reserve,phase,ready}=require('../../services/workflow/plan.cjs');
const {propose}=require('../../services/workflow/commands.cjs');

const head='7'.repeat(40);
const taskSpec=()=>({task:nonce(),run:nonce(),role:'verify',head});
function supported(){
  const listing=[
    ['worktree current'],['orchestration run-show','id'],['orchestration task-create','run','from','spec'],
    ['orchestration task-list','run'],['orchestration dispatch','run','task','to','from','dry-run'],
    ['orchestration dispatch-show','task'],
  ];
  return {schemaVersion:1,commandCount:listing.length,
    commands:listing.map(([command,...flags])=>({command,argumentMode:'parsed',flags:['json',...flags]}))};
}
function harness(t){
  const {workspace}=fixture(t);
  const config={root:workspace,run:'public-1',from:'lead',to:'worker'};
  const h={generation:1,runtime:digest('original'),dispatch:null,calls:[],worker:'worker',location:workspace};
  const cli={stamp:digest('test-cli'),send:async(command,args=[])=>{
    h.calls.push({command,args});
    const value=option=>args[args.indexOf('--'+option)+1];
    let data;
    switch(command){
      case 'agent-context':return schema(supported());
      case 'orchestration run-show':data={run:{id:'public-1',consumer_generation:h.generation}};break;
      case 'worktree current':data={worktree:{path:h.location}};break;
      case 'orchestration task-create':
        assert(!h.task);
        h.task={id:'task-1',spec:value('spec'),status:'ready'};
        data={task:h.task};break;
      case 'orchestration dispatch':
        assert.equal(value('run'),config.run);
        assert.equal(value('from'),config.from);
        assert.equal(value('to'),config.to);
        assert.equal(value('task'),h.task.id);
        if(args.includes('--dry-run')){data={dryRun:true};break;}
        assert(!h.dispatch);
        h.dispatch={id:'dispatch-1',run_id:'public-1',task_id:h.task.id};
        Object.assign(h.task,{dispatch_id:h.dispatch.id,assignee_handle:h.worker,status:'dispatched'});
        if(h.drop)throw Error('connection');
        data={dispatch:h.dispatch};break;
      case 'orchestration task-list':data={runId:config.run,tasks:[h.task]};break;
      case 'orchestration dispatch-show':data={dispatch:h.dispatch};break;
      default:throw Error('command not permitted');
    }
    return {runtime:h.runtime,data};
  }};
  const adapter=connect(config,cli);
  const spec=taskSpec();
  return {adapter,h,config,spec,async run(){
    const a={id:nonce(),target:await adapter.inspect(),started:false};
    const launch=async()=>{
      const receipt=await adapter.launch(a.target,a.id,spec,step=>{if(step==='start')a.started=true;});
      Object.assign(a,receipt);
    };
    return {a,launch,lookup:()=>adapter.lookup(a,spec)};
  }};
}
test('detect exactly the local CLI capabilities, reject retired and incomplete commands before mutation',()=>{
  assert.deepEqual(schema(supported()),{schema:1,commands:6});
  for(const change of [s=>s.schemaVersion=2,s=>s.commands.pop(),s=>s.commands[4].flags.pop(),
    s=>s.commands[0].summary='Retired: no effects',s=>s.commands[1].argumentMode='unknown']){
    const data=supported();change(data);
    assert.throws(()=>schema(data),{kind:'unsupported'});
  }
});
test('dispatch exactly once after dry run, do not expose the user story, terminal text, injection or retry arguments',async t=>{
  const {h,run,spec}=harness(t);
  const {a,launch,lookup}=await run();
  await launch();
  assert.equal(a.started,true);
  assert.equal((await lookup()).status,'running');
  Object.assign(h.task,{status:'completed',result:JSON.stringify({head,decision:'pass',summary:'public commit verified'})});
  const completed=await lookup();
  assert.equal(completed.status,'done');
  assert.equal(completed.proof.head,head);
  assert.equal(completed.summary,'public commit verified');
  const both=h.calls.filter(c=>c.command==='orchestration dispatch');
  assert.equal(both.length,2);
  assert(both[0].args.includes('--dry-run')&&!both[1].args.includes('--dry-run'));
  assert(!/--inject|--retry-request|--return-preamble|--pairing-code|terminal|worker-start|--environment/.test(JSON.stringify(h.calls)));
  assert.equal(h.task.spec,instructions(spec,a.id));
});
test('lost external acknowledgement is resolved only by matching the original task, assignee and immutable result',async t=>{
  const {h,run}=harness(t);
  h.drop=true;
  const {a,launch,lookup}=await run();
  await assert.rejects(launch,/connection/);
  assert(a.started);
  assert.equal((await lookup()).external.dispatch,h.dispatch.id);
  h.task.assignee_handle='different';
  await assert.rejects(lookup,{kind:'mismatch'});
  Object.assign(h.task,{assignee_handle:'worker',status:'completed',result:{head:'e'.repeat(40),decision:'pass',summary:'wrong source'}});
  await assert.rejects(lookup,{kind:'mismatch'});
  h.task.result={head,decision:'pass',summary:'password=synthetic'};
  await assert.rejects(lookup,{kind:'private'});
  assert.equal(h.calls.filter(c=>c.command==='orchestration task-create').length,1);
  assert.equal(h.calls.filter(c=>c.command==='orchestration dispatch'&&!c.args.includes('--dry-run')).length,1);
});
test('a replaced CLI runtime, another run generation or a moved checkout cannot receive an old confirmation',async t=>{
  for(const change of [h=>h.runtime=digest('changed'),h=>h.generation++,h=>h.location=path.dirname(h.location)]){
    const {h,run}=harness(t);
    const {a,launch}=await run();change(h);
    await assert.rejects(launch);
    assert.equal(a.started,false);
    assert.equal(h.task,undefined);
  }
});
test('Orca observations need a second manual decision and cannot serve as a native reviewer or writer',async t=>{
  const {adapter}=harness(t);
  const local={id:'local-codex',source:'codex',local:true,ready:true,write:true};
  const audit=await adapter.inspect(),hosts=[local,audit];
  const config={worker:local.id,mode:'single',order:'parallel',checks:[audit.id],gate:false,edit:false,text:'public change'};
  for(const input of [{edit:true},{checks:[],mode:'independent',reviewer:audit.id},{checks:[],worker:audit.id}])
    assert.throws(()=>build({...config,...input},hosts,head));
  const run=build(config,hosts,head);
  for(const task of [first(run),run.tasks[1]]){
    const a=reserve(run,task.id);
    record(run,task.id,a.id,{status:'done',started:true,proof:{
      decision:'pass',session:digest(task.id),actor:digest(task.target.id),head,digest:digest(nonce()),
    }});
  }
  assert.equal(phase(run),'manual');assert.deepEqual(ready(run),[]);
  const approved=propose({op:'prepare',action:'accept',expected:{id:run.id,revision:run.revision}},run,[],{verify:r=>assert.equal(r.head,head)});
  assert.equal(phase(approved),'done');
});
test('operator controls the local CLI, identities and scope, no raw mutation or forwarded shell',()=>{
  const base=['lead','--workspace',process.cwd(),'--project','demo','--repo','demo','--allow','codex','--public',
    '--orca-bin',process.execPath,'--orca-run','public','--orca-from','lead','--orca-to','worker'];
  assert.equal(parse(base).connector.run,'public');
  for(const args of [[...base,'--inject'],[...base,'--orca-task','custom'],base.map(s=>s==='lead'?'worker':s),
    [...base.slice(0,-1),'$(whoami)'],[...base.slice(0,-1),'--from'],[...base.slice(0,-1),'dispatch:old']])
    assert.throws(()=>parse(args));
  assert.throws(()=>program({binary:'relative'},process.cwd()));
});
test('an offline external CLI cannot use inherited login flags or map unsupported output to a live connection',
  {skip:process.platform==='win32'?'POSIX fixture':false},async t=>{
    const f=fixture(t);
    f.executable('review',[
      "if(process.env.ORCA_ENVIRONMENT||process.env.ORCA_TERMINAL_HANDLE||process.env.CODEX_HOME)process.exit(55);",
      "if(process.argv.slice(2).join(' ')==='agent-context --json')console.log("+JSON.stringify(JSON.stringify(supported()))+");",
      "else { console.error('non-public diagnostic'); process.exit(9); }",
    ].join('\n'));
    const cli=program({binary:path.join(f.bin,'review')},f.workspace);
    assert.equal((await cli.send('agent-context')).schema,1);
    await assert.rejects(cli.send('orchestration run-show',['--id','absent']),{kind:'unavailable'});
    await assert.rejects(cli.send('terminal read'),{kind:'unsupported'});
  });
