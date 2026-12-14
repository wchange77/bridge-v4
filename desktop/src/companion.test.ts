import { test } from 'node:test';
import assert from 'node:assert/strict';
import { taskQueue } from './home-queue.ts';
import type { CardView, GivenCard, VesselView } from './home-logic.ts';
import { previews, selectWork } from './companion/tasks.ts';
import { readChoices } from './companion/clothes.ts';

const vessel: VesselView = { scope:'current', connected:true, configured:true, projects:['alpha'], help:[] };
const a = { scope:'current', project:'alpha', work_id:'same', run_id:'r1', phase:'working',
  agent:'codex', note:'变更', goal:'重试', checked:{ files:[{insertions:3,deletions:1}], passed:true } } as CardView;
const b = { ...a, project:'beta', checked:null, goal:'重试另一个项目', note:null };
const given = { project:'gamma', work_id:'same', goal:'等对方接单', to_member:'a', state:'open', progress:null, review:null } as GivenCard;

test('同号卡按项目和执行显示，旧轮次不能借新版验收或另一项目回执', () => {
  const rows = taskQueue([a,b], [], [given]).rows;
  const list = previews(rows, [a,b], vessel, project => project === 'beta');
  const alpha = list.find(x=>x.project==='alpha')!;
  const beta = list.find(x=>x.project==='beta')!;
  assert.match(alpha.changes,/1 个文件.*\+3.*−1/);
  assert.match(alpha.proof,/验收通过.*回执待核对/);
  assert.equal(beta.status,'旧结果，只读');
  assert.equal(beta.canDiscuss,false);
  assert.equal(alpha.canShare,true);
  assert.equal(list.find(x=>x.project==='gamma')!.canShare,false);
  const old = previews([alpha], [{...a,run_id:'r2',receipt:true}], vessel, () => false)[0];
  assert.doesNotMatch(old.proof,/验收通过|已收到/);
  assert.equal(previews(rows,[a,b],{...vessel,connected:false},()=>false).some(x=>x.canShare),false);
});

test('检索项目、任务、描述与卡号，收藏不跨项目，撤权后不留旧行', () => {
  const list = previews(taskQueue([a,b],[],[given]).rows,[a,b],vessel,()=>false);
  const stars = new Set([list.find(x=>x.project==='alpha')!.key]);
  assert.equal(selectWork(list,'same','全部',stars).length,3);
  assert.equal(selectWork(list,'  ALPHA  ','全部',stars).length,1);
  assert.equal(selectWork(list,'重试','收藏',stars).length,1);
  assert.equal(selectWork(list,'变更','全部',stars).length,1);
  assert.equal(selectWork(list,'','待处理',stars).length,0);
  assert.equal(selectWork(list.filter(x=>x.project!=='alpha'),'','收藏',stars).length,0);
});

test('只存外观，四人各记一套，畸形输入不会变成文件路径或任务设置', () => {
  const choice = readChoices('{"id":"nan","seat":"right","motion":"still","scope":"old","clothes":{"nan":{"ear":"drop","scene":"../unknown","work_id":"x"},"lu":{"pin":"leaf"}}}');
  assert.equal(choice.seat,'right');
  assert.equal(choice.id,'nan');
  assert.deepEqual(choice.clothes.nan,{scene:'room',frames:'gold',ear:'drop',pin:'none'});
  assert.equal(choice.clothes.lu.pin,'leaf');
  assert.equal(choice.clothes.su.pin,'orbit');
  assert.equal('scope' in choice,false);
  assert.deepEqual(readChoices('{'),readChoices(null));
  assert.deepEqual(readChoices('{"id":"constructor","seat":["left"]}'),readChoices(null));
  assert.deepEqual(readChoices(JSON.stringify(choice)),choice);
});

test('小伙伴只接收档案里的名字和状态，坏记录和旧版穿搭均可恢复', () => {
  const value = readChoices('{"pet":"collie","petMode":"rest","id":"su"}');
  assert.equal(value.pet,'collie');
  assert.equal(value.petMode,'rest');
  assert.equal(readChoices(JSON.stringify({...value,petMode:'off'})).petMode,'off');
  assert.deepEqual(readChoices('{"pet":"__proto__","petMode":"../rest"}'),readChoices(null));
  assert.equal(readChoices('{"id":"lin","clothes":{"lin":{"pin":"sail"}}}').clothes.lin.pin,'sail');
});
