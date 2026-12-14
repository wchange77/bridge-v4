import assert from 'node:assert/strict';
import { test, type TestContext } from 'node:test';
import { setImmediate as tick } from 'node:timers/promises';
import { templatePicker } from './home-template-ui.ts';
import { setupArtifacts } from './home-inspection-artifacts.ts';
import { setupQueue } from './home-queue.ts';
import type { CardView } from './home-logic.ts';
import type { InspectionCard } from './home-inspection-logic.ts';

// 用受控的按钮事件和延迟回执验证桌面状态变化。真实布局由 ui-home 在浏览器中检查。
class Part extends EventTarget {
  tag = ''; value = ''; textContent = ''; selectedIndex = 0; hidden = false; disabled = false; open = false;
  style = {}; dataset = {}; isConnected = true; src = '';
  children = Object.assign([] as Part[], { item(i: number) { return this[i] ?? null; } });
  parent?: Part;
  append(...items: Part[]) { for (const item of items) { item.parent=this; this.children.push(item); } }
  replaceChildren(...items: Part[]) { this.children.length=0; this.append(...items); }
  before(...items: Part[]) { this.append(...items); }
  after(item: Part) { this.append(item); }
  remove() { if (this.parent) this.parent.children.splice(this.parent.children.indexOf(this),1); }
  insertBefore(item: Part, next: Part | null) {
    item.remove(); item.parent=this;
    this.children.splice(next ? this.children.indexOf(next) : this.children.length,0,item);
  }
  setAttribute() {}
  setSelectionRange() {}
  focus() {}
  getClientRects() { return [1]; }
  onclick() {}
  ontoggle() {}
  onchange() {}
  onerror() {}
  all(): Part[] { return [this,...this.children.flatMap(c=>c.all())]; }
  text() { return this.all().map(c=>c.textContent).join(' '); }
  button(label:string) {
    const b=this.all().find(p=>p.tag==='button' && p.textContent===label);
    assert.ok(b, label); return b;
  }
}

function fixture(t:TestContext, invoke: (name:string, args:any)=>Promise<unknown>) {
  let refresh=()=>{};
  const document=Object.assign(new EventTarget(),{ hidden:false,
    createElement:(tag:string)=>Object.assign(new Part(),{tag}) });
  const window={ __TAURI_INTERNALS__:{invoke},
    setTimeout(fn:()=>void, ms:number) { assert.equal(ms,30000); refresh=fn; return 1; },
    clearTimeout() { refresh=()=>{}; } };
  Object.assign(globalThis,{document,window});
  t.after(()=>{ Reflect.deleteProperty(globalThis,'window'); Reflect.deleteProperty(globalThis,'document'); });
  return {document,refresh:()=>refresh()};
}

const work='wk-20261213-0800-abcd';
const sha='a'.repeat(64), head='b'.repeat(40);
const owner={scope:'device-a',project:'alpha'};

test('只填草稿，修订沿用已核对的引用，撤权或换项目后清空展示', async t=>{
  let origin=owner, revoked=false;
  const f=fixture(t,async(name,args)=>{
    assert.equal(name,'vessel_template_catalog'); assert.deepEqual(args,owner);
    return {...owner,checks:[{id:'desktop_npm',marker:'desktop/package.json'}],
      skills:revoked?null:[{id:'smoke-check',version:'1.2',sha256:sha}],
      decisions:[{work_id:work,id:'answer-3',at:1790000000,sha256:sha}]};
  });
  const form=new Part(), goal=new Part();
  const ui=templatePicker(form as unknown as HTMLFormElement, goal as unknown as HTMLInputElement,()=>origin,()=>false);
  const block=ui.block as unknown as Part;
  const fields=()=>block.all().filter(c=>c.tag==='select');
  form.button('项目模板').onclick(); await tick();
  assert.equal(block.button('填入草稿').disabled,true);
  assert.equal(fields().length,4);
  for (const field of fields()) { field.selectedIndex=1; field.onchange(); }
  assert.equal(block.button('填入草稿').disabled,false);
  goal.value='检查导出';
  block.button('填入草稿').onclick(); await tick();
  assert.match(goal.value,/检查导出.*回归测试/);
  assert.match(ui.read().suffix,/smoke-check@1.2/);
  const draft=ui.read().selection!;
  form.button('修订模板').onclick(); await tick();
  assert.deepEqual(fields().map(c=>c.selectedIndex),[1,1,1,1]);
  block.button('填入草稿').onclick(); await tick();
  assert.equal(goal.value.split('回归测试').length,2);
  await f.refresh(); assert.equal(ui.read().error,'');
  revoked=true;
  await f.refresh(); assert.equal(ui.read().suffix,'');
  assert.match(ui.read().error,/核对/); assert.doesNotMatch(block.text(),/smoke-check|answer-3/);
  block.button('撤下模板').onclick(); assert.equal(goal.value,'检查导出');
  ui.restore(draft); ui.invalidate(draft);
  assert.ok(ui.read().error); assert.equal(ui.read().selection?.skill,undefined);
  ui.restore(); form.button('项目模板').onclick(); await tick();
  assert.equal(fields()[2].disabled,true);
  f.document.hidden=true; f.document.dispatchEvent(new Event('visibilitychange'));
  assert.equal(fields().length,0);
  ui.restore(draft); origin={...owner,project:'beta'};
  assert.ok(ui.read().error); assert.equal(ui.read().suffix,'');
});

test('核对本轮报告和截图，隐藏仅可见状态的文件，关卡后丢弃迟到的详情', async t=>{
  const check={commit:head,output_sha256:sha,at:10,exit_code:0,command:['npm','test']};
  const run={...owner,work_id:work,run_id:'r1',round:1,device:'laptop'};
  const card={...run,checked:check,criteria:check.command} as unknown as InspectionCard;
  const item={kind:'report',name:'report.json',visibility:'details',device:'laptop',sha256:sha,
    status:'pending',source_commit:head,bytes:43};
  const page={...run,current:true,head,check,version:sha,source:'manifest',
    items:[item,{kind:'installer',visibility:'presence',status:'present',name:'hidden.exe'}]};
  let wait=false,fail=false;
  let later!:()=>void;
  fixture(t,async(name,args)=>{
    assert.equal(name,'card_artifacts'); assert.equal(args.run_id,run.run_id);
    if (wait) await new Promise<void>(ok=>{later=ok;});
    if (fail) throw Error();
    const file=args.query.file;
    if (!file) return {...page,detail:null};
    assert.deepEqual(file,{index:0,version:sha});
    return {...page,detail:{index:0,actual:sha,status:'matched',recorded:head,source_commit:head,
      report:{tests:5,skipped:1,failed:0,exit_code:0},png_hex:'89504e470d0a1a0a00'}};
  });
  const host=new Part(), ui=setupArtifacts(host as unknown as HTMLElement);
  const panel=host.children[0];
  ui.show(card,false); panel.open=true;panel.ontoggle();await tick();
  assert.match(panel.text(),/本机复测.*npm test/);assert.doesNotMatch(panel.text(),/hidden.exe/);
  panel.button('核对并查看').onclick();await tick();assert.match(panel.text(),/测试 5 项/);
  item.kind='screenshot';item.name='a.png';
  panel.button('刷新材料').onclick();await tick();
  panel.button('核对并查看').onclick();await tick();
  const image=panel.all().find(p=>p.tag==='img')!;
  assert.match(image.src,/^data:image\/png;base64,/);
  image.onerror();assert.match(panel.text(),/无法解码/);
  fail=true; panel.button('刷新材料').onclick();await tick();
  assert.match(panel.text(),/版本或授权待核对/);
  fail=false;wait=true;
  panel.button('重新核对').onclick();
  ui.show(card,true); later(); await tick();
  assert.equal(panel.hidden,true); assert.doesNotMatch(panel.text(),/a.png|report.json|本机复测/);
});

test('队列保留未变的任务行，只读或撤权时更新对应内容', t=>{
  fixture(t,async()=>assert.fail('画队列不应发请求'));
  const host=new Part(), paint=setupQueue(host as unknown as HTMLElement);
  const card={...owner,work_id:work,run_id:'r1',goal:'核对文件',phase:'working',attention:'quiet'};
  const render=(stale:boolean)=>paint([card as CardView],[],[],stale?'未完整读取':'',()=>stale);
  render(false);
  const row=()=>host.all().find(p=>p.tag==='li');
  const first=row(); assert.ok(first);
  render(false); assert.equal(row(),first);
  render(true); assert.notEqual(row(),first); assert.match(host.text(),/旧结果，只读/);
  paint([],[],[],'',()=>false);
  assert.equal(row(),undefined);assert.equal(host.children[1].hidden,true);
});
