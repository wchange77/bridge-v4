import test from 'node:test';
import assert from 'node:assert/strict';
import { childInput, childReason, returnStatus, matchesTeam, pendingChild, submitChild, type Team } from './home-children-logic.ts';
import type { CardView } from './home-logic.ts';

const card = { scope:'desk', project:'alpha', work_id:'parent', run_id:'local', round:2 } as CardView;
const team: Team = { scope:'desk', project:'alpha', work_id:'parent', run_id:'local', round:2,
  member:'alice',recipients:['alice','bob'],head_sha:'a'.repeat(40),parent:null,phase:null,blocked:null,children:[] };
function child(id: string, path = 'src'): Team['children'][number] {
  return { work_id:id, to_member:'bob', phase:'queued', paths:[path], head_sha:null, status:'accepted',
    depends_on:[], required:true, agent:'codex' };
}

test('选做子任务执行中也须等它停写，未接单或已停写则不阻塞主卡', () => {
  const c = { ...child('one'), required:false };
  assert.match(returnStatus([{...c,phase:'running'}]), /选做子任务在执行，主卡暂不能交回/);
  for (const phase of ['failed','queued','returned'] as const) assert.doesNotMatch(returnStatus([{...c,phase}]), /暂不能交回/);
  assert.match(returnStatus([child('two')]), /仍需 1 项交回/);
});

test('同级子任务只用主卡、核对过的目录和现有依赖', () => {
  const data = { ...team, children:[child('one')] };
  assert.ok(matchesTeam(card,data));
  assert.equal(matchesTeam({...card,run_id:'two'},data),false);
  assert.equal(matchesTeam({...card,scope:'other'},data),false);
  assert.equal(matchesTeam({...card,round:3},data),false);
  const spec = childInput(data,'处理列表','bob','src/卡片\ntests',['one'],true);
  assert.deepEqual(spec.paths,['src/卡片','tests']);
  assert.equal(spec.required,true);
  for (const dir of ['../file','lib//app','.git',['C:', 'src'].join('\\'),'', '/etc','a\na']) {
    assert.throws(() => childInput(data,'处理','bob',dir,[],true));
  }
  assert.throws(() => childInput(data,'处理','bob','a',['other'],true));
  assert.throws(() => childInput(data,'处理','other','a',[],true));
  assert.throws(() => childInput(data,'a'.repeat(161),'bob','a',[],true));
});

test('两项正在执行、同目录和依赖未交回时等待，失败仍需重试', () => {
  const a = child('a'); const b = child('b','docs');
  const data = { ...team,children:[a,b] };
  a.phase = 'running'; b.phase = 'running';
  assert.match(childReason(child('c','test'),data),/两条/);
  assert.match(childReason(child('c','SRC/file'),data),/同目录/);
  const dep = {...child('c','test'),depends_on:['a']};
  a.phase = 'failed';
  assert.match(childReason(dep,data),/等待依赖/);
  assert.match(childReason(a,data),/重试/);
  a.phase = 'returned'; a.head_sha = 'a'.repeat(40);
  assert.equal(childReason(dep,data),'可以开工');
  assert.equal(childReason(child('c','docs2'),data),'可以开工');
});

test('子任务双击与掉线后重查使用同号，切换身份或目标不沿用', async () => {
  const saved = new Map<string,string>();
  const ids = new Set<string>();
  let lost = true;
  const invoke = async (_cmd: string, {query}: {query:{request_id:string}}) => {
    ids.add(query.request_id);
    if (lost) throw Error('dropped');
    return {project_id:'alpha', work_id:'one', to_member:'bob'};
  };
  Object.assign(globalThis,{ localStorage:{ getItem:(k:string) => saved.get(k) ?? null,
    setItem:(k:string,v:string) => saved.set(k,v),removeItem:(k:string) => saved.delete(k)},
    window:{__TAURI_INTERNALS__:{invoke}} });
  const spec = childInput(team,'目标内容','bob','tests',[],true);
  await assert.rejects(submitChild(card,spec,() => true), /dropped/);
  assert.equal(pendingChild({...card,scope:'other'}),null);
  assert.ok(![...saved.values()].join('').includes('目标内容'));
  await assert.rejects(submitChild(card,{...spec,required:false},() => true), /未核实/);
  await assert.rejects(submitChild(card,spec,() => true), /dropped/);
  lost = false;
  assert.equal((await submitChild(card,null,() => true))?.work_id,'one');
  assert.equal(pendingChild(card),null);
  assert.equal(ids.size,1);
  assert.equal(await submitChild(card,spec,() => false),undefined);
  assert.equal(ids.size,1);
});
