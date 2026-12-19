'use strict';

const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const {fixture}=require('../../../tests/fixture.cjs');
const {handle,share,runAction,receipt}=require('../bridge-vessel/node/vessel.cjs');
const {parse,readText}=require('../../../services/vessel/cli.cjs');
const route={from:'laptop',to:'desktop',project:'example',repo:'public-demo',source:'codex'};
const id='f'.repeat(32),offer='c'.repeat(64),text='public instructions';
const row={id,status:'queued',created:12,updated:13};
const submit={op:'run-submit',...route,id,offer,text};

test('task submission requires a positive native confirmation of the full immutable request',async()=>{
  const calls=[];
  async function post(payload){
    calls.push(payload);
    return {receipt:{...row,prompt:'secret',key:'hidden'},duplicate:false,model:'hidden'};
  }
  for(const confirm of [undefined,()=>false,()=>1,async()=>({ok:true})]){
    assert.deepEqual(await runAction(submit,post,confirm),{ok:false,error:'cancelled'});
  }
  assert.deepEqual(calls,[]);
  const result=await runAction(submit,post,async details=>{
    assert.deepEqual(details,{...route,id,text,offer});
    details.text='modified';
    details.to='other';
    return true;
  });
  assert.deepEqual(calls,[{op:'run',route,action:{op:'submit',id,text,offer}}]);
  assert.deepEqual(result,{ok:true,data:{receipt:row,duplicate:false}});
});

test('a renderer cannot become a worker, select an endpoint or open a local session',async()=>{
  let count=0;
  const invalid=()=>{count++;};
  for(const op of ['claim','start','finish','pulse','stop','local','approve','list','work']){
    assert.deepEqual(await runAction({...submit,op:'run-'+op},invalid,invalid),{ok:false,error:'invalid'});
    assert.equal((await handle({jsonrpc:'2.0',method:'vessel/'+op+'-run',params:submit,id:1},invalid)).error.code,-32601);
  }
  for(const key of ['member','device','private','token','url','cwd','env','args','root','key','write','model','worker','confirm']){
    assert.deepEqual(await runAction({...submit,[key]:true},invalid,invalid),{ok:false,error:'invalid'});
  }
  for(const change of [{id:'short'},{offer:'old'},{text:' '},{text:'a\u202eb'},{text:'a\u0000b'},{text:'\udc10'},
    {text:'写'.repeat(2800)},{source:'deepseek'},{source:'pi'},{repo:'../other'},{project:'private'},{to:route.from}]){
    assert.deepEqual(await runAction({...submit,...change},invalid,invalid),{ok:false,error:'invalid'});
  }
  assert.deepEqual(await runAction({op:'run-list',url:'override'},invalid),{ok:false,error:'invalid'});
  assert.equal((await share(submit,invalid)).ok,false);
  assert.equal(count,0);
});

test('responses have exact safe projections even if a proxy returns extra fields or errors',async()=>{
  const entry={route,side:'sender',online:true,offer};
  const list=routes=>runAction({op:'run-list'},async()=>({ttl:45,routes,token:'private'}));
  assert.deepEqual(await list([{...entry,route:{...route,token:'hidden'},member:'hidden'}]),
    {ok:true,data:{routes:[entry],ttl:45}});
  for(const routes of [[entry,entry],[{...entry,online:false}],[{...entry,side:'guest'}],
    [{...entry,offer:null}],Array(65).fill(entry)]){
    assert.deepEqual(await list(routes),{ok:false,error:'invalid'});
  }
  const recent={op:'run-recent',...route};
  assert.deepEqual(await runAction(recent,async()=>({runs:[{...row,modelOutput:'hidden'}]})),
    {ok:true,data:{runs:[row]}});
  assert.deepEqual(await runAction(recent,async()=>({runs:Array(51).fill(row)})),{ok:false,error:'invalid'});
  for(const bad of [{status:'fake'},{id:'a'.repeat(32)},{updated:11},{updated:1.5},{created:-1}])
    assert.throws(()=>receipt({...row,...bad},id),/invalid/);
  assert.deepEqual(await runAction({op:'run-get',...route,id},async()=>({...row,id:'a'.repeat(32)})),
    {ok:false,error:'invalid'});
  assert.deepEqual(await runAction({op:'run-cancel',...route,id},async()=>row),{ok:false,error:'invalid'});
  assert.deepEqual(await runAction(recent,async()=>{throw Error('private server data');}),{ok:false,error:'unavailable'});
});

test('a cleartext private-network endpoint is refused and a changed identity invalidates the client',t=>{
  const f=fixture(t);
  const app=process.platform==='win32'?f.home:process.platform==='darwin'?
    path.join(f.home,'Library','Application Support'):path.join(f.home,'.local','share');
  const file=path.join(app,'work.bridge.desktop','vessel-session.json');
  fs.mkdirSync(path.dirname(file),{recursive:true});
  const bind=(endpoint,c)=>fs.writeFileSync(file,JSON.stringify({endpoint,token:'bvl_'+c.repeat(40)}),{mode:0o600});
  const lib=JSON.stringify(require.resolve('../bridge-vessel/node/vessel.cjs'));
  const script='const {runLink}=require('+lib+');';
  bind('http://192.168.20.21','x');
  const refused=f.run(script+"require('node:assert/strict').throws(runLink,/transport/)");
  assert.equal(refused.status,0);
  bind('http://127.0.0.1:1','x');
  const rotated=f.run(script+"const client=runLink();require('node:fs').writeFileSync(process.argv[1],"+
    "JSON.stringify({endpoint:'http://127.0.0.1:1',token:'bvl_'+'z'.repeat(40)}));"+
    "require('node:assert/strict').rejects(client({op:'list'}),/denied/).catch(()=>process.exitCode=1);",[file]);
  assert.equal(rotated.status,0);
});

test('command line never infers confirmation, public scope, or extra options',async()=>{
  const fields=Object.entries(route).flatMap(([k,v])=>['--'+k,v]);
  const workspace=path.resolve('example');
  const send=['submit',...fields,'--id',id,'--offer',offer];
  assert.throws(()=>parse(send));
  assert.throws(()=>parse([...send,'--confirm','--confirm']));
  assert.throws(()=>parse([...send,'--confirm','--url','external']));
  assert.throws(()=>parse(['work',...fields,'--workspace',workspace]));
  assert.throws(()=>parse(['work',...fields,'--public','--workspace','relative']));
  assert.throws(()=>parse(['local','--source','deepseek','--id',id,'--workspace',workspace,'--public']));
  assert.throws(()=>parse(['new-id','--member','someone']));
  assert.deepEqual(parse([...send,'--confirm']),{command:'submit',route,id,offer,confirmed:true});
  const bytes=Buffer.from('公开任务');
  assert.equal(await readText([bytes.subarray(0,1),bytes.subarray(1)]),'公开任务');
  await assert.rejects(readText([Buffer.alloc(8192),Buffer.from('x')]));
  await assert.rejects(readText([Buffer.from([255])]));
});
