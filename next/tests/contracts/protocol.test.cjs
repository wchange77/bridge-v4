'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const {PassThrough}=require('node:stream');
const {createHash}=require('node:crypto');
const {frames,request,only,checkKey,errorBody,profileTag,sessionKey,nativeId,id}=require('../../packages/protocol/index.cjs');
const {Approvals,CANCELLED,exposure,writeMode,assertLocal}=require('../../packages/permissions/index.cjs');

test('profile hash and session key retain the 0.5.11 wire format',()=>{
  const hash=x=>createHash('sha256').update(JSON.stringify(x)).digest('hex');
  const tag=profileTag('codex','D:\\Home\\Codex','win32');
  assert.equal(tag,hash(['codex','d:\\home\\codex']));
  assert.equal(sessionKey('host','codex',tag,'abc'),'crush1.'+hash(['host','codex',tag,'abc']));
  const original=sessionKey('host','codex',tag,'abc');
  for(const variant of [['d','codex',tag,'abc'],['host','gemini',tag,'abc'],['host','codex',hash(1),'abc'],['host','codex',tag,'def']])
    assert.notEqual(sessionKey(...variant),original);
  for(const bad of [null,{},'','*','a/../../b','a\nb','a'.repeat(300)]){
    for(const fn of [nativeId,id,checkKey])assert.throws(()=>fn(bad));
  }
});

test('only a login request uses ACP auth-required',()=>{
  const {Fault}=require('../../packages/protocol/index.cjs');
  assert.equal(errorBody(new Fault('login')).code,-32000);
  for(const kind of ['occupied','mismatch','disconnected','unknown','state','denied','stale']){
    assert.notEqual(errorBody(new Fault(kind)).code,-32000);
  }
});

test('NDJSON accepts arbitrarily split UTF-8 and bounds an unterminated frame',()=>{
  const input=new PassThrough(),got=[],errors=[];
  frames(input,value=>got.push(value),e=>errors.push(e.kind),64);
  for(const byte of Buffer.from('{"a":"中文🚢"}\r\n{"b":true}\n'))input.write(Buffer.from([byte]));
  input.write('q'.repeat(65));
  input.end('{"ignored":true}\n');
  assert.deepEqual(got,[{a:'中文🚢'},{b:true}]);
  assert.deepEqual(errors,['overflow']);
});
test('wire rejects arrays, malformed UTF-8, unknown fields and raw errors',()=>{
  for(const data of ['[]\n','{\n',Buffer.from([0xff,10])]){
    let count=0;
    const input=new PassThrough();
    frames(input,()=>assert.fail(),e=>{assert.equal(e.kind,'invalid');count++;});
    input.end(data);
    assert.equal(count,1);
  }
  const minimal={jsonrpc:'2.0',id:1,method:'runtime/list'};
  assert.equal(request(minimal),minimal);
  for(const extra of [{id:null},{params:[]},{auth:true},{params:null},{jsonrpc:'1.0'}])assert.throws(()=>request({...minimal,...extra}));
  assert.throws(()=>only(JSON.parse('{"__proto__":true}'),[]));
  assert.equal(JSON.stringify(errorBody(Error('sensitive'))).includes('sensitive'),false);
});

test('only local, explicitly authorized callers may opt in to a writable Codex turn',()=>{
  for(const ctx of [{origin:'lan',authorized:true},{origin:'local'},{origin:'plugin',authorized:true}])assert.throws(()=>assertLocal(ctx));
  assertLocal({origin:'local',authorized:true});
  assert.equal(writeMode({source:'codex'}),'default');
  assert.equal(writeMode({source:'codex',allowWrite:true,write:true}),'acceptEdits');
  for(const source of ['claude','gemini','pi'])assert.throws(()=>writeMode({source,allowWrite:true,write:true}));
  assert.throws(()=>writeMode({source:'codex',write:true}));
  assert.equal(exposure('deepseek',{platform:'darwin'}).handoff,false);
  assert.equal(exposure('codex',{privateWorkspace:true}).handoff,false);
  assert.equal(exposure('codex').remote,false);
});

test('approval binds the exact thread, turn, option and a single-use ticket',async()=>{
  const key='crush1.'+'a'.repeat(64),seen=[];
  const book=new Approvals(p=>seen.push(p),{timeout:60});
  const binding={key,turn:'r1',native:'t1',write:true};
  const data={sessionId:'t1',toolCall:{title:'编辑 README.md',kind:'edit',toolCallId:'i1'},
    options:[{kind:'allow_once',optionId:'yes'}]};
  for(const extra of [{sessionId:'t2'},{options:[...data.options,...data.options]},{options:[{kind:'allow_always',optionId:'yes'}]},
    {toolCall:{...data.toolCall,title:' '}}])assert.equal(await book.offer(binding,{...data,...extra}),CANCELLED);
  assert.equal(await book.offer({...binding,write:false},data),CANCELLED);
  const pending=book.offer(binding,data);
  const decision={key,turn:'r1',token:seen[0].token,allow:true};
  assert.throws(()=>book.decide({...decision,turn:'r2'}));
  assert.throws(()=>book.decide({...decision,allow:1}));
  book.decide(decision);
  assert.equal((await pending).outcome.optionId,'yes');
  assert.throws(()=>book.decide(decision));
  const interrupted=book.offer(binding,data);
  book.cancel(key,'r1');
  assert.equal(await interrupted,CANCELLED);
  assert.equal(await book.offer(binding,data),CANCELLED);
  assert.equal(book.pending,0);
});

test('a pending authorization stays single-use and cannot undo a concurrent veto',async()=>{
  const key='crush1.'+'b'.repeat(64),turn='turn-1';
  const data={sessionId:'n1',toolCall:{title:'edit',kind:'edit',toolCallId:'1'},
    options:[{kind:'allow_once',optionId:'yes'}]};
  for(const action of ['deny','cancel','failed','approve']){
    let event,release;
    const book=new Approvals(e=>{event=e;});
    const answer=book.offer({key,turn,native:'n1',write:true},data);
    const decision={key,turn,token:event.token,allow:true};
    const waiting=new Promise(resolve=>{release=resolve;});
    const checked=book.decide(decision,async()=>{
      await waiting;
      if(action==='failed')throw Error('unavailable');
    });
    assert.throws(()=>book.decide(decision,()=>true),{kind:'stale'});
    assert.throws(()=>book.decide(decision),{kind:'stale'});
    assert.equal(book.pending,1);
    if(action==='deny')assert.deepEqual(book.decide({...decision,allow:false}),{status:'denied'});
    if(action==='cancel')book.cancel(key,turn);
    release();
    if(action==='approve'){
      assert.deepEqual(await checked,{status:'allowed-once'});
      assert.equal((await answer).outcome.optionId,'yes');
    }else{
      await assert.rejects(checked,action==='failed'?/unavailable/:{kind:'stale'});
      assert.equal(await answer,CANCELLED);
    }
    assert.equal(book.pending,0);
    assert.throws(()=>book.decide(decision),{kind:'stale'});
  }
});
