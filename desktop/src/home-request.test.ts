import assert from 'node:assert/strict';
import { test } from 'node:test';
import { lookupRequest, pendingRequest, sendRequest } from './home-request.ts';

test('掉线后重启按原请求核对，不另起卡或代替别人开工', async t => {
  const entries = new Map<string, string>();
  const localStorage = { getItem: (k: string) => entries.get(k) ?? null, setItem: (k: string, v: string) => entries.set(k, v),
    removeItem: (k: string) => entries.delete(k) };
  const origin = { project: 'alpha', scope: 'fixture-a' };
  const input = { goal: '核对日期格式', to_member: 'bob', check: 'desktop_npm' };
  const receipt = { project_id: 'alpha', work_id: 'wk-20261212-1029-a002', status: 'offered', to_member: 'bob' };
  const calls: string[] = [];
  let cached = false;
  let first = '';
  async function invoke(command: string, args: Record<string, string>) {
    calls.push(command);
    assert.equal(args.scope, origin.scope);
    assert.equal(args.project, origin.project);
    assert.equal(args.request_id, pendingRequest(origin)?.request_id);
    if (command === 'card_give_lookup') return cached ? receipt : null;
    if (command === 'card_create') return { ...origin, work_id: receipt.work_id };
    assert.equal(command, 'card_give');
    if (!first) { first = args.request_id; throw Error('掉线'); }
    assert.equal(args.request_id, first);
    cached = true;
    throw Error('回执丢失');
  }
  Object.assign(globalThis, { localStorage, window: { __TAURI_INTERNALS__: { invoke } } });
  t.after(() => { Reflect.deleteProperty(globalThis, 'window'); Reflect.deleteProperty(globalThis, 'localStorage'); });
  const active = () => true;
  await assert.rejects(sendRequest(origin, input, active), /掉线/);
  assert.ok(first.length >= 8);
  assert.doesNotMatch([...entries.values()].join(''), /核对日期|bob|desktop_npm/);
  assert.equal(pendingRequest({ ...origin, scope: 'fixture-b' }), null);
  assert.equal(pendingRequest({ ...origin, project: 'beta' }), null);
  for (const diff of [{ goal: '换目标' }, { to_member: 'carol' }, { check: undefined }]) {
    await assert.rejects(sendRequest(origin, { ...input, ...diff }, active), /原请求/);
  }
  await assert.rejects(sendRequest(origin, input, active), /回执丢失/);
  assert.deepEqual(await lookupRequest(origin, pendingRequest(origin)!), receipt);
  assert.deepEqual(await sendRequest(origin, input, active), { receipt, recovered: true });
  assert.deepEqual(calls, ['card_give', 'card_give_lookup', 'card_give', 'card_give_lookup', 'card_give_lookup']);
  assert.equal(entries.size, 0);
  assert.equal(await sendRequest(origin, input, () => false), null);
  assert.deepEqual(await sendRequest(origin, { ...input, to_member: null }, active), { card: { ...origin, work_id: receipt.work_id } });
  assert.equal(entries.size, 0);
  localStorage.setItem = () => { throw Error('存储已满'); };
  await assert.rejects(sendRequest(origin, input, active), /存储已满/);
  assert.equal(calls.length, 6);
});

test('自派找回的只有收据，等待用户继续原卡，已经交回才释放原号', async t => {
  const entries=new Map<string,string>();
  const localStorage={getItem:(k:string)=>entries.get(k)??null, setItem:(k:string,v:string)=>entries.set(k,v), removeItem:(k:string)=>entries.delete(k)};
  const origin={scope:'second',project:'alpha'};
  const input={goal:'保留草稿',to_member:null,check:undefined};
  let returned=false;
  const calls:string[]=[];
  async function invoke(command:string) {
    calls.push(command);
    if(command==='card_create') throw Error('启动失败');
    return {project_id:'alpha',work_id:'wk-20261204-0900-a1f3',to_member:'alice',status:returned?'returned':'accepted'};
  }
  Object.assign(globalThis,{localStorage,window:{__TAURI_INTERNALS__:{invoke}}});
  t.after(()=>{Reflect.deleteProperty(globalThis,'window');Reflect.deleteProperty(globalThis,'localStorage');});
  const send=()=>sendRequest(origin,input,()=>true);
  await assert.rejects(send(),/启动失败/);
  await assert.rejects(send(),/原卡/);
  assert.equal(entries.size,1);
  returned=true;
  await send();
  assert.equal(entries.size,0);
  assert.deepEqual(calls,['card_create','card_give_lookup','card_give_lookup']);
});
