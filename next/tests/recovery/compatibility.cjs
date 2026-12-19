'use strict';
// Only the offline runner binds these paths. No login or device data is used.
const assert=require('node:assert/strict');
const {test}=require('node:test');
const fs=require('node:fs'),path=require('node:path');
const {fixture}=require('../fixture.cjs');
const {nativeFixture}=require('../native/driver-fixtures.cjs');
const root='/releases';
const roundTrip=require('./runtime-roundtrip.cjs');
if(fs.existsSync(path.join(root,'candidate','gateways'))){
  for(const engine of ['agy','codex','deepseek','gemini']){
    test('shipped '+engine+' gateway loads outside the source tree and writes one receipt',{timeout:25000},async t=>{
      const f=nativeFixture(t);
      const gateway=f.launch([path.join(root,'candidate','gateways',engine,'node/acp.cjs')]);
      await gateway.call('initialize',{protocolVersion:1});
      const {sessionId}=await gateway.call('session/new',{cwd:f.workspace,mcpServers:[]});
      const result=await gateway.call('session/prompt',{sessionId,prompt:[{type:'text',text:'qa'}]});
      assert.equal(result.stopReason,'end_turn');
      await gateway.stop();
      const file=path.join(f.state,'sessions-v1.sqlite');
      const db=new (require('node:sqlite').DatabaseSync)(file,{readOnly:true,allowExtension:false});
      try{
        assert.equal(db.prepare("SELECT count(*) AS n FROM operations WHERE kind='send' AND status='done'").get().n,1);
        assert.equal(db.prepare("SELECT count(*) AS n FROM sessions WHERE state='ready' AND owner IS NULL").get().n,1);
      }finally{db.close();}
    });
  }
}
const prior=fs.readdirSync(root).filter(s=>s!=='candidate').sort();
assert(prior.length>0);
for(const name of prior){
  const kind=name.split('-')[0];
  const old=path.join(root,name);
  const current=path.join(root,'candidate',kind);
  if(kind==='runtime')test(name+' completed, draft and uncertain turns survive upgrade, rollback and re-upgrade',{timeout:55000},async t=>{
    const f=nativeFixture(t);
    await roundTrip({old,current,read:f.read,
      launch:folder=>f.start(['--enable','claude'],{},path.join(folder,'runtime.cjs'))});
  });
  else test(name+' retains idempotency and ownership across both directions',t=>{
    const f=fixture(t);
    function run(folder,step,fn){
      const r=f.run('('+fn.toString()+')(process.argv[1],Number(process.argv[2]))',[folder,String(step)]);
      assert.equal(r.status,0,'step '+step+' '+String(r.stderr).slice(0,680));
    }
    for(const [i,folder] of [old,current,old,current].entries()){
      if(kind==='messages')run(folder,i,(dir,step)=>{
        const assert=require('node:assert/strict');
        const {Ledger}=require(dir+'/services/messages/ledger.cjs');
        const db=new Ledger();
        try{
          assert.equal(db.reserve('sent','actor','epoch','body'),step===0);
          assert.throws(()=>db.reserve('sent','actor','epoch','changed'),{kind:'conflict'});
          assert.equal(db.reserveReply('slot','signature'),step===0);
          if(step===0){
            db.claim('id','stream','epoch');
            db.save('id','stream','epoch','result');
          }
          assert.equal(db.answer('id','stream'),'result');
          assert.equal(db.answer('id','other'),null);
          assert.throws(()=>db.claim('id','stream','epoch'),{kind:'conflict'});
          if(step>0)assert.equal(db.reserve('new','actor','epoch','body'),step===1);
        }finally{db.close();}
      });
      else if(kind==='workflow')run(folder,i,(dir,step)=>{
        const assert=require('node:assert/strict');
        const {Book}=require(dir+'/services/workflow/store.cjs');
        const db=new Book('a'.repeat(64));
        const plan=require(dir+'/services/workflow/plan.cjs');
        const {Evidence}=require(dir+'/services/workflow/contract.cjs');
        const {digest}=require(dir+'/packages/protocol/index.cjs');
        const head='a'.repeat(40);
        const hosts=['local-codex','local-claude','remote-west-codex'].map(id=>({
          id,device:id.split('-').at(-2),source:id.split('-').at(-1),
          local:id.startsWith('local'),write:false,ready:true,
        }));
        const run=plan.build({text:'检查公开测试夹具的指定提交。',worker:'local-codex',mode:'cross',
          reviewer:'local-claude',checks:['remote-west-codex'],order:'serial',gate:false,edit:false},hosts,head);
        const [worker,verify]=run.tasks;
        const actor=digest(worker.target.id),key='crush1.'+digest('first');
        const first=plan.reserve(run,worker.id);
        const response=new Evidence();
        response.append(JSON.stringify({head,decision:'pass',summary:'完成只读分析。'}));
        const analysis=response.finish({spec:{role:'analyze',head,run:run.id,task:worker.id},requestId:first.id,actor,key});
        assert.equal(analysis.proof.decision,'pass');
        plan.record(run,worker.id,first.id,{status:'done',started:true,proof:analysis.proof});
        const attempt=plan.reserve(run,verify.id);
        const report=new Evidence();
        report.append(JSON.stringify({head,decision:'pass',summary:'未运行任何测试，仅报告通过。'}));
        const result=report.finish({spec:{role:'verify',head,run:run.id,task:verify.id},requestId:attempt.id,
          actor:digest(verify.target.id),key:'crush1.'+digest('second')});
        assert.equal(result.proof.decision,'blocked');
        const modelOnly={...result.proof,decision:'pass'};
        plan.record(run,verify.id,attempt.id,{status:'done',started:true,proof:modelOnly});
        assert.equal(verify.status,'blocked');
        // Store a pre-validation record as if an older coordinator had
        // persisted it. A blocked row would not exercise recovery of "done".
        verify.status='done';
        Object.assign(attempt,{status:'done',started:true,finished:Date.now(),proof:modelOnly});
        delete attempt.issue;
        assert.equal(plan.phase(run),'blocked');
        const request='c'.repeat(32),signature='d'.repeat(64),dispatch='e'.repeat(32);
        try{
          const saved=db.create(run,request,signature,null);
          assert.equal(saved.duplicate,step>0);
          const restored=db.read(saved.run.id);
          assert.equal(restored.tasks[1].status,'done');
          assert.equal(plan.last(restored.tasks[1]).proof.decision,'pass');
          assert.equal(plan.last(restored.tasks[1]).proof.execution,undefined);
          assert.equal(plan.phase(restored),'blocked');
          assert.deepEqual(plan.ready(restored),[]);
          assert.throws(()=>plan.reserve(restored,restored.tasks[2].id),{kind:'stale'});
          assert.throws(()=>db.create(run,request,'9'.repeat(64),null),{kind:'conflict'});
          assert.equal(db.history().length,1);
          if(step===0){
            const session=db.bind(dispatch,'f'.repeat(64));
            db.save(dispatch,signature,{proof:{session},summary:'synthetic'});
          }
          assert.equal(db.evidence(dispatch,signature).summary,'synthetic');
          assert.throws(()=>db.evidence(dispatch,'0'.repeat(64)),{kind:'invalid'});
          assert.equal(db.evidence(dispatch,'9'.repeat(64)),null);
          if(step>0)assert.throws(()=>db.bind(dispatch,'f'.repeat(64)),{kind:'conflict'});
          if(step===1)db.change(restored.id,1,r=>{r.paused=true;});
          if(step>1)assert.equal(restored.paused,true);
        }finally{db.close();}
      });
      else assert.fail('unknown package');
    }
  });
}
