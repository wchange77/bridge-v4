'use strict';
const assert=require('node:assert/strict');
const {test}=require('node:test');
const fs=require('node:fs');
const path=require('node:path');
const os=require('node:os');
const {spawnSync}=require('node:child_process');
const {Transfer,validName,MAX,CHUNK}=require('../../services/control/transfer.cjs');
const {nonce}=require('../../services/control/crypto.cjs');
const {publicOwner}=require('../../services/control/station.cjs');

function fixture(t){
  const home=fs.mkdtempSync(path.join(os.tmpdir(),'public-control-'));
  t.after(()=>fs.rmSync(home,{recursive:true,force:true}));
  return home;
}
test('private profile markers stop the standalone service before it can bind a port',t=>{
  const home=fixture(t);
  const program=path.resolve(__dirname,'../../services/control/cli.cjs');
  fs.writeFileSync(path.join(home,'.crush-private'),'');
  for(const command of [['serve','--public'],['list']]){
    const child=spawnSync(process.execPath,['-e','require(process.argv[1]).main(process.argv.slice(2))',program,...command],
      {cwd:home,encoding:'utf8',timeout:3200,env:{HOME:home,USERPROFILE:home,SystemRoot:process.env.SystemRoot}});
    assert.equal(child.status,1);
    assert.deepEqual(JSON.parse(child.stdout),{error:'private'});
  }
  assert.deepEqual(fs.readdirSync(home),['.crush-private']);
});
test('the private profile guard uses only marker presence and covers inactive symlinks',t=>{
  const home=fixture(t);
  assert(publicOwner({home,platform:'darwin',env:{}}));
  for(const k of ['DSH_HOME','DEEPSEEK_HOME'])assert(!publicOwner({home,platform:'darwin',env:{[k]:''}}));
  for(const name of ['.dsh','.deepseek','.deepseek-harness']){
    const file=path.join(home,name);
    fs.mkdirSync(file);
    assert(!publicOwner({home,platform:'darwin',env:{}}));
    fs.rmdirSync(file);
  }
  if(process.platform!=='win32'){
    fs.symlinkSync('absent',path.join(home,'.crush-private'));
    assert(!publicOwner({home}));
  }
});
test('an existing public folder must be private to the local user with no private marker on either level',t=>{
  const home=fixture(t),project='demo';
  const root=path.join(home,'Crush Public');
  const target=path.join(root,project);
  assert(publicOwner({home,project}));
  assert(!publicOwner({home,project:'../demo'}));
  fs.mkdirSync(target,{mode:0o700,recursive:true});
  assert(publicOwner({home,project}));
  for(const folder of [root,target]){
    const file=path.join(folder,'.crush-private');
    fs.writeFileSync(file,'');
    assert(!publicOwner({home,project}));
    fs.unlinkSync(file);
  }
  if(process.platform!=='win32'){
    fs.symlinkSync(target,path.join(root,'alias'));
    assert(!publicOwner({home,project:'alias'}));
    fs.writeFileSync(path.join(root,'other'),'');
    assert(!publicOwner({home,project:'other'}));
  }
});
test('files cannot select a destination, traverse directories or claim protected names',()=>{
  assert(validName('资料 01.md'));
  for(const name of ['../a','/a','demo/other','file:stream','CON','nul.txt','AUX.jpg','COM1','a..b','a.',
    '.crush-private','demo-secret.key','私有数据','台下记录','x\n','a'.repeat(101)]){
    assert.equal(validName(name),false);
  }
  const transfer=new Transfer();
  for(const data of ['', 'xx==', Buffer.alloc(MAX+1).toString('base64')]){
    assert.throws(()=>transfer.local({op:'offer',name:'demo',data}));
  }
  assert.throws(()=>transfer.local({op:'offer',name:'demo',data:'AQ==',path:'demo'}));
});
function offer(size=MAX){
  const a=new Transfer(),b=new Transfer();
  const encoded=Buffer.alloc(size,125).toString('base64');
  const item=a.local({op:'offer',name:'demo.txt',data:encoded});
  b.receive(a.next());
  assert(!a.next()&&!b.next());
  return {a,b,item,encoded};
}
test('two approvals, exact offsets and integrity are required before a full-size collection',()=>{
  const {a,b,item,encoded}=offer();
  assert.throws(()=>b.local({op:'collect',id:item.id}));
  assert.throws(()=>b.local({op:'accept',id:nonce()}));
  b.local({op:'accept',id:item.id});
  a.receive(b.next());
  let offset=0;
  while(offset<MAX){
    const block=a.next();
    assert.equal(block.offset,offset);
    b.receive(block);
    offset+=Math.min(CHUNK,MAX-offset);
    assert.equal(b.status.offset,offset);
  }
  assert.equal(a.status.state,'checking');
  assert.equal(b.status.state,'received');
  assert.equal(b.local({op:'collect',id:item.id}).data===encoded,true);
  assert.throws(()=>b.local({op:'collect',id:item.id}));
  a.receive(b.next());
  assert(!a.status&&!b.status);
});
test('early, out-of-order, replayed and tampered file data never becomes collectable',()=>{
  const {a,b,item}=offer(CHUNK+1);
  assert.throws(()=>b.receive({op:'chunk',id:item.id,offset:0,data:'QQ=='}));
  b.local({op:'accept',id:item.id});a.receive(b.next());
  const first=a.next(),last=a.next();
  assert.throws(()=>b.receive(last));
  b.receive(first);
  assert.throws(()=>b.receive(first));
  assert.throws(()=>b.receive({...last,data:'AA=='}),e=>e.kind==='integrity');
  assert.throws(()=>b.local({op:'collect',id:item.id}));
});
test('cancellation discards buffered bytes and prevents an in-flight approval from reviving the offer',()=>{
  const {a,b,item}=offer();
  b.local({op:'accept',id:item.id});
  a.local({op:'cancel',id:item.id});
  a.receive(b.next());b.receive(a.next());
  assert(!a.status&&!b.status&&!a.next()&&!b.next());
});
