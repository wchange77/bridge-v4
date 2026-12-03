import assert from 'node:assert/strict';
import test from 'node:test';
import { renderBotReply, safePublicUrl, publicReceipt, topicMatches, createChatDrafts } from '../../static/views/pod_chat.js';
import { missingAttachment } from '../../static/views/pod_shell.js';
import { classifyDiffLine, recallTextParts, skillMention, skillOptions, auditSurfaceLabel } from './workbench.ts';
import { createDiffIndex, displayDiffLine, indexDiffLine } from './diff-index.ts';
import { exportCalls, handoverPreview, ReviewDraft } from './panel-logic.ts';

const safeTags = new Set(['#text','div','p','pre','code','small','button','span','ol','ul','li','blockquote','table','thead','tbody','tr','th','td','a']);
const safeAttrs = new Set(['role','aria-label','tabindex','type','scope','href','target','rel']);
class Probe {
  textContent = '';
  className = '';
  children: Probe[] = [];
  readonly name: string;
  constructor(name: string) { assert(safeTags.has(name),'unexpected browser element ' + name); this.name = name; }
  append(...nodes: Probe[]) { this.children.push(...nodes); }
  setAttribute(name: string, value: string) {
    assert(safeAttrs.has(name),'unexpected browser attribute ' + name);
    if (name === 'href') assert.equal(safePublicUrl(value),value);
  }
  addEventListener() { assert.equal(this.name,'button'); }
}

const publicUrl = 'https://docs.example.com/guide';
const outOfScope = [
  'javascript:', 'vbscript:', 'data:', 'file:', 'http://docs.example.com/', '//docs.example.com/',
  'https://sample-user:sample-pass@docs.example.com/', 'https://@docs.example.com/',
  'https://docs.example.com/?access%5Ftoken=FIXTURE_ONLY', 'https://docs.example.com/#target?token=FIXTURE_ONLY',
  'https://docs.example.com/?options%5Bsecret%5D=FIXTURE_ONLY', 'https://192.168.254.71/',
  'https://[::1]/', 'https://example.lan/', 'https://device.tailnet.ts.net/', 'https://docs.example.com/\u202e',
];
const markers = [
  '<script type="text/plain">fixture</script>', '<svg data-marker="onload">text</svg>',
  '<iframe title="fixture">text</iframe>', '<pecan-probe data-flag="inert">文</pecan-probe>',
  '__proto__', 'constructor', 'prototype', '\x00', '\u202eencoded', '\u2067mixed\u2069',
  '路径: D:\\fixture\\not-a-real-secret', '普通中文与\t空白', '[[][]]]', '?^+*.[a]$',
];
const receiptId = 'wk-20261202-2100-abd0';
const unsafeFixture = 'FIXTURE_ONLY_8931';

test('public URL projection denies private hosts and credential-bearing fields', () => {
  for (const raw of outOfScope) assert.equal(safePublicUrl(raw),null,raw);
  assert.equal(safePublicUrl(publicUrl + '?ref=demo#instructions'),publicUrl + '?ref=demo#instructions');
  assert.equal(safePublicUrl(null),null);
  assert.equal(safePublicUrl('https://'),null);
});

test('12,000 deterministic defensive cases stay inert and bounded across renderers', (t) => {
  const original = Object.getOwnPropertyDescriptor(globalThis,'document');
  Object.defineProperty(globalThis,'document',{ configurable:true,value:{
    createElement:(name: string) => new Probe(name),
    createTextNode:(text: string) => Object.assign(new Probe('#text'),{ textContent:text }),
  } });
  t.after(() => {
    if (original) Object.defineProperty(globalThis,'document',original);
    else Reflect.deleteProperty(globalThis,'document');
  });
  const before = Object.getOwnPropertyDescriptors(Object.prototype);
  const fixture = JSON.parse('{"__proto__":{"sentinel":1},"constructor":{"prototype":{"sentinel":2}},"prototype":"fixture"}');
  const ticks = String.fromCharCode(96).repeat(3);
  const giant = 'a'.repeat(1024*1024);
  const edge = [giant, '\n'.repeat(1024*1024), ticks + ' '.repeat(1024*1024) + '!', ('  '.repeat(2048) + '- nested\n').repeat(130), '['.repeat(1024*1024)];
  let random = 0x41c64e6d, maxMs = 0, maxCase = -1;
  const rnd = (mod: number) => {
    random ^= random << 13; random ^= random >>> 17; random ^= random << 5;
    return (random >>> 0) % mod;
  };
  const draft = new ReviewDraft();
  const annotation = { id:'__proto__', author:'constructor', decision:'pending' as const, op:'insert' as const, line_start:0,line_end:0 };

  for (let n=-150;n<12000;n+=1) {
    const sample = n >= 0 && n < edge.length ? edge[n] : markers[rnd(markers.length)] + n.toString(36) + markers[rnd(markers.length)];
    const url = outOfScope[rnd(outOfScope.length)];
    const raw = sample.length > 1024 ? sample : [sample, '> ' + sample,'- ' + sample,'  - nested',ticks + 'text',sample,ticks,
      '[unlinked](' + url + ') [public](' + publicUrl + ')'].join('\n');
    const start = performance.now();
    const reply = renderBotReply(raw) as unknown as Probe;
    const diff = '+ ' + sample;
    const index = createDiffIndex();
    indexDiffLine(index,n + 150,'diff --git a/public b/' + sample);
    const kind = classifyDiffLine(diff);
    const displayed = displayDiffLine(diff);
    const stripped = handoverPreview('body\n',[{ ...annotation,decision:'accepted',text:sample.slice(0,512) }]);
    const largeSource = sample.length > 65536 ? handoverPreview(sample,[]) : undefined;
    const parts = recallTextParts(sample,sample.length > 1024 ? 'a' : sample.slice(0,6));
    const mention = skillMention(sample,sample.length);
    const options = skillOptions(mention?.query ?? sample,[sample,'@review']);
    const blocked = safePublicUrl(url);
    const receipt = publicReceipt({ ...fixture,id:1,created_at:1,head_sha:unsafeFixture,text:receiptId + ' ' + unsafeFixture });
    const summary = exportCalls([{ ...fixture,ts:1,surface:'__proto__',verdict:'confirm',work_id:sample,
      action:unsafeFixture, target:unsafeFixture, detail:unsafeFixture,risk_flags:[unsafeFixture] }]);
    draft.change('__proto__','accepted','pending');
    const staged = draft.project([annotation]);
    draft.undo();
    const elapsed = performance.now()-start;
    if (n >= 0 && elapsed > maxMs) { maxMs = elapsed; maxCase = n; }
    assert.equal(reply.name,'div');
    assert.equal(kind,'add');
    assert(index.files[0].name.length <= 512 && displayed.length <= 8230);
    assert.equal(parts.map(({ text }) => text).join(''),sample);
    assert(stripped.text?.endsWith('\nbody'));
    if (largeSource) assert.equal(largeSource.text,null);
    assert(options.every((item) => /^@[a-z0-9][a-z0-9_./-]{0,79}$/i.test(item)));
    assert.equal(blocked,null);
    const nodes = [reply];
    while (nodes.length) {
      const node = nodes.pop()!;
      assert(!node.textContent.includes('sample-pass') && !node.textContent.includes('FIXTURE_ONLY'));
      nodes.push(...node.children);
    }
    assert.equal(receipt.text,receiptId + ' · 验收通过');
    assert(!JSON.stringify(receipt).includes(unsafeFixture));
    assert(!summary.includes(unsafeFixture));
    assert.equal(typeof auditSurfaceLabel('constructor'),'string');
    assert.equal(staged[0].decision,'accepted');
  }
  assert.deepEqual(Object.getOwnPropertyDescriptors(Object.prototype),before);
  assert.equal(Object.hasOwn(Object.prototype,'sentinel'),false);
  assert(maxMs < 50,'Case ' + maxCase + ' took ' + maxMs.toFixed(2) + ' ms');
  t.diagnostic(JSON.stringify({ seed:'0x41c64e6d',cases:12000,maxMs,maxCase,unsafeNodes:0,prototypeMutations:0,projectionLeaks:0 }));
});

test('Pod classifiers treat missing optional metadata as unknown, not privileged', () => {
  const row = { id:1 };
  const flags = createChatDrafts();
  assert.equal(topicMatches(row,'gold',[],new Set(),flags.failed),false);
  assert.equal(topicMatches(row,'bot',[],new Set(),flags.failed),false);
  assert.equal(topicMatches(row,'todo',[],new Set(),flags.failed),false);
  assert.equal(topicMatches(row,'',[],new Set(),flags.failed),true);
  assert(topicMatches(row,'gold',[{ thread_id:1 }],new Set(),flags.failed));
  assert(topicMatches({ id:1,has_bot:true },'bot',[],new Set(),flags.failed));
  assert(topicMatches(row,'todo',[{ thread_id:1,status:'accepted' }],new Set(),flags.failed));
  assert(!topicMatches(row,'todo',[{ thread_id:1,status:'returned' }],new Set(),flags.failed));
  flags.failed.add(1);
  assert(topicMatches(row,'todo',[],new Set(),flags.failed));
  assert(!missingAttachment(null));
  assert(!missingAttachment({ id:13,name:'unrelated current file' }));
  for (const item of [{ kind:'missing' },{ status:'missing' },{ available:false }]) assert(missingAttachment(item));
  assert.equal(publicReceipt({text:unsafeFixture}).text,'验收通过');
});
