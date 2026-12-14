// Playwright serializes this function into an otherwise normal browser context.
export function installDesktopFixture() {
  const calls = [];
  const counts = { cards_view: 0, terminal_read: 0, desktop_snapshot: 0, local_git_diff_window: 0, local_git_diff: 0 };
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
  // 连没连舰艇：首页的「连接舰艇」抽屉会断开、再连上。
  let linked = true;
  let endpoint = null;
  let clean = { enabled: true, roots: ['/fixture/public'] };
  let moved = false;
  let proxyNow = 'OPENAI-B';
  let exitNodeActive = true;
  const accepted = [];
  const children = new Map();
  const execution = { phase:'active', owner_device:'old', device:'target', can_write:false, round:1,
    head_sha:'f'.repeat(40), target_device:null, target_sha:null };
  let help = ['校验公开文档', '复核发布说明'].map((goal, i) => ({
    goal, project_id: 'alpha', work_id: `wk-20261202-2100-abd${i}`, repo: 'owner/repo', branch: 'work/review',
    prompt: '公开任务说明', criteria: ['检查引用', '验收通过'], to_member: 'desk',
  }));
  const offer = { id: 'fixture-cleanup', targets: [{ path: '/fixture/public/duplicate.bin', blake2b: 'a'.repeat(128) }] };
  const now = Math.floor(Date.now() / 1000);
  // 舰艇出的设备告警（第 3 步）：舰艇主机的仓库盘快满了（严重），alice 的台式机过了 90%。
  let alerts = [
    { id: 'c'.repeat(32), device: '_vessel:host', hub: true, kind: 'disk', level: 'critical', item: 'repos', since: now - 300, used_pct: 96.2 },
    { id: 'd'.repeat(32), device: 'alice:desk', hub: false, kind: 'disk', level: 'warning', item: 'disk-1', since: now - 900, used_pct: 91 },
  ];
  // 第 4 步：出给别人的卡、请你审查、可以合并。舰桥按舰艇的看板和任务板算好给首页。
  const head = 'f'.repeat(40);
  let asks = [
    { kind: 'review', project: 'alpha', work_id: 'wk-20261204-0800-aa01', goal: '给设置页加深色模式', worker: 'bob', reviewer: null, tier: 'standard', head_sha: head },
    { kind: 'merge', project: 'alpha', work_id: 'wk-20261204-0800-aa02', goal: '修导出文件名的转义', worker: 'bob', reviewer: 'desk', tier: 'standard', head_sha: head, base_sha: '1'.repeat(40), acceptance_sha256: '2'.repeat(64) },
    // 这一张已经在本机审着（见下面的审查卡），首页不再出「请你审查」。
    { kind: 'review', project: 'alpha', work_id: 'wk-20261204-0800-aa05', goal: '给表格加排序', worker: 'carol', reviewer: null, tier: 'standard', head_sha: head },
  ];
  let given = [
    { project: 'alpha', work_id: 'wk-20261204-0800-aa01', goal: '给设置页加深色模式', to_member: 'bob', state: 'review',
      progress: { text: '说明：深色模式做完了，跑了 npm test', at: now - 400 }, review: null },
    { project: 'alpha', work_id: 'wk-20261204-0800-aa02', goal: '修导出文件名的转义', to_member: 'bob', state: 'merge', progress: null, review: null },
    { project: 'alpha', work_id: 'wk-20261204-0800-aa03', goal: '补一页使用说明', to_member: 'carol', state: 'doing',
      progress: { text: '进展：目录写好了', at: now - 200 }, review: null },
    { project: 'alpha', work_id: 'wk-20261204-0800-aa04', goal: '把日志改成按天切', to_member: 'carol', state: 'open', progress: null, review: null },
    { project: 'alpha', work_id: 'wk-20261204-0800-aa05', goal: '给表格加排序', to_member: 'carol', state: 'review', progress: null, review: null },
  ];
  // 第 5 步：用完的 Orca 工作树（两棵能清、一棵留着），风向两条。
  let tidy = {
    ready: [
      { scope:'fixture-desk',project:'alpha',key:'tree0',head:'a'.repeat(40),work_id: 'wk-20261203-1700-a8b9', goal: '修复导出文件名乱码', kind: 'work', worktree: '/fixture/orca/bridge-wk-20261203-1700-a8b9', kept: null },
      { scope:'fixture-desk',project:'alpha',key:'tree1',head:'b'.repeat(40),work_id: 'wk-20261203-1600-c0c0', goal: '改按钮颜色', kind: 'review', worktree: '/fixture/orca/bridge-review-wk-20261203-1600-c0c0-aaaaaaaa', kept: null },
    ],
    kept: [{ scope:'fixture-desk',project:'alpha',key:'tree2',head:'c'.repeat(40),work_id: 'wk-20261203-1500-d0d0', goal: '清理日志目录', kind: 'work', worktree: '/fixture/orca/bridge-wk-20261203-1500-d0d0', kept: '有没提交的改动' }],
    checked_at: now,
  };
  const radar = [
    { source: 'feed', id: 'a', title: '某个开源智能体工具发了新版本', summary: '支持在多个工作树之间切换。', url: 'https://news.example/a', published_at: '2026-12-04T01:00:00Z' },
    { source: 'feed', id: 'b', title: '一篇讲代码审查的长文', summary: '', url: 'https://news.example/b', published_at: '2026-12-03T09:00:00Z' },
  ];
  const run = (work_id, goal, phase, extra = {}) => ({
    scope: 'fixture-desk', run_id: 'run-' + work_id, project: 'alpha', work_id, goal, prompt: null, criteria: ['npm', 'test'], agent: 'codex', phase, step: null,
    attention: 'quiet', advice: null, risk: null, reason: null, note: null, worktree: `/fixture/orca/bridge-${work_id}`,
    pin: extra.checked?.passed ? { base_sha: '1'.repeat(40), head_sha: extra.checked.commit, command_sha256: '2'.repeat(64),
      output_sha256: extra.checked.output_sha256, checked_at: extra.checked.at } : null,
    receipt: ['returned','merged'].includes(phase) && !extra.awaiting,
    checked: null, said: null, progress: [], summary: null, asks: [], updated_at: now - 120, ...extra,
  });
  const checked = (files, extra = {}) => ({ commit: 'd'.repeat(40), exit_code: 0, passed: true, files, output_sha256: 'e'.repeat(64),
    tail: 'Ran 12 tests in 0.41s\n\nOK', test_config: [], at: now - 60, ...extra });
  const file = (path, insertions, deletions) => ({ path, insertions, deletions });
  const setup = [
    { key: 'cli', ok: true, text: '命令行：/fixture/bin/orca' },
    { key: 'running', ok: true, text: 'Orca 在运行' },
    { key: 'hooks', ok: true, text: '智能体状态钩子已打开' },
    { key: 'repo', ok: false, text: '/fixture/public/alpha：没登记' },
    { key: 'tools', ok: false, text: '还没装进 Codex', fix: true },
  ];
  let cards = [
    run('wk-20261204-0900-a1f3', '改登录页的报错文案', 'ready', { attention: 'you', advice: 'hand_back', risk: 'safe',
      reason: '验收通过，改了 3 个文件', updated_at: now - 360, base_sha:'1'.repeat(40), round:1,
      used: [
        { kind: 'doc', path: 'alpha/docs/knowledge/copy.md', title: '界面文案规范', at: now - 700 },
        { kind: 'skill', path: 'skills/copywriting@1.2.0', title: 'copywriting', at: now - 650 },
      ],
      checked: checked([file('src/ui/login.ts', 18, 6), file('src/ui/login.css', 4, 1), file('src/i18n/zh.json', 20, 0)]) }),
    run('wk-20261204-0905-b7c2', '把 CI 的测试命令换成 npm run test:ci', 'ready', { attention: 'you', advice: 'hand_back', risk: 'risky',
      reason: '改了验收命令所在的文件：package.json，请先看一眼', updated_at: now - 600,
      checked: checked([file('package.json', 2, 1), file('scripts/ci.mjs', 31, 0)], { test_config: ['package.json'] }) }),
    run('wk-20261204-0910-c4d8', '查缓存的内存泄漏并修掉', 'failed', { attention: 'you', advice: 'nudge', risk: 'safe',
      reason: '验收没过：npm test 退出码 1', updated_at: now - 900,
      checked: checked([file('src/cache/lru.ts', 6, 2)], { passed: false, exit_code: 1,
        tail: 'not ok 2 - evict_lru\n  expected 3, got 4\nnot ok 5 - evict_ttl\n# tests 12\n# fail 2' }),
      asks: [{ id: 1, what: { kind: 'question', text: '要不要顺手把 TTL 的默认值改成 5 分钟？', options: [] }, at: now - 880, reply: null }] }),
    // 停在额度上：Codex 说 3 小时后恢复，到点舰桥自己让它接着做。
    run('wk-20261204-0915-d9e1', '给导出加 CSV 格式', 'waiting', { updated_at: now - 1500,
      note: `额度用完，${new Date((now + 3 * 3600) * 1000).toTimeString().slice(0, 5)} 恢复，到时候自动接着做`,
      quota: { until: now + 3 * 3600, resume_at: now + 3 * 3600 + 5, tries: 0, resumed_at: 0,
        line: "■ You've hit your usage limit. Upgrade to Pro or try again in 3 hours." } }),
    run('wk-20261204-0920-e2f5', '补设置页的键盘导航', 'working', { updated_at: now - 2000,
      said: { text: '验收没过：`npm test` 退出码 1。请修好后提交，然后停下。', at: now - 2400, delivery: { outcome: 'sent', request: 'r-1' } },
      progress: [{ text: '先把 Tab 的顺序理了一遍', at: now - 2300 }, { text: '加了 Esc 关闭弹窗', at: now - 2100 }],
      asks: [
        { id: 1, what: { kind: 'question', text: '快捷键用 Ctrl+K 还是 Ctrl+P？', options: ['Ctrl+K', 'Ctrl+P'] }, at: now - 2050, reply: null },
        { id: 2, what: { kind: 'card', goal: '请 bob 看一下焦点框的样式', to: 'bob' }, at: now - 2020, reply: null },
      ] }),
    run('wk-20261204-0925-f6a7', '升级 xterm 小版本', 'returning', { step: 'test', updated_at: now - 30,
      checked: checked([file('package.json', 1, 1), file('package-lock.json', 12, 12)]) }),
    run('wk-20261203-1700-a8b9', '修复导出文件名乱码', 'merged', { attention: 'unseen', updated_at: now - 7200,
      checked: checked([file('src/export/name.ts', 9, 3)]) }),
    // 审查卡：审 carol 交回的「给表格加排序」，报告写好了，它建议通过。
    run('wk-20261204-0800-aa05', '给表格加排序', 'ready', { kind: 'review', worker: 'carol', attention: 'you', advice: 'pass', risk: 'safe',
      reason: '它审完了，建议通过', updated_at: now - 3000,
      review: { reviewer: 'desk', head_sha: head, base_sha: 'e'.repeat(40), verdict: 'pass',
        text: '看了排序的改动和新加的测试。\n没发现改坏别的。\n结论：通过', at: now - 3000, sent: false, refused: false } }),
  ];
  const touch = (work_id, patch) => {
    const index = cards.findIndex((item) => item.work_id === work_id);
    if (index < 0) throw '本机没有这张卡的记录';
    cards[index] = { ...cards[index], ...patch, updated_at: Math.floor(Date.now() / 1000) };
    return cards[index];
  };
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
    __bridgeEmit(event, payload) { for (const listener of events.get(event) ?? []) listener({ payload }); },
    // 界面测试改一张卡（比如额度恢复了、它接着做了），再 __bridgeEmit('desktop-dirty') 让首页刷新。
    __bridgeTouch: (work_id, patch) => touch(work_id, patch),
    __bridgeReleased: () => { if (execution.phase === 'prepared') execution.phase = 'released'; },
    __bridgeOffer: () => help.push({ ...help[0], work_id:'wk-20261213-0123-abcd', branch:'handback/desk/wk-20261213-0123-abcd',
      goal:'验证接单与开工', task:true, criteria:['npm','test'] }),
    __TAURI_INTERNALS__: {
      transformCallback(callback) { const id = callbacks.size + 1; callbacks.set(id, callback); return id; },
      async invoke(command, args) {
        if (command === 'plugin:event|listen') { events.set(args.event, [...(events.get(args.event) ?? []), callbacks.get(args.handler)]); return 1; }
        if (command.startsWith('card_') && args?.work_id) {
          if (args.scope !== 'fixture-desk' || !args.project) throw Error('缺少原卡项目或身份');
          if (!['card_accept', 'card_start', 'card_review_start', 'card_merge', 'card_execution', 'card_discussion'].includes(command) &&
            !cards.some(c => c.work_id === args.work_id && c.project === args.project && c.run_id === args.run_id)) {
            throw Error('未指定本机原执行');
          }
        }
        if (command === 'card_create' || command === 'card_give') {
          if (args.scope !== 'fixture-desk' || !args.request_id) throw Error('出卡缺少身份或请求号');
        }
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
            return { address: 'localhost:49199', token: 'fixture-'.repeat(4) };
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
          case 'vessel_snapshot': return { accepted, scope: linked ? 'fixture-desk' : null, configured: linked, connected: linked, endpoint, projects: linked ? ['alpha'] : [], help: linked ? help : [],
            cleanup: linked && clean.enabled && !moved ? [offer] : [], alerts: linked ? alerts : [], alerts_note: null,
            sources: linked ? [{ project: 'alpha', checked_at: now, complete: true, available: true, reason: null }] : [],
            member: linked ? 'desk' : null, asks: linked ? asks : [], given: linked ? given : [], team_note: null,
            radar: linked ? radar : [] };
          case 'vessel_local_join_bundle': return null;
          case 'vessel_connect': {
            // 令牌不进记录：只记格式对不对。
            const { token, member_token: member, ...request } = args.request;
            calls.push([command, { ...request, token: /^bvl_[\w-]{32,80}$/.test(token), member_token: member === null ? null : /^bm_[\w-]{32,80}$/.test(member) }]);
            linked = true;
            endpoint = request.endpoint;
            return null;
          }
          case 'vessel_disconnect': calls.push([command]); linked = false; endpoint = null; return null;
          case 'vessel_alert_ack': alerts = alerts.filter((alert) => alert.id !== args.id); calls.push([command, args.id]); return null;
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
          case 'cards_view': counts.cards_view++; return cards;
          case 'orca_setup_view': return setup;
          case 'orca_set_up':
            calls.push([command]);
            setup.forEach((item) => { if (item.key === 'repo') Object.assign(item, { ok: true, text: '/fixture/public/alpha：已登记' }); });
            return setup;
          case 'card_create': {
            calls.push([command, args.project, args.goal]);
            const created = run('wk-20261204-1200-c0de', args.goal, 'working', { project: args.project, updated_at: Math.floor(Date.now() / 1000) });
            cards = [created, ...cards];
            return created;
          }
          case 'card_discussion': {
            const {scope,project,work_id,query} = args;
            calls.push([command,query.op,scope,project,work_id]);
            const known = [...cards,...given].some(c => c.work_id === work_id && c.project === project)
              || project === 'project-18' && work_id === 'wk-20261212-1027-abcd';
            if (!known || query.op !== 'read' || query.offset !== 0 || scope !== 'fixture-desk' || args.run_id)
              throw Error('讨论目标错误');
            return { scope,project,work_id,member_id:'desk',thread_id:31,offset:0,next_offset:null,confirmed:null,
              sources:[{work_id,kind:'summary',source_id:'c'.repeat(64),sha256:'d'.repeat(64),at:now,
                summary:'这张卡的共享记录 · ' + work_id}] };
          }
          case 'card_children': {
            const query = args.query;
            calls.push([command, query.action, args.project, args.work_id]);
            if (query.action === 'status') return {scope:args.scope, project:args.project, work_id:args.work_id,run_id:args.run_id,
              member:'desk',round:1,head_sha:'1'.repeat(40),recipients:['desk','bob'],parent:null,children:[...children.values()]};
            if (query.action === 'create') {
              if (!query.request_id || query.round !== 1 || query.head_sha !== '1'.repeat(40)
                  || query.paths?.[0] !== 'tests' || query.to_member !== 'bob' || !query.required) throw Error('子任务请求错误');
              if (!children.has(query.request_id)) children.set(query.request_id,{...query,agent:'codex',
                project_id:args.project,work_id:'wk-20261213-0202-c111',status:'offered',phase:'queued',head_sha:null});
            }
            return children.get(query.request_id) ?? null;
          }
          case 'card_artifacts': {
            const card = cards.find(c => c.run_id === args.run_id);
            const file = args.query.file;
            calls.push([command, args.project, args.work_id, args.query]);
            if (file && (file.version !== '7'.repeat(64) || file.index !== 1)) throw Error('材料不可见');
            return { scope:args.scope,project:args.project,work_id:args.work_id,run_id:args.run_id,
              version:'7'.repeat(64),head:card.checked.commit,round:1,device:'fixture',source:'manifest',current:true,
              check:{...card.checked,command:card.criteria},
              items:[{kind:'screenshot',visibility:'presence',status:'present'},
                {kind:'report',name:'tests.json',visibility:'details',status:'pending',device:'fixture',sha256:'a'.repeat(64)}],
              detail:file && {index:1,status:'matched',recorded:card.checked.commit,source_commit:card.checked.commit,
                actual:'a'.repeat(64),report:{tests:12,failed:0,skipped:1,exit_code:0}} };
          }
          case 'card_inspect': {
            const card = cards.find(c => c.run_id === args.run_id);
            const { range, file } = args.query;
            calls.push([command, args.project, args.work_id, args.query]);
            if (range !== 'handback' || file && (file.version !== '4'.repeat(64) || file.index !== 0)) throw Error('范围错误');
            return { scope:args.scope,project:args.project,work_id:args.work_id,run_id:args.run_id,range,
              version:'4'.repeat(64),base:card.base_sha,head:card.checked.commit,
              files:[{path:card.checked.files[0].path,status:'M'}],partial:false,round:1,device:'fixture',
              check:{...card.checked,current:true,selected:true,receipt:false,command:card.criteria},
              detail:file && {index:0,lines:[{before:null,after:8,text:'示例修改'}]} };
          }
          case 'card_execution': {
            const { action, seen } = args.query;
            calls.push([command, action, args.project, args.work_id]);
            if (action === 'status') return { state:{...execution, project_id:args.project, work_id:args.work_id},
              local_id:null, local_sha:null, paused:false };
            if (seen.state.phase !== execution.phase || seen.state.head_sha !== execution.head_sha) throw Error('版本已变化');
            if (action === 'prepare' && execution.phase === 'active') {
              Object.assign(execution,{ phase:'prepared',target_device:'target',target_sha:execution.head_sha });
            } else if (action === 'claim' && execution.phase === 'released') {
              Object.assign(execution,{ phase:'active',owner_device:'target',target_device:null,target_sha:null,can_write:true,round:2 });
            } else throw Error('交接顺序错误');
            return null;
          }
          case 'card_accept':
            calls.push([command, args.project, args.work_id]);
            accepted.push([args.project, args.work_id]);
            return null;
          case 'card_start': {
            calls.push([command, args.project, args.work_id]);
            const started = run(args.work_id, help.find((item) => item.work_id === args.work_id)?.goal ?? args.work_id, 'starting');
            cards = [started, ...cards];
            return started;
          }
          case 'card_review_start': {
            calls.push([command, args.project, args.work_id]);
            const ask = asks.find((item) => item.work_id === args.work_id);
            const started = run(args.work_id, ask?.goal ?? args.work_id, 'working', { kind: 'review', worker: ask?.worker ?? 'bob',
              updated_at: Math.floor(Date.now() / 1000),
              review: { reviewer: 'desk', head_sha: ask?.head_sha ?? head, base_sha: 'e'.repeat(40), verdict: null, text: '',
                at: Math.floor(Date.now() / 1000), sent: false, refused: false } });
            cards = [started, ...cards];
            return started;
          }
          case 'card_review_submit': {
            calls.push([command, args.work_id, args.verdict, args.brief, ...(args.note ? [args.note] : [])]);
            const current = cards.find((item) => item.work_id === args.work_id);
            return touch(args.work_id, { phase: 'returned', attention: 'quiet', advice: null, reason: null,
              note: `审查交了：${args.verdict === 'pass' ? '通过' : '要改'}`, review: { ...current.review, verdict: args.verdict, sent: true } });
          }
          case 'card_tidy_view': return tidy;
          case 'card_tidy': {
            calls.push([command, args.targets]);
            const removed = tidy.ready.length;
            tidy = { ready: [], kept: tidy.kept, checked_at: Math.floor(Date.now() / 1000) };
            return { removed, kept: ['「清理日志目录」有没提交的改动'] };
          }
          case 'vessel_open_link': calls.push([command, args.url]); return null;
          case 'vessel_template_catalog':
            calls.push([command,args.scope,args.project]);
            if (args.scope !== 'fixture-desk' || args.project !== 'alpha') throw Error('错误项目');
            return { scope:args.scope,project:args.project,checks:[{id:'desktop_npm',marker:'desktop/package.json'}],
              skills:[{id:'smoke',version:'1.2',sha256:'a'.repeat(64)}],decisions:[] };
          case 'vessel_projects':
            calls.push([command]);
            return Array.from({ length: 19 }, (_, i) => ({ project_id: 'project-' + i, repo: 'repo-' + i,
              path: '/fixture/vessel/repo-' + i, local: false, bound: false }));
          case 'vessel_task_lookup':
            calls.push([command, args.scope, args.project, args.work_id]);
            if (args.work_id !== 'wk-20261212-1027-abcd') throw Error('不可查看');
            return { project: args.project, work_id: args.work_id, goal: '检查时刻表', from_member: 'desk',
              to_member: 'bob', stage: 'open', task: false };
          case 'vessel_project_readiness': {
            calls.push([command, args.project, args.repo]);
            const yes = { available: true, checked_at: now };
            return { view: yes, pull: yes, git_key_count: 4, assign: yes, start: { available: false, reason: '本机未关联', checked_at: now },
              recipients: [{ member: 'desk', access: 'owner' }, { member: 'bob', access: 'handback' }] };
          }
          case 'vessel_pull_project':
            calls.push([command, args.project, args.repo, args.path]);
            return { path: args.path, branch: 'main', updated: true, bound: false };
          case 'card_give':
            calls.push([command, args.project, args.goal, args.to_member, ...(args.check ? [args.check] : [])]);
            given = [{ project: args.project, work_id: 'wk-20261204-1200-a9be', goal: args.goal, to_member: args.to_member, state: 'open',
              progress: null, review: null }, ...given];
            return { project_id: args.project, work_id: given[0].work_id, to_member: args.to_member, status: 'offered' };
          case 'card_give_lookup': return null;
          case 'card_merge':
            calls.push([command, args.project, args.work_id, args.head_sha, args.base_sha, args.acceptance_sha256]);
            asks = asks.filter((item) => item.work_id !== args.work_id);
            given = given.map((item) => item.work_id === args.work_id ? { ...item, state: 'merged' } : item);
            return null;
          case 'card_hand_back': calls.push([command, args.work_id, args.pin, args.include_merge]);
            return touch(args.work_id, { phase: 'returning', step: 'push', attention: 'quiet', advice: null, risk: null, reason: null });
          case 'card_nudge': calls.push([command, args.work_id]);
            return touch(args.work_id, { phase: 'working', attention: 'quiet', advice: null, risk: null, reason: null,
              said: { text: '验收没过，请修好后提交。', at: Math.floor(Date.now() / 1000), delivery: { outcome: 'sent', request: 'r-2' } } });
          case 'card_verify': calls.push([command, args.work_id]);
            return touch(args.work_id, { phase: 'verifying', attention: 'quiet', advice: null, risk: null, reason: null });
          case 'card_retry': calls.push([command, args.work_id]);
            return touch(args.work_id, { phase: 'starting', attention: 'quiet', advice: null, reason: null });
          case 'card_seen': calls.push([command, args.work_id]); touch(args.work_id, { attention: 'quiet' }); return null;
          case 'card_open_orca': calls.push([command, args.work_id]); return null;
          case 'card_answer': {
            calls.push([command, args.work_id, args.ask, args.text]);
            const at = Math.floor(Date.now() / 1000);
            const asks = cards.find((item) => item.work_id === args.work_id).asks
              .map((ask) => ask.id === args.ask ? { ...ask, reply: { text: args.text, at, sent: false, work_id: null } } : ask);
            return touch(args.work_id, { asks });
          }
          case 'card_decide': {
            calls.push([command, args.work_id, args.ask, args.approve]);
            const at = Math.floor(Date.now() / 1000);
            const reply = { text: args.approve ? '出了' : '不出', at, sent: false, work_id: args.approve ? 'wk-20261204-1300-b0b0' : null };
            const asks = cards.find((item) => item.work_id === args.work_id).asks
              .map((ask) => ask.id === args.ask ? { ...ask, reply } : ask);
            return touch(args.work_id, { asks });
          }
          case 'card_tools_install': {
            calls.push([command]);
            const tools = setup.find((item) => item.key === 'tools');
            Object.assign(tools, { ok: true, text: '装好了：Codex 新开的会话里能用', fix: false });
            return { ...tools };
          }
          case 'vessel_open_web':
            if (args.page === 'card') calls.push([command, args.project, args.page, args.work_id, args.scope]);
            else calls.push(args.page ? [command, args.project, args.page] : [command, args.project]);
            return null;
          case 'telemetry_overview': {
            calls.push([command, args.start_ms, args.end_ms, args.year_days]);
            const todayIso = new Date().toISOString().slice(0, 10);
            return {
              degraded: false,
              dropped_events: 0,
              range: {
                total_calls: 6,
                completed_calls: 6,
                error_calls: 0,
                cancelled_calls: 0,
                fresh_input_tokens: 1200,
                cache_read_tokens: 4800,
                cache_write_tokens: 600,
                output_tokens: 900,
                total_tokens: 7500,
                total_cost_usd: 0.12,
                cache_reuse: 0.727,
                cache_read_rate: 0.8,
              },
              daily_rollup: [
                {
                  local_day: todayIso,
                  calls: 6,
                  fresh_input_tokens: 1200,
                  cache_read_tokens: 4800,
                  cache_write_tokens: 600,
                  output_tokens: 900,
                  total_tokens: 7500,
                  total_cost_usd: 0.12,
                },
              ],
            };
          }
          case 'card_hot_handover': {
            calls.push([command, args.work_id]);
            return {
              work_id: args.work_id,
              prompt: '<bridge_handover_data_fixture>\n# 热切换交接包\n已脱敏摘要\n</bridge_handover_data_fixture>',
              omitted_middle: 2,
              canonical_project_key: 'alpha',
            };
          }
          default: throw new Error(`Unexpected fixture command ${command}`);
        }
      },
    },
  });
}
