import assert from 'node:assert/strict';
import { test } from 'node:test';
import { buildMcpClientConfig, matchDiscoveredRepo, proofChecks, type TestView } from './desk.ts';
import {
  agyConfirmText,
  auditSurfaceLabel,
  auditVerdictInfo,
  classifyDiffLine,
  diffWindowRange,
  egressPrefillValues,
  formatAgyProbe,
  formatAuditTime,
  formatCleanConfirm,
  formatDelayMs,
  formatDiffExplain,
  formatRecallMeta,
  formatToolSummary,
  isValidRecallId,
  isValidWorkId,
  needsEgressConfirm,
  normalizeRecallSlice,
  parseRecallIdList,
  proxySelectConfirmText,
  reconcileTerminalFrame,
  resolveIntent,
  restoredFocusKey,
  sourceValue,
  statusLine,
  terminalPollDelay,
  recallTextParts,
  skillMention,
  TerminalStream,
  updateTerminal,
  validateHandoverAnnotation,
  validateTailscaleHealAction,
  validateTailscalePingTarget,
} from './workbench.ts';

test('optional native results never fabricate a completed check', () => {
  assert.deepEqual(proofChecks(),{ ancestry:false,tests:false,scope:false,review:false });
  const result: TestView = { output:'',proof:{
    work_id:'wk-20261202-2100-abd0',commit:'',ancestry:true,scope:true,exit_code:null,review:false,
    diff_stat:{ files:0,insertions:0,deletions:0 },
  } };
  assert.deepEqual(proofChecks(result),{ ancestry:true,tests:false,scope:true,review:false });
  result.proof.exit_code = 0;
  result.proof.review = true;
  assert.deepEqual(proofChecks(result),{ ancestry:true,tests:true,scope:true,review:true });
});

test('IPC fallbacks preserve scope and reject malformed optional review inputs', () => {
  assert.match(proxySelectConfirmText('media','fixture',undefined,false).scope,/不修改只读/);
  assert.equal(formatAgyProbe(null).canDelegate,false);
  assert.match(formatAgyProbe({ installed:true,version:' ',acp_supported:false }).badge,/版本未知/);
  assert.equal(auditVerdictInfo('constructor').state,'idle');
  assert.equal(auditSurfaceLabel(''),'未知入口');
  assert.equal(parseRecallIdList(Array.from({ length:33 }, () => 'rc-1234567890abcdef').join(',')).ok,false);
  assert.deepEqual(parseRecallIdList('rc-1234567890abcdef，rc-1234567890abcdef'),{ ok:true,ids:['rc-1234567890abcdef'] });
  for (const [op,start,end,max,reason] of [
    ['strike',0,0,0,'正文为空'],['strike',1,1,1.1,'正文为空'],['strike',1.5,2,2,'整数'],['strike',1,1.1,2,'整数'],
    ['comment',0,1,2,'批注行号'],['comment',2,1,2,'批注行号'],['comment',1,4,2,'批注行号'],
    ['insert',-1,-1,2,'新增锚点'],['insert',3,3,2,'新增锚点'],['insert',0,1,2,'起止行号'],
  ] as const) {
    const checked = validateHandoverAnnotation(op,start,end,'fixture',max);
    assert(!checked.ok);
    assert(checked.error.includes(reason));
  }
});

test('large and malformed page inputs retain literal text and valid selection bounds', () => {
  const text = 'A'.repeat(18000);
  const parts = recallTextParts(text,'A');
  assert.equal(parts.length,16385);
  assert.equal(parts.at(-1)?.match,false);
  assert.deepEqual(recallTextParts('abc','a'.repeat(121)),[{ text:'abc',match:false }]);
  assert.deepEqual(recallTextParts('hello','HELL'),[{ text:'hell',match:true },{ text:'o',match:false }]);
  for (const caret of [-1,NaN,0.5,11]) assert.equal(skillMention('@x',caret),undefined);
  assert.equal(skillMention('🚢@' + 'a'.repeat(80),83)?.query.length,80);
  assert.equal(skillMention('a@' + 'a'.repeat(80),82),undefined);
});

test('sparse older IPC metadata is readable without inventing a next page or test status', () => {
  const sample = { id:'rc-1234567890abcdef',kind:'kb',content:'',offset:-1,limit:NaN,sha256:'' };
  const empty = normalizeRecallSlice(sample);
  assert.equal(empty.offset,0);
  assert.equal(empty.limit,16384);
  assert.equal(empty.hasMore,false);
  for (const raw of [
    { ...sample,has_more:true,next_offset:-1 },
    { ...sample,content:'x',returned_bytes:-1,byte_len:2 },
    { ...sample,content:'x',byte_len:1,next_offset:20 },
  ]) assert.equal(normalizeRecallSlice(raw).nextOffset,null);
  for (const raw of [
    { ...sample,content:'例',next_offset:4 },
    { ...sample,content:'例',has_more:true },
    { ...sample,content:'例',byte_len:12 },
  ]) assert(normalizeRecallSlice(raw).hasMore);
  assert.match(formatRecallMeta(0,0,'',false),/SHA-256 —/);
  assert.equal(formatAuditTime(1e90),'—');

  const delta = { source:'',risk_level:'medium',change_kind:'',review_focus:'',summary:'',files:0,insertions:0,deletions:0,
    risks:[' ', 'fixture'],file_list:[] };
  assert.deepEqual(formatDiffExplain(delta).risks,['fixture']);
  assert.equal(formatDiffExplain(delta).riskState,'waiting_approval');
  const unknown = formatDiffExplain({ ...delta,risk_level:'unknown',files:4,change_kind:'proto',review_focus:'unknown' });
  assert.equal(unknown.riskLabel,'风险未知');
  assert.equal(unknown.summary,'没有返回改动摘要。');
  assert.match(formatCleanConfirm([],undefined,true).scope,/要求人工二次确认/);
  assert.equal(formatCleanConfirm([],[' warning '],false).confirmGuard,false);
  const tool = { terminal_id:1,files_changed:0,insertions:0,deletions:0,last_command:null,test_status:'running',highlights:[] };
  assert.equal(formatToolSummary(tool).statusState,'running');
  assert.equal(formatToolSummary({ ...tool,test_status:'failed' }).statusState,'failed');
});

test('status line gives actual partner and confirmation counts', () => {
  assert.equal(statusLine(true, 2, 1), '已连接，2 位伙伴，1 件待确认');
  assert.equal(statusLine(false, 0, 0), '本机未连接，0 位伙伴，0 件待确认');
});

test('terminal exit wins over stale running or approval events', () => {
  const sessions = new Map();
  updateTerminal(sessions, { id: 1, state: 'exited', exit_code: 0 });
  updateTerminal(sessions, { id: 1, state: 'running', exit_code: null });
  updateTerminal(sessions, { id: 2, state: 'waiting_approval', exit_code: null });
  assert.equal(sessions.get(1).state, 'exited');
  assert.equal(sessions.get(2).state, 'waiting_approval');
});

test('LAN brain can suggest a known action but failure and malformed values go manual', async () => {
  assert.equal(await resolveIntent(' 差异 ', async (text) => text === '差异' ? 'git_diff' : null), 'git_diff');
  assert.equal(await resolveIntent(' 差异 ', async () => { throw Error('offline'); }), 'manual');
  assert.equal(await resolveIntent(' 差异 ', async () => ({ command: 'rm' })), 'manual');
  assert.equal(await resolveIntent(' ', async () => assert.fail('empty text reached LAN')), 'manual');
});

test('skill context gets a single handle prefix and empty fields remain empty', () => {
  assert.equal(sourceValue('SKILL', ' @@review '), '@review');
  assert.equal(sourceValue('REF', '  docs/guide.md  '), 'docs/guide.md');
  assert.equal(sourceValue('SKILL', '  '), '');
});

test('row focus restores by stable key and never shifts onto another session after removal', () => {
  assert.equal(restoredFocusKey(['session:2', 'session:3'], 'session:2'), 'session:2');
  assert.equal(restoredFocusKey(['session:1', 'session:3'], 'session:2'), undefined);
  assert.equal(restoredFocusKey(['session:1', 'session:2'], null), undefined);
});

test('egress proxy switches warn about running Cage and require confirmation', () => {
  assert.equal(needsEgressConfirm('OPENAI', null), true);
  assert.equal(needsEgressConfirm('PROXY', 'OpenAI'), true);
  assert.equal(needsEgressConfirm('PROXY', null), false);
  const warning = proxySelectConfirmText('OPENAI', 'OPENAI-A', 'OpenAI', false);
  assert.equal(warning.action, '切换固定出口节点');
  assert.match(warning.scope, /Claude Cage.*熔断/);
  const cageWarning = proxySelectConfirmText('PROXY', 'HK-01', null, true);
  assert.match(cageWarning.scope, /Claude Cage/);
  const autoReset = proxySelectConfirmText('PROXY', '', null, false);
  assert.equal(autoReset.action, '恢复代理分组自动选路');
});

test('tailscale safety validators allow only safe heal actions and clean peer targets', () => {
  assert.equal(validateTailscaleHealAction('clear_exit'), 'clear_exit');
  assert.equal(validateTailscaleHealAction('up'), 'up');
  assert.equal(validateTailscaleHealAction('down'), null);
  assert.equal(validateTailscaleHealAction('set --exit-node=ubuntu'), null);
  assert.equal(validateTailscalePingTarget('ubuntu'), true);
  assert.equal(validateTailscalePingTarget('100.64.0.1'), true);
  assert.equal(validateTailscalePingTarget('-c'), false);
  assert.equal(validateTailscalePingTarget('ubuntu;id'), false);
  assert.equal(formatDelayMs(118), '118 ms');
  assert.equal(formatDelayMs(null), '—');
});

test('egress prefill populates empty fields and preserves manual edits unless forced', () => {
  assert.deepEqual(egressPrefillValues('', '', { ip: '198.51.100.42', asn: 64513 }, false), {
    ip: '198.51.100.42', asn: '64513', applied: true,
  });
  assert.deepEqual(egressPrefillValues('203.0.113.17', '', { ip: '198.51.100.42', asn: 64513 }, false), {
    ip: '203.0.113.17', asn: '', applied: false,
  });
  assert.deepEqual(egressPrefillValues('203.0.113.17', '64512', { ip: '198.51.100.42', asn: 64513 }, true), {
    ip: '198.51.100.42', asn: '64513', applied: true,
  });
});

test('classifyDiffLine distinguishes meta, hunk, add, del, and context lines', () => {
  assert.equal(classifyDiffLine('diff --git a/src/a.ts b/src/a.ts'), 'meta');
  assert.equal(classifyDiffLine('index 1111111..2222222 100644'), 'meta');
  assert.equal(classifyDiffLine('--- a/src/a.ts'), 'meta');
  assert.equal(classifyDiffLine('+++ b/src/a.ts'), 'meta');
  assert.equal(classifyDiffLine('new file mode 100644'), 'meta');
  assert.equal(classifyDiffLine('deleted file mode 100644'), 'meta');
  assert.equal(classifyDiffLine('rename from old.ts'), 'meta');
  assert.equal(classifyDiffLine('similarity index 98%'), 'meta');
  assert.equal(classifyDiffLine('Binary files a/x and b/x differ'), 'meta');
  assert.equal(classifyDiffLine('@@ -10,4 +10,8 @@ export function demo()'), 'hunk');
  assert.equal(classifyDiffLine('+added line'), 'add');
  assert.equal(classifyDiffLine('-removed line'), 'del');
  assert.equal(classifyDiffLine(' unchanged context'), 'text');
  assert.equal(classifyDiffLine(''), 'text');
});

test('diffWindowRange handles 50,000 lines across top, middle, bottom, overscroll, and zero height', () => {
  const total = 50_000;
  const lineHeight = 20;
  const totalPx = total * lineHeight;

  // Top of 50,000-line diff
  const top = diffWindowRange(0, 200, lineHeight, total, 10);
  assert.deepEqual(top, { start: 0, end: 20, topPx: 0, bottomPx: (total - 20) * lineHeight });
  assert.equal(top.topPx + (top.end - top.start) * lineHeight + top.bottomPx, totalPx);

  // Middle scroll (line 25,000, partial-line scroll offset)
  const mid = diffWindowRange(25_000 * lineHeight + 5, 190, lineHeight, total, 12);
  assert.equal(mid.start, 24_988);
  assert.equal(mid.end, 25_022);
  assert.equal(mid.topPx + (mid.end - mid.start) * lineHeight + mid.bottomPx, totalPx);

  // Bottom exact & overscroll past end clamp cleanly
  const bottom = diffWindowRange(totalPx, 200, lineHeight, total, 10);
  assert.deepEqual(bottom, { start: 49_980, end: 50_000, topPx: 49_980 * lineHeight, bottomPx: 0 });
  assert.equal(bottom.topPx + (bottom.end - bottom.start) * lineHeight + bottom.bottomPx, totalPx);

  // Negative overscroll clamps to 0
  assert.deepEqual(diffWindowRange(-250, 200, lineHeight, total, 10), top);

  // Zero viewport height (hidden / pre-layout) still preserves exact total height and bounded slice
  const zeroView = diffWindowRange(0, 0, lineHeight, total, 16);
  assert.deepEqual(zeroView, { start: 0, end: 16, topPx: 0, bottomPx: (total - 16) * lineHeight });
  assert.equal(zeroView.topPx + (zeroView.end - zeroView.start) * lineHeight + zeroView.bottomPx, totalPx);
  assert.deepEqual(diffWindowRange(0, 0, lineHeight, total, 0), { start: 0, end: 0, topPx: 0, bottomPx: totalPx });

  // Degenerate / empty / small diffs
  assert.deepEqual(diffWindowRange(0, 200, lineHeight, 0, 10), { start: 0, end: 0, topPx: 0, bottomPx: 0 });
  assert.deepEqual(diffWindowRange(0, 200, 0, total, 10), { start: 0, end: 0, topPx: 0, bottomPx: 0 });
  assert.deepEqual(diffWindowRange(100, 200, lineHeight, 5, 10), { start: 0, end: 5, topPx: 0, bottomPx: 0 });
});

test('reconcileTerminalFrame deduplicates, slices partial overlap, and signals rollover reset', () => {
  // Exact contiguous chunk
  assert.deepEqual(reconcileTerminalFrame(0, 0, 3, [65, 66, 67]), {
    reset: false, nextOffset: 3, bytes: [65, 66, 67],
  });
  // Duplicate / already-seen chunk
  assert.deepEqual(reconcileTerminalFrame(10, 4, 10, [1, 2, 3, 4, 5, 6]), {
    reset: false, nextOffset: 10, bytes: [],
  });
  assert.deepEqual(reconcileTerminalFrame(10, 0, 5, [1, 2, 3, 4, 5]), {
    reset: false, nextOffset: 10, bytes: [],
  });
  // Partial overlap writes only unseen suffix [offset - start ..]
  assert.deepEqual(reconcileTerminalFrame(10, 7, 13, [70, 80, 90, 100, 110, 120]), {
    reset: false, nextOffset: 13, bytes: [100, 110, 120],
  });
  // Gap (ring buffer rolled over while hidden) triggers reset + full chunk
  assert.deepEqual(reconcileTerminalFrame(10, 50, 53, [50, 51, 52]), {
    reset: true, nextOffset: 53, bytes: [50, 51, 52],
  });
  // Fallback poll backoff grows exponentially on idle empty frames and caps at 5s
  assert.equal(terminalPollDelay(0), 75);
  assert.equal(terminalPollDelay(1), 150);
  assert.equal(terminalPollDelay(2), 300);
  assert.equal(terminalPollDelay(3), 600);
  assert.equal(terminalPollDelay(10), 5000);
});

test('TerminalStream completes >64 KiB paginated catchup even when push() interleaves mid-catchup', async () => {
  const page1 = new Array<number>(65536).fill(65); // 'A' * 65536
  const page2 = new Array<number>(100).fill(66);   // 'B' * 100
  const backlog = [...page1, ...page2];            // 65636 bytes total
  const reads: Array<{ id: number; offset: number }> = [];
  const written: number[] = [];
  let resets = 0;
  let closed = 0;
  let stream!: TerminalStream;

  stream = new TerminalStream({
    async read(id, offset) {
      reads.push({ id, offset });
      const end = Math.min(backlog.length, offset + 65536);
      return { start: offset, end, bytes: backlog.slice(offset, end) };
    },
    async write(bytes) {
      for (const byte of bytes) written.push(byte);
      // After page 1 finishes writing (before page 2 runs), interleave pushes from another session
      // and from the active session (partially overlapping the tail of page 2), plus setEventDriven(true).
      if (reads.length === 1) {
        stream.push({ id: 99, start: 0, end: 3, bytes: [88, 88, 88] });
        stream.setEventDriven(true);
        stream.push({ id: 2, start: 65630, end: 65642, bytes: [66, 66, 66, 66, 66, 66, 67, 67, 67, 67, 67, 67] });
      }
    },
    reset() { resets += 1; },
    closed() { closed += 1; },
  });

  stream.select(2);
  stream.show(true);
  await new Promise((resolve) => setTimeout(resolve, 40));

  // Both backlog pages completed and the buffered push's unseen suffix ('C' * 6) was flushed cleanly
  assert.deepEqual(reads, [{ id: 2, offset: 0 }, { id: 2, offset: 65536 }]);
  assert.equal(stream.currentOffset, 65642);
  assert.equal(written.length, 65642);
  assert.deepEqual(written.slice(65634), [66, 66, 67, 67, 67, 67, 67, 67]);

  // Stream is NOT stuck in catchingUp: subsequent pushes render immediately
  stream.push({ id: 2, start: 65642, end: 65645, bytes: [68, 68, 68] });
  assert.equal(stream.currentOffset, 65645);
  assert.deepEqual(written.slice(65642), [68, 68, 68]);

  // Event-driven mode does not schedule idle polling
  await new Promise((resolve) => setTimeout(resolve, 110));
  assert.equal(reads.length, 2);

  // Hidden pane ignores pushes, preserves offset, and catches up on re-show
  stream.show(false);
  stream.push({ id: 2, start: 65645, end: 65648, bytes: [69, 69, 69] });
  assert.equal(stream.currentOffset, 65645);
  backlog.push(67, 67, 67, 67, 67, 67, 68, 68, 68, 69, 69, 69); // up to 65648
  stream.show(true);
  await new Promise((resolve) => setTimeout(resolve, 25));
  assert.equal(reads.length, 3);
  assert.equal(reads[2].offset, 65645);
  assert.equal(stream.currentOffset, 65648);
  assert.deepEqual(written.slice(65645), [69, 69, 69]);
  assert.equal(resets, 1);
  assert.equal(closed, 0);
  stream.dispose();
});

test('handover three-action validator enforces strike/comment/insert boundaries and rejects whole-doc ops', () => {
  assert.deepEqual(validateHandoverAnnotation('strike', 2, 3, '', 5), {
    ok: true, payload: { op: 'strike', line_start: 2, line_end: 3, text: null },
  });
  assert.equal(validateHandoverAnnotation('strike', 1, 1, '不允许文本', 5).ok, false);
  assert.equal(validateHandoverAnnotation('strike', 0, 1, null, 5).ok, false);
  assert.deepEqual(validateHandoverAnnotation('comment', 2, 2, '  核对边界  ', 5), {
    ok: true, payload: { op: 'comment', line_start: 2, line_end: 2, text: '核对边界' },
  });
  assert.equal(validateHandoverAnnotation('comment', 1, 1, '   ', 5).ok, false);
  assert.deepEqual(validateHandoverAnnotation('insert', 0, 0, '顶部补充说明', 5), {
    ok: true, payload: { op: 'insert', line_start: 0, line_end: 0, text: '顶部补充说明' },
  });
  assert.equal(validateHandoverAnnotation('insert', 1, 2, '跨行插入无效', 5).ok, false);
  assert.equal(validateHandoverAnnotation('rewrite', 1, 5, '整篇覆写', 5).ok, false);
  assert.equal(isValidWorkId('wk-20261202-1530-a1b2'), true);
  assert.equal(isValidWorkId('../bad'), false);
  assert.equal(isValidRecallId('rc-0123456789abcdef'), true);
  assert.equal(isValidRecallId('rc-short'), false);
  assert.deepEqual(parseRecallIdList('rc-0123456789abcdef, rc-0123456789abcdef'), {
    ok: true, ids: ['rc-0123456789abcdef'],
  });
  assert.equal(parseRecallIdList('rc-invalid').ok, false);
});

test('diffExplain formatter and tool summary mapper format local model, fallback, and test status', () => {
  const karpo = formatDiffExplain({
    source: 'karpo', risk_level: 'high', change_kind: 'security', review_focus: 'boundaries',
    summary: '加固多步门卫校验', risks: ['需复核跨项目边界'], files: 2, insertions: 34, deletions: 8,
    file_list: [{ path: 'src/guard.rs', insertions: 30, deletions: 5 }],
  });
  assert.equal(karpo.sourceLabel, '局域网小模型');
  assert.equal(karpo.riskLabel, '高风险');
  assert.equal(karpo.riskState, 'failed');
  assert.equal(karpo.changeKind, '安全/门卫加固');
  assert.equal(karpo.statText, '2 个文件 · +34 / -8');

  const fallback = formatDiffExplain({
    source: 'local_fallback', risk_level: 'low', change_kind: 'fix', review_focus: 'tests',
    summary: '离线摘要', risks: [], files: 1, insertions: 3, deletions: 1, file_list: [],
  });
  assert.equal(fallback.sourceLabel, '离线摘要');
  assert.equal(fallback.riskLabel, '低风险');
  assert.equal(fallback.riskState, 'passed');

  const summary = formatToolSummary({
    terminal_id: 2, files_changed: 3, insertions: 42, deletions: 7,
    last_command: 'npm test', test_status: 'passed', highlights: ['PASS 12/12', '  ', 'h2', 'h3', 'h4'],
  });
  assert.equal(summary.statText, '3 文件 · +42 / -7');
  assert.equal(summary.commandText, 'npm test');
  assert.equal(summary.statusState, 'passed');
  assert.equal(summary.statusLabel, '测试通过');
  assert.deepEqual(summary.highlights, ['PASS 12/12', 'h2', 'h3']);
  assert.equal(formatToolSummary(null).statusState, 'idle');
});

test('recall slice normalization handles both vessel_recall and local_recall pagination shapes', () => {
  const vessel = normalizeRecallSlice({
    id: 'rc-0123456789abcdef', kind: 'kb', content: 'chunk-one', offset: 0, limit: 16384,
    byte_len: 32000, returned_bytes: 16384, truncated: true, next_offset: 16384, sha256: 'a'.repeat(64),
  });
  assert.equal(vessel.totalBytes, 32000);
  assert.equal(vessel.hasMore, true);
  assert.equal(vessel.nextOffset, 16384);
  assert.match(formatRecallMeta(16384, 32000, vessel.sha256, vessel.hasMore), /16384 \/ 32000 B.*可继续加载/);

  const local = normalizeRecallSlice({
    id: 'rc-abcdef0123456789', kind: 'agy_delegate', content: '你好世界', offset: 0, limit: 12,
    total_bytes: 24, has_more: true, sha256: 'b'.repeat(64),
  });
  assert.equal(local.returnedBytes, 12);
  assert.equal(local.totalBytes, 24);
  assert.equal(local.hasMore, true);
  assert.equal(local.nextOffset, 12);

  const done = normalizeRecallSlice({
    id: 'rc-abcdef0123456789', kind: 'agy_delegate', content: 'tail', offset: 20, limit: 12,
    total_bytes: 24, has_more: false, sha256: 'b'.repeat(64),
  });
  assert.equal(done.hasMore, false);
  assert.equal(done.nextOffset, null);
});

test('clean guard warnings, Calls audit badges, and agy probe/mode helpers format safely', () => {
  const normal = formatCleanConfirm([{ path: '/pub/a.bin', blake2b: 'aa' }], [], false);
  assert.equal(normal.confirmGuard, false);
  assert.equal(normal.action, '同盘搬移，可恢复');

  const guarded = formatCleanConfirm([{ path: '/pub/a.bin', blake2b: 'aa' }], ['批量文件超过阈值 (12 >= 10)'], true);
  assert.equal(guarded.confirmGuard, true);
  assert.equal(guarded.action, '高风险确认 · 同盘搬移');
  assert.match(guarded.scope, /多步门卫预警[\s\S]*批量文件超过阈值/);

  assert.equal(auditSurfaceLabel('git_gate'), 'Git 门卫');
  assert.deepEqual(auditVerdictInfo('block'), { state: 'failed', label: '阻断 block' });
  assert.deepEqual(auditVerdictInfo('confirm'), { state: 'waiting_approval', label: '待确认 confirm' });
  assert.deepEqual(auditVerdictInfo('allow'), { state: 'passed', label: '放行 allow' });
  assert.match(formatAuditTime(1733110000), /^\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/);
  assert.equal(formatAuditTime(0), '—');

  const ready = formatAgyProbe({ installed: true, version: '1.5.2', acp_supported: true });
  assert.equal(ready.canAcp, true);
  assert.equal(ready.canDelegate, true);
  assert.match(ready.badge, /1\.5\.2/);
  const noAcp = formatAgyProbe({ installed: true, version: '1.4.0', acp_supported: false });
  assert.equal(noAcp.canAcp, false);
  assert.equal(noAcp.canDelegate, true);
  assert.equal(formatAgyProbe({ installed: false, version: null, acp_supported: false }).canDelegate, false);
  assert.match(agyConfirmText('acp', '/pub/repo', 'main', '修 bug').action, /agy acp/);
  assert.match(agyConfirmText('delegate', '/pub/repo', 'main', '查性能').action, /agy -p/);
});

test('skill completion respects the caret, excludes emails, and keeps manual handles', async () => {
  const { skillMention, skillOptions } = await import('./workbench.ts');
  assert.deepEqual(skillMention('check @re then run', 9), { start: 6, end: 9, query: 're' });
  assert.deepEqual(skillMention('检查（@reView）', 6), { start: 3, end: 10, query: 're' });
  assert.equal(skillMention('friend@review', 13), undefined);
  assert.equal(skillMention('keep @review here', 7, 10), undefined);
  assert.deepEqual(skillOptions('RE', ['review', '@review', 'release', 'other', 'bad space']), ['@review', '@release']);
  assert.deepEqual(skillOptions('team/check', []), ['@team/check']);
  assert.deepEqual(skillOptions('', ['bad space', '@']), []);
});

test('recall highlights a literal keyword without changing the original text', async () => {
  const { recallTextParts } = await import('./workbench.ts');
  const content = '前 <Tag>[a]+ 后 <tag>[A]+';
  const parts = recallTextParts(content, '<tag>[a]+');
  assert.deepEqual(parts.filter(({ match }) => match).map(({ text }) => text), ['<Tag>[a]+', '<tag>[A]+']);
  assert.equal(parts.map(({ text }) => text).join(''), content);
});

test('Calls filters compose and preserve chronological input order', async () => {
  const { filterAuditEvents } = await import('./workbench.ts');
  const common = { ts: 0, action: 'read', surface: 'mcp', target: 'guide.md', detail: '', actor: 'Alice' };
  const events = [
    { ...common, verdict: 'allow', risk_flags: [] },
    { ...common, verdict: 'confirm', risk_flags: ['needs_review'] },
    { ...common, verdict: 'block', target: 'other.md', risk_flags: [] },
  ];
  assert.deepEqual(filterAuditEvents(events, 'confirm', 'ALICE review'), [events[1]]);
  assert.deepEqual(filterAuditEvents(events, 'allow', 'A GUIDE'), [events[0]]);
  assert.deepEqual(filterAuditEvents(events, 'block', 'guide'), []);
});

test('host auto-discovery matcher and loopback MCP config builder produce safe structured outputs', () => {
  const discovered = [
    { name: 'bridge-oss', path: '/fixture/work/bridge-oss', branch: 'main', suite: 'cargo' as const },
    { name: 'web-kit', path: '/fixture/work/web-kit', branch: 'dev', suite: 'npm' as const },
  ];
  assert.equal(matchDiscoveredRepo('bridge-oss', undefined, discovered)?.path, '/fixture/work/bridge-oss');
  assert.equal(matchDiscoveredRepo('alpha', 'org/mirror-web-kit', discovered)?.path, '/fixture/work/web-kit');
  assert.equal(matchDiscoveredRepo('unknown', 'org/missing', discovered), undefined);

  const sample = 'fixture-'.repeat(4);
  const raw = buildMcpClientConfig('localhost:49199', sample);
  const parsed = JSON.parse(raw);
  assert.deepEqual(parsed, {
    mcpServers: {
      'bridge-desktop': {
        type: 'http',
        url: 'http://localhost:49199/mcp',
        headers: {
          Authorization: 'Bearer ' + sample,
        },
      },
    },
  });
});
