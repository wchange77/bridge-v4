import assert from 'node:assert/strict';
import test from 'node:test';
import { chatPage, renderBotReply } from '../../static/views/pod_chat.js';
import {
  diffWindowRange, filterAuditEvents, handoverReview, normalizeRecallSlice, recallTextParts,
  skillMention, skillOptions, TerminalStream,
  type AuditEvent, type HandoverDoc, type TerminalStreamHost,
} from './workbench.ts';

test('a 12,345-line diff paints bounded rows at every scroll position', () => {
  const total = 12345;
  for (let first = 0; first <= total; first += 79) {
    for (const height of [44, 140, 190, 387]) {
      const window = diffWindowRange(first * 20 + 5, height, 20, total);
      assert.ok(window.end - window.start <= Math.ceil(height / 20) + 33);
      assert.equal(window.topPx + window.bottomPx + (window.end - window.start) * 20, total * 20);
      assert.ok(window.start <= first && window.end > Math.min(total - 1, first));
    }
  }
  assert.deepEqual(diffWindowRange(40, 100, 0, total), { start:0, end:0, topPx:0, bottomPx:0 });
});

test('shrinking the diff while scrolled to the old end retains a valid last window', () => {
  const window = diffWindowRange(200000, 190, 20, 7, 2);
  assert.deepEqual(window, { start:0, end:7, topPx:0, bottomPx:0 });
});

const handover: HandoverDoc = {
  project_id:'demo', work_id:'wk-20261201-2200-1234', author:'alice', title:'Review', source_markdown:'old\nstay',
  recall_ids:[], status:'in_review',
  annotations:[
    { id:'a', op:'strike', line_start:1, line_end:1, author:'bob', decision:'accepted' },
    { id:'b', op:'insert', line_start:0, line_end:0, author:'bob', decision:'accepted', text:'new' },
    { id:'c', op:'insert', line_start:2, line_end:2, author:'cat', decision:'rejected', text:'never show' },
    { id:'d', op:'comment', line_start:2, line_end:2, author:'cat', decision:'pending', text:'not part of final copy' },
  ],
};

test('one-click handover copy honors only the finalized server text and counts undecided notes', () => {
  assert.equal(handoverReview({ ...handover, final_markdown:'new\nstay' }).finalText, null);
  assert.equal(handoverReview(handover).pending, 1);
  const final = handoverReview({ ...handover, status:'finalized', final_markdown:'new\nstay' });
  assert.equal(final.finalText, 'new\nstay');
  assert.equal(final.finalText?.includes('not part of final copy'), false);
  assert.equal(handoverReview({ ...handover, status:'finalized', final_markdown:'' }).finalText, '');
});

const recall = {
  id:'rc-0011223344556677', kind:'kb', content:'例🙂', offset:8, limit:16, sha256:'a'.repeat(64),
};

test('recall paginates in UTF-8 bytes, clamps invalid continuations and keeps the last page terminal', () => {
  assert.equal(normalizeRecallSlice({ ...recall, has_more:true, total_bytes:48 }).returnedBytes, 7);
  assert.equal(normalizeRecallSlice({ ...recall, has_more:true, total_bytes:48, next_offset:8 }).nextOffset, 15);
  assert.equal(normalizeRecallSlice({ ...recall, has_more:true, total_bytes:48, next_offset:80 }).nextOffset, 15);
  assert.equal(normalizeRecallSlice({ ...recall, truncated:false, byte_len:15, next_offset:16 }).nextOffset, null);
  assert.equal(normalizeRecallSlice({ ...recall, content:'', has_more:true, total_bytes:48 }).hasMore, false);
  assert.equal(normalizeRecallSlice({ ...recall, next_offset:15 }).nextOffset, 15);
});

test('recall matches punctuation and Unicode as literal text without destroying no-match pages', () => {
  const content = '🙂[a]+ — 🙂[A]+ <probe data-value="2"> & 值';
  assert.deepEqual(recallTextParts(content, '🙂[A]+').filter((part) => part.match).map((part) => part.text), ['🙂[a]+', '🙂[A]+']);
  assert.deepEqual(recallTextParts(content, ' no '), [{ text:content, match:false }]);
  assert.deepEqual(recallTextParts('', 'x'), []);
});

const calls: AuditEvent[] = [
  { ts:1, surface:'git_gate', verdict:'allow', actor:'Lin', work_id:'wk-20261201-2200-1234', action:'read', target:'src/a.ts', risk_flags:[], detail:'' },
  { ts:2, surface:'clean', verdict:'block', action:'submit', target:'src/b.ts', risk_flags:['scope_boundary'], detail:'public fixture' },
  { ts:3, surface:'mcp', verdict:'confirm', actor:'Lin', action:'review', target:'src/c.ts', risk_flags:[], detail:'authorization needed' },
];

test('Calls returns every status on empty input and searches localized labels, work id and flags', () => {
  assert.deepEqual(filterAuditEvents(calls, '', ' '), calls);
  assert.deepEqual(filterAuditEvents(calls, '', ' Git 门卫 1234 '), [calls[0]]);
  assert.deepEqual(filterAuditEvents(calls, 'block', 'SCOPE public'), [calls[1]]);
  assert.deepEqual(filterAuditEvents(calls, '', 'Lin 需确认'), [calls[2]]);
  assert.deepEqual(filterAuditEvents(calls, 'confirm', 'scope'), []);
});

test('skill mentions do not intercept selected text, escaped identifiers, or mail', () => {
  for (const word of ['foo@bar', 'test+ref@repo', '前缀@skill', '@@review']) assert.equal(skillMention(word, word.length), undefined);
  assert.equal(skillMention('Inspect @review', 9, 12), undefined);
  assert.deepEqual(skillMention('先查 @TEAM/reV', 12), { start:3, end:12, query:'TEAM/reV' });
  assert.deepEqual(skillMention('先查 @', 4), { start:3, end:4, query:'' });
  assert.equal(skillMention('@' + 'a'.repeat(81), 82), undefined);
  assert.deepEqual(skillOptions('team', ['team/inspect', '@team/review', 'team/inspect', 'bad label']), ['@team/inspect', '@team/review']);
});

test('chat history bounds rows without skipping the oldest displayed cursor', () => {
  assert.deepEqual(chatPage(null), { messages:[], hasEarlier:false });
  const input = Array.from({ length:2000 }, (_, i) => ({ id:i + 1 }));
  const latest = chatPage(input);
  assert.equal(latest.hasEarlier,true);
  assert.deepEqual([latest.messages.length,latest.messages[0].id,latest.messages.at(-1)?.id], [60,1941,2000]);
  assert.equal(chatPage(input.slice(0,60)).hasEarlier,false);
});

const nextTurn = () => new Promise<void>((done) => setImmediate(done));

test('terminal reconnect resumes at the durable offset and ignores duplicated pushed output', async (t) => {
  let fail = false;
  const reads: number[] = [], output: number[] = [];
  let interruptions = 0;
  const stream = new TerminalStream({
    async read(_id, offset) {
      reads.push(offset);
      if (fail) throw Error('offline fixture');
      return { start:offset, end:offset + 2, bytes:[offset, offset + 1] };
    },
    async write(bytes) { output.push(...bytes); },
    reset(rolledOver) { assert.equal(rolledOver, false); },
    closed() { interruptions += 1; },
  });
  t.after(() => stream.dispose());
  stream.setEventDriven(true);
  stream.select(1);
  stream.show(true);
  await nextTurn();
  fail = true;
  stream.reconnect();
  await nextTurn();
  assert.equal(interruptions, 1);
  assert.equal(stream.currentOffset, 2);
  stream.reconnect();
  await nextTurn();
  assert.equal(interruptions, 1);
  fail = false;
  stream.reconnect();
  await nextTurn();
  stream.push({ id:1, start:2, end:5, bytes:[2,3,4] });
  assert.deepEqual(reads, [0,2,2,2]);
  assert.deepEqual(output, [0,1,2,3,4]);
});

test('terminal recovery retries automatically after an interrupted read', { timeout:2000 }, async (t) => {
  const recovered = Promise.withResolvers<Uint8Array>();
  const offsets: number[] = [];
  let notices = 0;
  const stream = new TerminalStream({
    async read(_id, offset) {
      offsets.push(offset);
      if (offsets.length === 1) throw Error('interrupted fixture');
      return { start:offset, end:offset + 1, bytes:[7] };
    },
    async write(bytes) { recovered.resolve(bytes); },
    reset() {},
    closed() { notices += 1; },
  });
  t.after(() => stream.dispose());
  stream.setEventDriven(true);
  stream.select(1);
  stream.show(true);
  assert.deepEqual([...await recovered.promise], [7]);
  assert.deepEqual(offsets, [0,0]);
  assert.equal(notices, 1);
});

test('terminal discards stale I/O when a different session is selected during recovery', async (t) => {
  const writes: number[] = [];
  const held = Promise.withResolvers<Awaited<ReturnType<TerminalStreamHost['read']>>>();
  const stream = new TerminalStream({
    read: (id, offset) => id === 1 ? held.promise : Promise.resolve({ start:offset, end:offset + 1, bytes:[42] }),
    async write(bytes) { writes.push(...bytes); }, reset() {}, closed() { assert.fail('live session closed'); },
  });
  t.after(() => stream.dispose());
  stream.setEventDriven(true);
  stream.select(1);
  stream.show(true);
  stream.select(2);
  held.resolve({ start:0, end:3, bytes:[1,2,3] });
  await nextTurn();
  assert.deepEqual(writes, [42]);
  assert.equal(stream.currentOffset, 1);
});

test('a gap in the event stream is read back before accepting a pushed tail', async (t) => {
  const writes: number[] = [];
  const stream = new TerminalStream({
    async read(_id, offset) {
      return offset === 0 ? { start:0, end:2, bytes:[0,1] } : { start:2, end:4, bytes:[2,3] };
    },
    async write(bytes) { writes.push(...bytes); },
    reset(rolledOver) { assert.equal(rolledOver, false); },
    closed() { assert.fail('terminal closed'); },
  });
  t.after(() => stream.dispose());
  stream.setEventDriven(true);
  stream.select(1);
  stream.show(true);
  await nextTurn();
  stream.push({ id:1, start:4, end:6, bytes:[4,5] });
  await nextTurn();
  assert.deepEqual(writes, [0,1,2,3,4,5]);
});

class TextNodeFixture {
  tag: string;
  textContent = '';
  children: TextNodeFixture[] = [];
  attributes = new Map<string, string>();
  constructor(tag: string) { this.tag = tag; }
  append(...children: TextNodeFixture[]) { this.children.push(...children); }
  setAttribute(name: string, value: string) { this.attributes.set(name, value); }
  addEventListener() {}
}

test('bot markup renders DOM-only code, quotes and lists; markup-like tokens remain text', (t) => {
  const original = Object.getOwnPropertyDescriptor(globalThis, 'document');
  Object.defineProperty(globalThis, 'document', { configurable:true, value:{
    createElement: (name: string) => new TextNodeFixture(name),
    createTextNode: (text: string) => Object.assign(new TextNodeFixture('#text'),{ textContent:text }),
  } });
  t.after(() => {
    if (original) Object.defineProperty(globalThis, 'document', original);
    else Reflect.deleteProperty(globalThis, 'document');
  });
  const fence = String.fromCharCode(96).repeat(3);
  const raw = '<pecan-probe data-sentinel="fixture">& text</pecan-probe>';
  const content = [raw, '> comment', '* item', '2. ordered', fence + 'txt', raw, fence].join('\n');
  const reply: TextNodeFixture = renderBotReply(content);
  assert.deepEqual(reply.children.map((node) => node.tag), ['p','blockquote','ul','ol','small','pre','button','span']);
  assert.equal(reply.children[0].textContent, raw);
  assert.equal(reply.children[5].children[0].textContent, raw);
  const unmatched: TextNodeFixture = renderBotReply(fence + '\n' + raw);
  assert.equal(unmatched.children[0].children[0].textContent, raw);
  const rich: TextNodeFixture = renderBotReply([
    'Read [docs](https://docs.example.com/guide) or `sample`.',
    '', '- first', '  - nested', '', '| column | status |', '| --- | :--- |', '| field | ready |',
    '', '[private](https://user:fake-credential@docs.example.com/)',
  ].join('\n'));
  assert.equal(rich.children[0].children.find((node) => node.tag === 'a')?.attributes.get('href'),'https://docs.example.com/guide');
  assert.equal(rich.children[0].children.find((node) => node.tag === 'code')?.textContent,'sample');
  assert.equal(rich.children[1].children[0].children[0].tag,'ul');
  assert.equal(rich.children[2].children[0].tag,'table');
  assert.equal(rich.children[3].children[0].textContent,'private');
});
