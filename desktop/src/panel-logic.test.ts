import test from 'node:test';
import assert from 'node:assert/strict';
import { ReviewDraft, handoverLines, handoverPreview, filterReview, groupCalls, callRisk, exportCalls, latencyRank, egressHealth } from './panel-logic.ts';
import { createRecallExpander } from './inc-panels.ts';
import type { AuditEvent, HandoverAnnotation } from './workbench.ts';

const ann = (id: string, op: HandoverAnnotation['op'], start: number, end = start, text?: string): HandoverAnnotation =>
  ({ id,op,line_start:start,line_end:end,text,author:'fixture',decision:'accepted' });

test('undo/redo only changes the local pending decision; reopening history invalidates redo', () => {
  const draft = new ReviewDraft();
  const before = [{ ...ann('__proto__','strike',1), decision:'pending' as const },ann('b','comment',2)];
  draft.undo(); draft.redo();
  draft.change('__proto__','accepted','pending');
  draft.change('b','accepted','accepted');
  assert.deepEqual(draft.decisions(before),[{ id:'__proto__',decision:'accepted' }]);
  assert.equal(draft.project(before)[0].decision,'accepted');
  draft.undo();
  assert.equal(draft.canRedo,true);
  assert.equal(draft.canUndo,false);
  assert.equal(draft.project(before)[0].decision,'pending');
  draft.redo();
  assert.equal(draft.canRedo,false);
  draft.change('b','rejected','accepted');
  draft.change('b','accepted','accepted');
  assert.equal(draft.decisions(before).length,1);
  draft.undo();
  assert.equal(draft.decisions(before).length,2);
  draft.change('__proto__','rejected','pending');
  assert.equal(draft.canRedo,false);
  assert.equal(filterReview(before,'').length,2);
  assert.deepEqual(filterReview(before,'pending'),before.slice(0,1));
  assert.deepEqual(filterReview(before,'comment'),before.slice(1));
});

test('local preview follows Rust line and insertion ordering and surfaces overlapping cuts', () => {
  const block = 'one\r\ntwo\r\nthree\r\n';
  assert.deepEqual(handoverPreview(block,[
    ann('0','insert',0,0,'<header>'), ann('1','strike',2), ann('2','insert',2,2,'after'),
    ann('3','insert',2,2,'after2'), ann('4','comment',3,3,'not included'),
    { ...ann('5','strike',3), decision:'rejected' },
  ]),{ text:'<header>\none\nafter\nafter2\nthree', issue:'' });
  assert.equal(handoverPreview('',[]).text,'');
  assert.equal(handoverPreview('one\r',[]).text,'one\r');
  // 渲染与批注校验共用这一口径：末尾换行不多出一行可点的空行
  assert.deepEqual(handoverLines('a\nb\n'),['a','b']);
  assert.deepEqual(handoverLines(block),['one','two','three']);
  assert.deepEqual(handoverLines(''),[]);
  assert.deepEqual(handoverLines('a\n\nb'),['a','','b']);
  assert.match(handoverPreview(block,[ann('1','strike',1,2),ann('2','strike',2,3)]).issue,/重叠.*L2/);
  for (const bad of [ann('1','strike',0),ann('2','strike',1,4),ann('3','insert',1,2,'extra'),
    ann('4','insert',0),ann('5','strike',1.5),ann('6','strike',2,1),ann('7','strike',-1)]) {
    assert.equal(handoverPreview(block,[bad]).text,null);
  }
});

test('Calls export is allowlist-only; missing and unsafe work keys group together', () => {
  const call: AuditEvent = { ts:1,surface:'mcp',verdict:'allow',target:'private path',
    action:'private action',detail:'private detail',risk_flags:[],actor:'private member' };
  const entries = [call,{ ...call, work_id:'wk-20261202-2100-abd0',verdict:'confirm' },
    { ...call,work_id:'__proto__',surface:'private surface',verdict:'private verdict',risk_flags:['private flag'] }];
  assert.deepEqual([...groupCalls(entries)].map(([id,items]) => [id,items.length]),[['',2],['wk-20261202-2100-abd0',1]]);
  assert(!exportCalls(entries).includes('private'));
  assert.match(exportCalls(entries),/MCP\tconfirm\t0/);
  assert.equal(callRisk(call).state,'idle');
  assert.equal(callRisk(entries[1]).state,'waiting_approval');
  assert.equal(callRisk(entries[2]).state,'waiting_approval');
  assert.equal(callRisk({ ...call,verdict:'block' }).state,'failed');
  assert.equal(callRisk({ ...call,verdict:'unknown' }).text,'风险未知');
});

test('latency keeps unmeasured and offline entries last without mutating IPC results', () => {
  const nodes = [{ delay:10,alive:false },{ delay:150 },{ delay:null },{ delay:10 },{ delay:-1 },{ delay:Infinity },{}];
  assert.deepEqual(latencyRank(nodes),[nodes[3],nodes[1],nodes[2],nodes[4],nodes[5],nodes[6],nodes[0]]);
  assert.equal(egressHealth(false).state,'failed');
  assert.equal(egressHealth(true).state,'waiting_approval');
  assert.equal(egressHealth(true,true).state,'passed');
  assert.equal(egressHealth(true,false).state,'failed');
});

test('createRecallExpander surfaces 409/403 reasons and never offers blind retry on guard errors', async (t) => {
  class StubNode {
    tag: string;
    className = '';
    id = '';
    hidden = false;
    disabled = false;
    type = '';
    min = '';
    max = '';
    value = '';
    maxLength = 0;
    autocomplete = '';
    tabIndex = 0;
    scrollTop = 0;
    textContent = '';
    dataset: Record<string, string> = {};
    attrs = new Map<string, string>();
    children: (StubNode | string)[] = [];
    onclick: (() => void) | null = null;
    oninput: (() => void) | null = null;
    onkeydown: ((event: { key: string; shiftKey?: boolean; preventDefault(): void }) => void) | null = null;
    constructor(tag: string) { this.tag = tag; }
    setAttribute(name: string, value: string) { this.attrs.set(name, value); }
    removeAttribute(name: string) { this.attrs.delete(name); }
    append(...nodes: (StubNode | string)[]) { this.children.push(...nodes); }
    replaceChildren(...nodes: (StubNode | string)[]) { this.children = nodes; }
    focus() {}
    scrollIntoView() {}
    findAll(pred: (n: StubNode) => boolean): StubNode[] {
      const out: StubNode[] = [];
      if (pred(this)) out.push(this);
      for (const child of this.children) if (child instanceof StubNode) out.push(...child.findAll(pred));
      return out;
    }
  }
  const original = Object.getOwnPropertyDescriptor(globalThis, 'document');
  Object.defineProperty(globalThis, 'document', {
    configurable: true,
    value: {
      activeElement: null,
      createElement: (tag: string) => new StubNode(tag),
      createDocumentFragment: () => new StubNode('#fragment'),
      createTextNode: (text: string) => text,
    },
  });
  t.after(() => {
    if (original) Object.defineProperty(globalThis, 'document', original);
    else Reflect.deleteProperty(globalThis, 'document');
  });

  const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

  // 1) 403 Forbidden: surfaces exact reason, disables toggle, never shows blind retry, refuses second click.
  let calls403 = 0;
  const box403 = createRecallExpander('rc-forbid', async () => {
    calls403 += 1;
    throw new Error('舰艇拒绝该请求（HTTP 403）');
  }) as unknown as StubNode;
  const toggle403 = box403.findAll((n) => n.tag === 'button')[0];
  const meta403 = box403.findAll((n) => n.className.includes('recall-meta'))[0];
  toggle403.onclick!();
  await flush();
  assert.equal(calls403, 1);
  assert.match(meta403.textContent, /HTTP 403/);
  assert.equal(toggle403.disabled, true);
  assert.notEqual(toggle403.textContent, '重试召回全文');
  toggle403.onclick!();
  await flush();
  assert.equal(calls403, 1);

  // 2) 409 Confirm with explicit confirmFetcher: surfaces exact reason, disables blind retry, runs confirmFetcher once.
  let calls409 = 0;
  let confirmCalls = 0;
  const box409 = createRecallExpander(
    'rc-confirm',
    async () => {
      calls409 += 1;
      throw new Error('多步门卫需要人工确认（HTTP 409 · bulk_read）：超出单窗阈值');
    },
    12,
    '',
    async (offset, limit, reason) => {
      confirmCalls += 1;
      assert.equal(offset, 0);
      assert.ok(limit > 0);
      assert.match(reason, /超出单窗阈值/);
      return { id: 'rc-confirm', content: 'confirmed-body', offset: 0, limit, byte_len: 14, returned_bytes: 14, truncated: false, sha256: 'a'.repeat(64) };
    },
  ) as unknown as StubNode;
  const buttons409 = box409.findAll((n) => n.tag === 'button');
  const toggle409 = buttons409[0];
  const confirmBtn = buttons409.find((n) => n.textContent === '人工确认后继续')!;
  const meta409 = box409.findAll((n) => n.className.includes('recall-meta'))[0];
  assert.equal(confirmBtn.hidden, true);
  toggle409.onclick!();
  await flush();
  assert.equal(calls409, 1);
  assert.match(meta409.textContent, /超出单窗阈值/);
  assert.equal(toggle409.disabled, true);
  assert.notEqual(toggle409.textContent, '重试召回全文');
  assert.equal(confirmBtn.hidden, false);

  confirmBtn.onclick!();
  await flush();
  assert.equal(confirmCalls, 1);
  assert.equal(confirmBtn.hidden, true);
  assert.equal(toggle409.disabled, false);
  assert.equal(toggle409.textContent, '收起全文');
});
