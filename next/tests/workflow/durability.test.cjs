'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const {once}=require('node:events');
const {fixture}=require('../fixture.cjs');
const {repository,engines,plan}=require('../cross-device/workflow-fixture.cjs');
const bundle=path.resolve(process.env.CRUSH_WORKFLOW_BUNDLE||
  path.join(__dirname,'../../out/workflow-'+require('../../cindy/version.json').agents));
const from=name=>path.join(bundle,'services','workflow',name+'.cjs');
const src=fn=>'('+fn.toString()+')().catch(e=>{console.error(e);process.exitCode=1;})';
const scope='9'.repeat(64);

test('another process cannot steal a living coordinator, and a dead coordinator releases no extra dispatch', {timeout:32000},async t=>{
  const f=fixture(t);
  const p=f.child(['--no-warnings','-e',src(async()=>{
    const {Book}=require(process.argv[1]);
    const db=new Book(process.argv[2]);
    const run={id:'c'.repeat(32),schema:1,revision:1};
    db.create(run,'a'.repeat(32),'b'.repeat(64),null);
    process.stdout.write('acquired');
    process.stdin.resume();
  }),from('store'),scope]);
  const [ready]=await once(p.stdout,'data');
  assert.equal(ready.toString(),'acquired');
  const read=()=>f.run(src(async()=>{
    const assert=require('node:assert/strict');
    const {Book}=require(process.argv[1]);
    let book;
    try{book=new Book(process.argv[2]);}
    catch(e){assert.equal(e.kind,'occupied');console.log('occupied');return;}
    const run=book.latest();
    assert.equal(run.revision,1);
    assert(book.create(run,'a'.repeat(32),'b'.repeat(64),null).duplicate);
    assert.throws(()=>book.create(run,'a'.repeat(32),'d'.repeat(64),null),{kind:'conflict'});
    assert.equal(book.history().length,1);
    const other=new Book('8'.repeat(64));
    assert.equal(other.latest(),null);
    assert.throws(()=>other.read(run.id),{kind:'missing'});
    other.close();
    const {DatabaseSync}=require('node:sqlite');
    const db=new DatabaseSync(require('node:path').join(process.env.HOME,'.crush-runtime','workflows-v1.sqlite'));
    db.prepare('UPDATE flow_lead SET owner=? WHERE scope=?').run('f'.repeat(32),process.argv[2]);
    assert.throws(()=>book.change(run.id,run.revision,r=>{r.updated=2;}),{kind:'occupied'});
    book.close();
    assert.equal(db.prepare('SELECT count(*) AS n FROM flow_lead').get().n,1);
    db.close();
    console.log('recovered');
  }),[from('store'),scope]);
  assert.equal(read().stdout.trim(),'occupied');
  const done=once(p,'exit');
  p.kill('SIGKILL');await done;
  const recovered=read();
  assert.equal(recovered.status,0,recovered.stderr);
  assert.equal(recovered.stdout.trim(),'recovered');
});

for(const save of [true,false]){
  test('abrupt process exit '+(save?'after':'before')+' persisting the verdict only permits receipt lookup',
    {skip:process.platform==='win32'?'POSIX native fixture':false,timeout:60000},async t=>{
      const f=fixture(t);
      engines(f);repository(f);
      const launch=mode=>f.child(['--no-warnings','-e',src(async()=>{
        const [folder,mode,raw]=process.argv.slice(1);
        const {Book}=require(folder+'/services/workflow/store.cjs');
        const {Lead}=require(folder+'/services/workflow/lead.cjs');
        const {catalog,driver}=require(folder+'/adapters/index.cjs');
        const original=Book.prototype.save;
        if(mode!=='recover')Book.prototype.save=function(...args){
          if(mode==='after')original.apply(this,args);
          // The native journal has committed but the coordinator has not
          // advanced. Only this disposable client terminates.
          process.exit(77);
        };
        const lead=new Lead({root:process.cwd(),publicOnly:true,project:'demo',repo:'demo',
          allow:['codex'],catalog,driver,automatic:false});
        const call=input=>lead.handle(input,()=>true);
        if(mode!=='recover'){
          const draft=await call({op:'prepare',action:'start',expected:null,plan:JSON.parse(raw)});
          await call({op:'confirm',token:draft.token,hash:draft.hash});
        }
        const before=(await call({op:'status'})).run;
        for(let i=0;i<3;i++){lead.tick(true);await lead.idle();}
        const run=(await call({op:'status'})).run;
        const attempts=run.tasks[0].attempts;
        console.log(JSON.stringify({state:run.state,initial:before.tasks[0].attempts[0]?.id,
          id:attempts[0].id,verdict:attempts[0].proof?.decision,attempts:attempts.length,retry:run.tasks[0].canRetry}));
        await lead.close();
      }),bundle,mode,JSON.stringify(plan)]);
      const original=launch(save?'after':'before');
      const [code]=await once(original,'exit');
      assert.equal(code,77);
      const second=launch('recover');
      let data='',error='';
      second.stdout.on('data',b=>data+=b);
      second.stderr.on('data',b=>error+=b);
      const [ok]=await once(second,'close');
      assert.equal(ok,0,error);
      const view=JSON.parse(data);
      assert.equal(view.initial,view.id);
      assert.equal(view.attempts,1);
      assert.equal(view.retry,false);
      assert.equal(view.state,save?'done':'unknown');
      assert.equal(view.verdict,save?'pass':undefined);
      assert.equal(fs.readFileSync(path.join(f.home,'calls'),'utf8').split('\n').filter(s=>s.startsWith('turn/start ')).length,1);
    });
}
