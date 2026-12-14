import assert from 'node:assert/strict';
import test from 'node:test';
import { bytes, fits, key, locate, prepare, ref, type Draft, type Page } from './home-discussion-logic.ts';

const work_id='wk-20261213-0800-abcd';
const card={ scope:'one', project:'alpha', work_id };
const identity={ thread_id:13, member_id:'me' };
const source={ source_id:'a'.repeat(64),work_id,kind:'goal' as const,summary:'目标',at:1700000000,sha256:'b'.repeat(64) };
const page: Page={ ...card,...identity,offset:0,next_offset:null,sources:[source],confirmed:null };
const read={ op:'read' as const,offset:0 };

test('项目同号、切成员、换话题、失效版本和未批准来源均不能显示',()=>{
  assert.equal(fits(card,identity,page,read),true);
  assert.notEqual(key(card),key({...card,project:'beta'}));
  for (const patch of [{project:'beta'},{work_id:'other'},{scope:'new'},{thread_id:1},{member_id:'new'},
    {next_offset:1},{offset:100},{sources:[source,source]}]) {
    assert.equal(fits(card,identity,{...page,...patch},read),false);
  }
  for (const patch of [{kind:'session'},{kind:'__proto__'},{summary:'a'.repeat(321)},
    {source_id:'abc'},{target_id:source.source_id},{work_id:'other'},{at:0}]) {
    assert.equal(fits(card,identity,{...page,sources:[{...source,...patch}]} as Page,read),false);
  }
  assert.equal(locate(page,{...ref(source,0),sha256:'c'.repeat(64)}),undefined);
  assert.equal(fits(card,identity,page,{...read,source_id:'b'.repeat(64)}),false);
});

test('中文按字节计数，阻止输入法合成或只读时发问，重试保持请求号和原版本',()=>{
  const draft:Draft={ target:ref(source,0),text:'字'.repeat(2731) };
  assert.equal(bytes(draft.text),8193);
  assert.equal(prepare(page,draft,false),null);
  draft.text='原卡上的问题';
  assert.equal(prepare(page,draft,true),null);
  assert.equal(draft.request_id,undefined);
  const send=prepare(page,draft,false)!;
  assert.match(send.request_id,/^[a-f0-9]{32}$/);
  assert.deepEqual(prepare(page,draft,false),send);
  assert.equal(prepare({...page,sources:[{...source,source_id:'c'.repeat(64)}]},draft,false),null);
  const posted={...source,source_id:'f'.repeat(64),target_id:source.source_id,kind:'followup' as const,summary:draft.text};
  const confirmed={request_id:send.request_id,source_id:posted.source_id,target_id:source.source_id,message_id:2};
  const reply={...page,sources:[posted],confirmed};
  assert.ok(fits(card,identity,reply,send));
  assert.equal(fits(card,identity,{...reply,confirmed:{...confirmed,request_id:'old'}},send),false);
  assert.equal(fits(card,identity,{...reply,confirmed:{...confirmed,target_id:posted.source_id}},send),false);
  assert.equal(fits(card,identity,{...reply,sources:[{...posted,summary:'不相干的追问'}]},send),false);
});
