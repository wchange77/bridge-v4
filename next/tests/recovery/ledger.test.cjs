'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const {DatabaseSync}=require('node:sqlite');
const {fixture}=require('../fixture.cjs');

const ledgers=[
  ['sessions',"new (require("+JSON.stringify(require.resolve('../../packages/session-core/index.cjs'))+").Journal)()",'operations',"db.list('a'.repeat(64))"],
  ['messages',"new (require("+JSON.stringify(require.resolve('../../services/messages/ledger.cjs'))+").Ledger)()",'submitted',"db.reserve('new','actor','epoch','body')"],
  ['workflows',"new (require("+JSON.stringify(require.resolve('../../services/workflow/store.cjs'))+").Book)('a'.repeat(64),false)",'flow_evidence',"db.bind('a'.repeat(32),'b'.repeat(64))"],
];
function run(f,body){
  const result=f.run("const assert=require('node:assert/strict');"+body);
  assert.equal(result.status,0,String(result.stderr).slice(0,600));
}
for(const [name,open,table,write] of ledgers){
  const reject="assert.throws(()=>"+open+",e=>e.kind==='state')";
  const file=f=>path.join(f.state,name+'-v1.sqlite');
  test(name+' refuses missing tables even in an otherwise valid v1 restore',t=>{
    const f=fixture(t);
    run(f,open+'.close()');
    const db=new DatabaseSync(file(f));
    try{db.exec('DROP TABLE '+table);}finally{db.close();}
    const before=fs.readFileSync(file(f));
    run(f,reject);
    assert.ok(fs.readFileSync(file(f)).equals(before));
  });
  test(name+' allows a concurrent first opener to finish but never populates an existing empty file',async t=>{
    const f=fixture(t);
    const main=JSON.stringify(file(f));
    const signal=JSON.stringify(path.join(f.state,'observed'));
    // Stop the legitimate creator after O_EXCL, before the first SQLite header.
    const creator=f.child(['-e',`
      const fs=require('node:fs'),openSync=fs.openSync;
      fs.openSync=(name,flags,...rest)=>{
        const fd=openSync(name,flags,...rest);
        if(name===${main}&&flags==='wx'){
          process.stdout.write('created');
          const until=Date.now()+8000;
          const delay=new Int32Array(new SharedArrayBuffer(4));
          while(!fs.existsSync(${signal})&&Date.now()<until)Atomics.wait(delay,0,0,10);
          if(!fs.existsSync(${signal}))process.exit(23);
          Atomics.wait(delay,0,0,100);
        }
        return fd;
      };
      ${open}.close();
    `]);
    const {once}=require('node:events');
    const exit=once(creator,'exit');
    const event=await Promise.race([once(creator.stdout,'data'),exit]);
    assert.equal(String(event[0]),'created');
    const peer=f.run(`
      const fs=require('node:fs'),stat=fs.lstatSync;
      fs.lstatSync=(file,...args)=>{
        const result=stat(file,...args);
        if(file===${main}&&result.size===0n&&!fs.existsSync(${signal})){
          fs.writeFileSync(${signal},'seen',{flag:'wx'});
        }
        return result;
      };
      ${open}.close();
    `);
    assert.equal((await exit)[0],0);
    assert.equal(peer.status,0,String(peer.stderr).slice(0,470));
    run(f,open+'.close()');
  });
  test(name+' refuses a different valid file substituted during initial startup',t=>{
    const f=fixture(t),other=fixture(t);
    run(other,open+'.close()');
    const saved=fs.readFileSync(file(other));
    fs.mkdirSync(f.state,{mode:0o700});
    fs.writeFileSync(file(f),'',{mode:0o600});
    fs.copyFileSync(file(other),file(f)+'.replacement',fs.constants.COPYFILE_EXCL);
    run(f,`
      const fs=require('node:fs'),main=${JSON.stringify(file(f))};
      const wait=Atomics.wait;
      let replaced=false;
      Atomics.wait=(...args)=>{
        if(!replaced){
          fs.renameSync(main,main+'.before');
          fs.renameSync(main+'.replacement',main);
          replaced=true;
        }
        return wait(...args);
      };
      ${reject};
      assert.equal(replaced,true);
    `);
    assert.equal(fs.statSync(file(f)+'.before').size,0);
    assert.ok(fs.readFileSync(file(f)).equals(saved));
    assert.ok(!fs.existsSync(file(f)+'.initialized'));
  });
  test(name+' refuses an empty existing file',t=>{
    const f=fixture(t);
    fs.mkdirSync(f.state,{mode:0o700});
    fs.writeFileSync(file(f),'',{mode:0o600});
    run(f,reject);
    assert.equal(fs.statSync(file(f)).size,0);
  });
  test(name+' refuses a missing ledger after initialization and accepts the same file restored',t=>{
    const f=fixture(t);
    run(f,open+'.close()');
    const moved=file(f)+'.saved';
    fs.renameSync(file(f),moved);
    run(f,reject);
    assert.ok(!fs.existsSync(file(f)));
    fs.renameSync(moved,file(f));
    run(f,open+'.close()');
  });
  test(name+' never creates a database over orphaned side files',t=>{
    const f=fixture(t);
    fs.mkdirSync(f.state,{mode:0o700});
    const extra=file(f)+'-wal';
    fs.writeFileSync(extra,'synthetic',{mode:0o600});
    run(f,reject);
    assert.equal(fs.readFileSync(extra,'utf8'),'synthetic');
    assert.ok(!fs.existsSync(file(f)));
  });
  for(const jump of ['PRAGMA user_version=2','CREATE TABLE surprise (i)']){
    test(name+' refuses data from a changed live ledger: '+jump,t=>{
      const f=fixture(t);
      const read=name==='sessions'?"db.list('a'.repeat(64))":
        name==='messages'?"db.owns('old','actor','epoch')":"db.evidence('a'.repeat(32),'b'.repeat(64))";
      run(f,`const db=${open};
        const other=new (require('node:sqlite').DatabaseSync)(${JSON.stringify(file(f))});
        try{
          ${read};
          other.exec(${JSON.stringify(jump)});
          assert.throws(()=>${read},e=>e.kind==='state');
        }finally{other.close();try{db.close();}catch(e){assert.equal(e.kind,'state');}}`);
    });
  }
  test(name+' stops a live writer when the schema changes under it',t=>{
    const f=fixture(t);
    run(f,`const db=${open};
      const other=new (require('node:sqlite').DatabaseSync)(${JSON.stringify(file(f))});
      try{
        other.exec('PRAGMA user_version=2');
        assert.throws(()=>${write},e=>e.kind==='state');
        other.exec('PRAGMA user_version=1;CREATE TABLE unexpected(id)');
        assert.throws(()=>${write},e=>e.kind==='state');
      }finally{other.close();try{db.close();}catch(e){assert.equal(e.kind,'state');}}`);
  });
}
