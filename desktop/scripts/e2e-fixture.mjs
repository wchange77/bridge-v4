// Playwright serializes this function into an otherwise normal browser context.
export function installDesktopFixture() {
  const calls = [];
  const counts = { terminal_read: 0, desktop_snapshot: 0, local_git_diff_window: 0, local_git_diff: 0 };
  const states = [1, 2].map((id) => ({ id, state: 'running', exit_code: null }));
  const callbacks = new Map();
  const events = new Map();
  const diffLines = [
    'diff --git a/src/demo.ts b/src/demo.ts',
    'index 1111111..2222222 100644',
    '--- a/src/demo.ts',
    '+++ b/src/demo.ts',
    '@@ -1,3 +1,2496 @@',
    '-old fixture line',
    '+public fixture',
    ' unchanged context line',
  ];
  for (let i = diffLines.length; i < 2500; i += 1) {
    diffLines.push(i % 3 === 0 ? `+added fixture line ${i}` : i % 3 === 1 ? `-removed fixture line ${i}` : ` context fixture line ${i}`);
  }
  const classify = (line) => /^(diff |index |--- |\+\+\+ |new file|deleted file|rename |similarity |Binary )/.test(line)
    ? 'meta' : line.startsWith('@@') ? 'hunk' : line.startsWith('+') ? 'add' : line.startsWith('-') ? 'del' : 'text';
  const ptyBytes = Array.from(new TextEncoder().encode('\x1b[32mfixture native PTY\x1b[0m'));
  let health = false;
  let clean = { enabled: true, roots: ['/fixture/public'] };
  let moved = false;
  let proxyNow = 'OPENAI-B';
  let exitNodeActive = true;
  let help = ['校验公开文档', '复核发布说明'].map((goal, i) => ({
    goal, project_id: 'alpha', work_id: `wk-20261202-2100-abd${i}`, repo: 'owner/repo', branch: 'work/review',
    prompt: '公开任务说明', criteria: ['检查引用', '验收通过'], to_member: 'desk',
  }));
  const offer = { id: 'fixture-cleanup', targets: [{ path: '/fixture/public/duplicate.bin', blake2b: 'a'.repeat(128) }] };
  const proof = { work_id: help[0].work_id, commit: 'b'.repeat(40), ancestry: true, scope: true, exit_code: 0,
    review: true, diff_stat: { files: 1, insertions: 1, deletions: 0 } };
  const handovers = new Map([
    ['wk-20261202-2100-abd0', {
      project_id: 'alpha',
      work_id: 'wk-20261202-2100-abd0',
      title: '公开文档交接单',
      author: 'alice',
      source_markdown: '# 交接清单\n待删除的旧步骤\n保留的验收步骤',
      recall_ids: ['rc-aaaa1111bbbb2222'],
      status: 'draft',
      annotations: [],
      final_markdown: null,
      final_sha256: null,
      created_at: 1733110000,
      updated_at: 1733110000,
    }],
  ]);
  const localCalls = [
    {
      ts: 1733110100, work_id: 'wk-20261202-2100-abd0', surface: 'clean', action: 'clean_preview',
      target: '/fixture/public/duplicate.bin', risk_flags: ['bulk_clean_batch'], verdict: 'confirm',
      detail: 'fixture multi-step guard check',
    },
    {
      ts: 1733110120, work_id: null, surface: 'agy', action: 'agy_delegate',
      target: 'fixture-repo', risk_flags: [], verdict: 'allow', detail: 'exit=0 bytes=20480 spilled=true',
    },
  ];
  const vesselCalls = [
    {
      id: 1, ts: 1733110150, work_id: 'wk-20261202-2100-abd0', project_id: 'alpha', actor: 'alice',
      surface: 'mcp', action: 'tools/call:search_kb', target: 'docs/guide.md', risk_flags: [], verdict: 'allow',
      detail: 'hits=1 spilled=true',
    },
    {
      id: 2, ts: 1733110180, work_id: 'wk-20261202-2100-abd0', project_id: 'alpha', actor: 'bob',
      surface: 'git_gate', action: 'pre-receive', target: 'refs/heads/handback/bob/demo',
      risk_flags: ['bulk_read_then_egress'], verdict: 'confirm', detail: 'requires human confirmation',
    },
  ];
  const finalizeDoc = (doc) => {
    const lines = doc.source_markdown.split('\n');
    const struck = new Set();
    const inserts = new Map();
    for (const ann of doc.annotations) {
      if (ann.decision !== 'accepted') continue;
      if (ann.op === 'strike') {
        for (let line = ann.line_start; line <= ann.line_end; line += 1) struck.add(line);
      } else if (ann.op === 'insert') {
        if (!inserts.has(ann.line_start)) inserts.set(ann.line_start, []);
        inserts.get(ann.line_start).push(ann.text);
      }
    }
    const out = [];
    if (inserts.has(0)) out.push(...inserts.get(0));
    lines.forEach((line, index) => {
      const no = index + 1;
      if (!struck.has(no)) out.push(line);
      if (inserts.has(no)) out.push(...inserts.get(no));
    });
    doc.status = 'finalized';
    doc.final_markdown = out.join('\n');
    doc.final_sha256 = 'c'.repeat(64);
    return doc;
  };
  Object.assign(window, {
    isTauri: true,
    __bridgeSmoke: calls,
    __bridgeCounts: counts,
    __bridgeEmit(event, payload) { events.get(event)?.({ payload }); },
    __TAURI_INTERNALS__: {
      transformCallback(callback) { const id = callbacks.size + 1; callbacks.set(id, callback); return id; },
      async invoke(command, args) {
        if (command === 'plugin:event|listen') { events.set(args.event, callbacks.get(args.handler)); return 1; }
        switch (command) {
          case 'desktop_snapshot':
            counts.desktop_snapshot += 1;
            return { worktrees: states.map(({ id }) => ({ id: proof.work_id, session: id, path: `/fixture/work-${id}`, scope: `src-${id}`,
              partner: id === 1 ? 'codex' : 'gemini', suite: 'cargo' })),
              slots: [{ id: 'cage', phase: 'frozen', provider: 'personal', terminal: null, reason: '固定出口偏离基线' }],
              cage: { available: true, update: '0.2.4' }, recovery: false, handover: null, issue: null };
          case 'terminal_list': return states;
          case 'terminal_read': {
            counts.terminal_read += 1;
            return { start: args.offset, end: ptyBytes.length, bytes: ptyBytes.slice(args.offset) };
          }
          case 'terminal_resize': return null;
          case 'terminal_input': calls.push([command, args.input]); return null;
          case 'terminal_stop':
            calls.push([command, args.id]);
            for (const state of states.filter(({ id }) => args.id === null || id === args.id)) {
              state.state = 'exited';
              events.get('terminal-state')?.({ payload: { ...state } });
            }
            return null;
          case 'local_git_diff_window': {
            counts.local_git_diff_window += 1;
            const start = Math.max(0, Math.min(diffLines.length, args.start ?? 0));
            const limit = Math.max(0, args.limit ?? 60);
            const slice = diffLines.slice(start, start + limit).map((text) => ({ kind: classify(text), text }));
            return { hash: 'fixture-diff-v1', total_lines: diffLines.length, start, lines: slice };
          }
          case 'local_git_diff':
            counts.local_git_diff += 1;
            return diffLines.join('\n');
          case 'explain_local_diff':
            calls.push([command, args.repo, args.id]);
            return {
              source: 'karpo',
              risk_level: 'medium',
              change_kind: 'security',
              review_focus: 'boundaries',
              summary: '本次改动补充了多步门卫二次确认与交接审批边界检查。',
              risks: ['核对多步清理确认标志透传', '核对跨项目只读隔离'],
              files: 2,
              insertions: 18,
              deletions: 4,
              file_list: [
                { path: 'src/demo.ts', insertions: 12, deletions: 3 },
                { path: 'src/guard.ts', insertions: 6, deletions: 1 },
              ],
            };
          case 'terminal_tool_summary':
            return {
              terminal_id: args.id ?? null,
              files_changed: 2,
              insertions: 18,
              deletions: 4,
              last_command: 'npm test',
              test_status: 'passed',
              highlights: ['PASS 16/16 unit checks'],
            };
          case 'agy_probe':
            return { installed: true, version: '1.5.2-fixture', acp_supported: true };
          case 'host_auto_discover':
            return {
              orca: { installed: true, path: '/usr/local/bin/orca', install_url: 'https://github.com/stablyai/orca/releases' },
              cage: { installed: true, lock_present: true, path: '/usr/bin/claude-cage' },
              agy: { installed: true, version: '1.5.2-fixture', acp_supported: true },
              repos: [
                { name: 'alpha', path: '/fixture/alpha', branch: 'main', suite: 'cargo' },
                { name: 'beta', path: '/fixture/beta', branch: 'dev', suite: 'npm' },
              ],
            };
          case 'local_control':
            return { address: 'localhost:49199', token: 'fixture-loopback-session-secret-only' };
          case 'agy_acp_start':
            calls.push([command, args.repo, args.base, args.suite]);
            return [{ id: 'wk-20261202-2200-a910', session: 2, path: '/fixture/work-agy', scope: 'agy-acp', partner: 'agy', suite: args.suite }];
          case 'agy_delegate':
            calls.push([command, args.repo, args.prompt, args.work_id ?? null]);
            return {
              ok: true,
              summary: 'agy 子代理外包摘要：已完成公开模块复核（超长输出已落盘）',
              recall_id: 'rc-1111222233334444',
              total_bytes: 20480,
              truncated: true,
              exit_code: 0,
            };
          case 'local_recall': {
            calls.push([command, args.id, args.offset ?? 0]);
            const offset = args.offset ?? 0;
            if (offset === 0) {
              return {
                id: args.id, kind: 'agy_delegate', work_id: null, summary: 'local summary',
                content: 'LOCAL_RECALL_PART_1 ', offset: 0, limit: args.limit ?? 16384,
                byte_len: 20480, returned_bytes: 16384, truncated: true, next_offset: 16384,
                sha256: 'd'.repeat(64), created_at: 1733110000,
              };
            }
            return {
              id: args.id, kind: 'agy_delegate', work_id: null, summary: 'local summary',
              content: 'LOCAL_RECALL_PART_2_END', offset, limit: args.limit ?? 16384,
              byte_len: 20480, returned_bytes: 4096, truncated: false, next_offset: null,
              sha256: 'd'.repeat(64), created_at: 1733110000,
            };
          }
          case 'vessel_recall': {
            calls.push([command, args.project, args.id, args.offset ?? 0]);
            const offset = args.offset ?? 0;
            if (offset === 0) {
              return {
                id: args.id, project_id: args.project, kind: 'kb', summary: 'kb summary',
                content: 'VESSEL_RECALL_CHUNK_1 ', offset: 0, limit: args.limit ?? 16384,
                byte_len: 20480, returned_bytes: 16384, truncated: true, next_offset: 16384,
                sha256: 'e'.repeat(64), created_at: 1733110000,
              };
            }
            return {
              id: args.id, project_id: args.project, kind: 'kb', summary: 'kb summary',
              content: 'VESSEL_RECALL_CHUNK_2_DONE', offset, limit: args.limit ?? 16384,
              byte_len: 20480, returned_bytes: 4096, truncated: false, next_offset: null,
              sha256: 'e'.repeat(64), created_at: 1733110000,
            };
          }
          case 'vessel_handover_list':
            return {
              handovers: [...handovers.values()].map((doc) => ({
                project_id: doc.project_id, work_id: doc.work_id, title: doc.title, author: doc.author,
                status: doc.status, annotation_count: doc.annotations.length,
                pending_count: doc.annotations.filter((ann) => ann.decision === 'pending').length,
                final_sha256: doc.final_sha256, created_at: doc.created_at, updated_at: doc.updated_at,
              })),
            };
          case 'vessel_handover_get':
            return structuredClone(handovers.get(args.work_id));
          case 'vessel_handover_create': {
            calls.push([command, args.project, args.work_id]);
            const created = {
              project_id: args.project, work_id: args.work_id, title: args.title, author: 'desk',
              source_markdown: args.source_markdown, recall_ids: args.recall_ids ?? [], status: 'draft',
              annotations: [], final_markdown: null, final_sha256: null, created_at: 1733110200, updated_at: 1733110200,
            };
            handovers.set(args.work_id, created);
            return structuredClone(created);
          }
          case 'vessel_handover_annotate': {
            calls.push([command, args.work_id, args.op, args.line_start, args.line_end]);
            const doc = handovers.get(args.work_id);
            doc.status = 'in_review';
            doc.annotations.push({
              id: `ann-${String(doc.annotations.length + 1).padStart(4, '0')}`,
              op: args.op, line_start: args.line_start, line_end: args.line_end,
              text: args.text ?? null, author: 'reviewer', decision: 'pending', created_at: 1733110250,
            });
            return structuredClone(doc);
          }
          case 'vessel_handover_decide': {
            calls.push([command, args.work_id, args.decisions]);
            const doc = handovers.get(args.work_id);
            for (const item of args.decisions) {
              const target = doc.annotations.find((ann) => ann.id === item.id);
              if (target) target.decision = item.decision;
            }
            return structuredClone(doc);
          }
          case 'vessel_handover_finalize': {
            calls.push([command, args.work_id]);
            const doc = handovers.get(args.work_id);
            return structuredClone(finalizeDoc(doc));
          }
          case 'vessel_calls_timeline':
            return {
              project_id: args.project,
              work_id: args.work_id ?? null,
              calls: args.work_id ? vesselCalls.filter((row) => row.work_id === args.work_id) : vesselCalls,
            };
          case 'local_calls_timeline':
            return args.work_id ? localCalls.filter((row) => row.work_id === args.work_id) : localCalls;
          case 'vessel_snapshot': return { configured: true, connected: true, projects: ['alpha'], help,
            cleanup: clean.enabled && !moved ? [offer] : [] };
          case 'vessel_accept':
            calls.push([command, args.runner]);
            help = help.filter((item) => item.work_id !== args.expected.work_id);
            return { terminal: 2, worktrees: args.runner.kind === 'orca' ? [{ session: 2 }] : [] };
          case 'vessel_catalog':
            if (args.project !== 'alpha') throw new Error('fixture expected project alpha');
            calls.push([command, args.kind]);
            if (args.kind === 'resources') return { resources: [{ uri: 'vessel://kb/alpha' }] };
            if (args.kind === 'kb' || args.kind === 'tree') return {
              hits: [{
                path: 'docs/guide.md', trail: ['Guide', 'Deploy'], excerpt: '公开指引',
                spilled: args.kind === 'kb', recall_id: args.kind === 'kb' ? 'rc-aaaa1111bbbb2222' : null,
                total_bytes: args.kind === 'kb' ? 20480 : undefined,
              }],
            };
            if (args.kind === 'skills') return { format_version: 1, skills: [{ id: 'review', version: '1.2.3', license: 'MIT', sha256: 'a'.repeat(64) }] };
            return { upstream: { ubuntu: { feed_items: [{ title: 'Library release', summary: 'Public bulletin' }] } } };
          case 'vessel_health':
            return { enabled: health, error: null, preview: { status: 'online', disks: [{ used_pct: -52.9, used: -529, total: 1000, free: 1529 }] },
              local: { memory_used_percent: -52.9, load_1m: 3.2, logical_cpus: 4 } };
          case 'vessel_health_set': health = args.enabled; calls.push([command, health]); return null;
          case 'clean_settings': return clean;
          case 'clean_configure': clean = args.settings; calls.push([command, clean]); return null;
          case 'vessel_evidence': return [{ proof, output: 'fixture test passed' }, true];
          case 'clean_preview': return {
            ticket: 'fixture-ticket',
            offer,
            guard_warnings: ['批量清理命中多步门卫预警，请核对路径后再确认'],
            requires_guard_confirm: true,
          };
          case 'clean_cancel': calls.push([command, args.ticket]); return null;
          case 'clean_execute': calls.push([command, args.ticket, Boolean(args.confirm_guard)]); moved = true; return null;
          case 'clean_history': return moved ? [{ id: offer.id, key: 'fixture-key', paths: [offer.targets[0].path] }] : [];
          case 'clean_undo': calls.push([command, args.key]); moved = false; return null;
          case 'local_net_status':
            return {
              source: 'agentd', host: 'fixture-desk', collected_at: 1733110000,
              proxy: {
                available: true, absent: false, port: 7897, listening: true, mode: 'rule', version: '1.19.0', connections: 8,
                groups: [{
                  name: 'OPENAI', type: 'Selector', now: proxyNow, fixed: proxyNow, egress: 'OpenAI',
                  nodes: [
                    { name: 'OPENAI-B', type: 'Selector', alive: true, delay: 112 },
                    { name: 'OPENAI-A', type: 'Selector', alive: true, delay: 164 },
                  ],
                }],
                error: null,
              },
              egress: { ip: '8.8.4.4', asn: 15169, country: 'US', expected_country: 'US', gate_ok: true, source: 'cf_trace' },
              tailscale: {
                installed: true, state: 'Running', version: '1.76.1', tailnet: 'bridge.net', suffix: 'tail1234.ts.net',
                self_name: 'fixture-desk', self_dns: 'fixture-desk.tail1234.ts.net', self_ip: '100.64.0.2',
                exit_node_active: exitNodeActive, exit_node_id: exitNodeActive ? 'node-exit-1' : null, exit_node_name: exitNodeActive ? 'ubuntu' : null,
                health: [], netcheck: { udp: true, ipv4: true, ipv6: false, hard_nat: false, nearest: 'Tokyo', derp: [{ code: 'tok', name: 'Tokyo', ms: 34 }], error: null },
                peers: [
                  { name: 'ubuntu', host: 'ubuntu', dns: 'ubuntu.tail1234.ts.net', os: 'linux', ip: '100.64.0.1', online: true, active: true, mode: 'direct', cur_addr: '192.168.1.10:41641', relay: 'tok', exit_node: exitNodeActive, latency_ms: 2 },
                  { name: 'mac', host: 'mac', dns: 'mac.tail1234.ts.net', os: 'macOS', ip: '100.64.0.3', online: true, active: true, mode: 'relay', cur_addr: '', relay: 'hkg', exit_node: false, latency_ms: 48 },
                ],
                error: null,
              },
              warnings: exitNodeActive ? ['检测到 Tailscale Exit-Node 已开启，易与本地代理形成环路，建议清除 Exit-Node'] : [],
            };
          case 'local_net_egress':
            calls.push([command, args.port]);
            return { ip: '8.8.4.4', asn: 15169, country: 'US', via_proxy: true };
          case 'local_proxy_delay':
            calls.push([command, args.group]);
            return { ok: true, group: args.group, delays: { 'OPENAI-B': 98, 'OPENAI-A': 142 }, error: null };
          case 'local_proxy_select':
            calls.push([command, args.group, args.name, args.confirmEgress]);
            proxyNow = args.name || 'OPENAI-B';
            return { ok: true, group: args.group, now: proxyNow, fixed: proxyNow, error: null };
          case 'local_tailscale_probe':
            calls.push([command, args.kind, args.target]);
            return args.kind === 'ping'
              ? { kind: 'ping', target: args.target, ok: true, latency_ms: 3, via: '192.168.1.10:41641', mode: 'direct', netcheck: null, error: null }
              : { kind: 'netcheck', target: null, ok: true, latency_ms: null, via: 'Tokyo', mode: null, netcheck: { udp: true, ipv4: true, ipv6: false, hard_nat: false, nearest: 'Tokyo', derp: [{ code: 'tok', name: 'Tokyo', ms: 34 }], error: null }, error: null };
          case 'local_tailscale_heal':
            calls.push([command, args.action]);
            if (args.action === 'clear_exit') exitNodeActive = false;
            return { action: args.action, ok: true, message: args.action === 'clear_exit' ? '已清除 Exit-Node' : '已重连 Tailscale' };
          default: throw new Error(`Unexpected fixture command ${command}`);
        }
      },
    },
  });
}
