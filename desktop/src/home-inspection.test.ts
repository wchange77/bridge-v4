import { test } from 'node:test';
import assert from 'node:assert/strict';
import { anchor, evidence, identity, locate, matches, type InspectionCard, type Snapshot } from './home-inspection-logic.ts';

const owner = { scope:'fixture-a', run_id:'run-1', project:'alpha', work_id:'wk-20261213-0400-abcd', device:'linux', round:1 };
const base = 'a'.repeat(40);
const commit = 'b'.repeat(40);
const output = 'd'.repeat(64);
const checked = { commit, passed:true, exit_code:0, output_sha256:output, at:13 };
const card = { ...owner, criteria:['npm','test'], base_sha:base, checked, receipt:true } as InspectionCard;
const line = { before:null, after:12, text:'demo' };
const check = { ...checked, selected:true, receipt:true, current:true, command:card.criteria };
const page: Snapshot = { ...owner, base, head:commit, check, range:'handback', version:'c'.repeat(64),
  files:[{path:'src/app.ts',status:'M'}], partial:false, detail:{index:0, lines:[line]} };

test('批注只认原项目、执行、范围、文件和行，基线与新提交变动均需重新定位', () => {
  const note = anchor(card,page,line)!;
  assert.equal(locate(note,card,page),'here');
  assert.equal(anchor(card,{...page,range:'workspace',head:null},line), null);
  assert.equal(anchor(card,page,{...line,after:3}),null);
  for (const shift of [{scope:'other'},{project:'beta'},{run_id:'run-2'},{work_id:'other'},{device:'mac'}]) {
    assert.equal(locate(note,card,{...page,...shift}),'hidden');
    assert.equal(identity(card,{...page,...shift}),false);
  }
  assert.equal(locate(note,card,{...page,base:'f'.repeat(40)}),'previous');
  assert.equal(locate(note,card,{...page,head:'e'.repeat(40)}),'previous');
  assert.equal(locate(note,card,{...page,detail:{index:0,lines:[{...line,after:13}]}}),'previous');
  assert.equal(locate(note,card,{...page,files:[{path:'src/other.ts',status:'M'}]}),'other-file');
  assert.equal(note.after,12);
  assert.equal(note.head,commit);
});

test('迟到的文件、旧清单和无本轮起点的结果不可展开', () => {
  const query = { index:0, version:page.version };
  assert.equal(matches(card,page,'handback',query),true);
  assert.equal(matches(card,page,'workspace',query),false);
  assert.equal(matches(card,page,'handback',{...query,index:1}),false);
  assert.equal(matches(card,page,'handback',{...query,version:'0'.repeat(64)}),false);
  assert.equal(matches({...card,base_sha:commit},page,'handback',query),false);
  assert.equal(matches({...card,round:0},{...page,range:'round',round:0},'round',query),false);
});

test('命令、提交、测试结果和回执独立核实，工作区与改版不能借用绿灯', () => {
  assert.match(evidence(card,page),/本机验收通过.*已核实这次交回回执/);
  for (const patch of [{output_sha256:'1'.repeat(64)},{command:['other']},{commit:base},{exit_code:1},{at:99}]) {
    assert.doesNotMatch(evidence(card,{...page,check:{...check,...patch}}),/本机验收通过|已核实这次/);
  }
  assert.match(evidence(card,{...page,head:null,range:'workspace'}),/不适用/);
  assert.match(evidence(card,{...page,head:base}),/不适用/);
  assert.match(evidence(card,{...page,check:{...check,receipt:false}}),/未核实这次/);
  assert.match(evidence({...card,receipt:false},page),/未核实这次/);
  assert.match(evidence(card,{...page,check:{...check,current:false}}),/当前工作树提交不同/);
  assert.match(evidence(card,{...page,check:{...check,passed:false}}),/未通过/);
});
