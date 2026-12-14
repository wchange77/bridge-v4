import { test } from 'node:test';
import assert from 'node:assert/strict';
import { verification, validArtifacts, type ArtifactView } from './home-inspection-artifacts.ts';
import type { InspectionCard } from './home-inspection-logic.ts';

const head = 'a'.repeat(40);
const sha = 'c'.repeat(64);
const origin = { project:'alpha', work_id:'wk-20261213-0800-aabb', scope:'u1', run_id:'run-1', round:1, device:'desktop' };
const card = { ...origin, checked:{ commit:head } } as InspectionCard;
const item = { kind:'report', name:'report.json', device:'desktop', sha256:sha, visibility:'details', status:'pending' } as const;
const report = { tests:3, failed:0, skipped:1, exit_code:0 };
const result = { index:0, actual:sha, recorded:head, source_commit:head, status:'matched', report } as const;
const page: ArtifactView = { ...origin, head, check:null, current:true, version:'b'.repeat(64), source:'manifest',
  items:[item], detail:result };
const file = { index:0, version:page.version };

test('只能在原卡的同一执行、同一清单中打开获准材料', () => {
  assert.ok(validArtifacts(card,page,file));
  assert.ok(validArtifacts(card,{...page, detail:null}));
  for (const changed of [{project:'beta'},{run_id:'r2'},{scope:'u2'},{round:2},{head:'0'.repeat(40)}]) {
    assert.equal(validArtifacts(card,{...page,...changed},file),false);
  }
  assert.equal(validArtifacts(card,page,{...file,index:1}),false);
  assert.equal(validArtifacts(card,page,{...file,version:sha}),false);
  const hidden = { ...page, items:[{...item,visibility:'presence' as const}] };
  assert.equal(validArtifacts(card,hidden,file),false);
  assert.equal(verification(hidden),'unavailable');
  for (const name of ['/shared/out','../cross','https://example.invalid/log']) {
    assert.equal(validArtifacts(card,{...page,items:[{...item,name}]},file),false);
  }
});

test('新清单不能给旧截图、错误摘要、未跑测试或失败结果标有效', () => {
  assert.equal(verification(page),'matched');
  assert.equal(verification({...page,current:false}),'older');
  assert.equal(verification({...page,detail:{...result,actual:'e'.repeat(64)}}),'mismatch');
  assert.equal(verification({...page,items:[{...item,kind:'screenshot'}],detail:{...result, recorded:'b'.repeat(40)}}),'older');
  assert.equal(verification({...page,items:[{...item,kind:'screenshot'}]}),'unavailable');
  assert.equal(verification({...page,items:[{...item,kind:'installer'}]}),'matched');
  for (const patch of [{failed:1},{tests:0},{skipped:3},{exit_code:99}]) {
    assert.equal(verification({...page,detail:{...result,report:{...report,...patch}}}),'failed');
  }
});
