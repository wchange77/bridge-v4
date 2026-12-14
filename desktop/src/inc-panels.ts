import { invoke } from './native.ts';
import type { Partner, Suite, Worktree } from './desk.ts';
import { explainOfflineDiff } from './diff-analysis.ts';
import { ReviewDraft, canUseNativeDiffModel, classifyGuardError, handoverLines, handoverPreview, filterReview, groupCalls, callRisk, exportCalls } from './panel-logic.ts';
import {
  agyConfirmText,
  auditSurfaceLabel,
  auditVerdictInfo,
  formatAgyProbe,
  formatAuditTime,
  filterAuditEvents,
  formatDiffExplain,
  formatRecallMeta,
  formatToolSummary,
  handoverDecisionLabel,
  handoverOpLabel,
  handoverReview,
  handoverStatusLabel,
  isValidWorkId,
  normalizeRecallSlice,
  parseRecallIdList,
  recallTextParts,
  validateHandoverAnnotation,
  type AgyDelegateResult,
  type AgyMode,
  type AgyProbe,
  type AuditEvent,
  type DiffExplain,
  type DiffLine,
  type HandoverAnnotation,
  type HandoverDoc,
  type HandoverOp,
  type HandoverSummary,
  type NormalizedRecallSlice,
  type RawRecallSlice,
  type ToolSummaryCard,
} from './workbench.ts';

const el = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const button = (id: string) => el<HTMLButtonElement>(id);
const field = (id: string) => el<HTMLInputElement>(id);
const textarea = (id: string) => el<HTMLTextAreaElement>(id);
const select = (id: string) => el<HTMLSelectElement>(id);
const dialogEl = (id: string) => el<HTMLDialogElement>(id);

const RECALL_PAGE_BYTES = 16384;

function textButton(label: string) {
  const control = document.createElement('button');
  control.type = 'button';
  control.className = 'text-button';
  control.textContent = label;
  return control;
}

async function copyText(text: string, status: HTMLElement, success: string) {
  try {
    await navigator.clipboard.writeText(text);
    status.textContent = success;
    status.dataset.state = 'ok';
  } catch {
    status.textContent = '无法访问剪贴板，请选中文本后手动复制。';
    status.dataset.state = 'error';
  }
}

let recallSequence = 0;

export function createRecallExpander(
  recallId: string,
  fetcher: (offset: number, limit: number) => Promise<RawRecallSlice>,
  hintBytes?: number,
  initialQuery = '',
  confirmFetcher?: (offset: number, limit: number, reason: string) => Promise<RawRecallSlice | null>,
) {
  const box = document.createElement('div');
  box.className = 'recall-box';
  const bar = document.createElement('div');
  bar.className = 'recall-bar';
  const tag = document.createElement('span');
  tag.className = 'mono';
  tag.textContent = hintBytes ? recallId + ' · ' + hintBytes + ' B' : recallId;
  const toggle = textButton('按需召回全文');
  toggle.setAttribute('aria-expanded', 'false');
  const detail = document.createElement('div');
  detail.className = 'recall-detail';
  detail.id = 'recall-' + ++recallSequence;
  toggle.setAttribute('aria-controls', detail.id);
  detail.hidden = true;
  const nav = document.createElement('div');
  nav.className = 'recall-bar';
  const previous = textButton('上一段');
  const more = textButton('加载下一段');
  const jump = textButton('跳读');
  const copy = textButton('复制本页');
  const jumpTo = document.createElement('input');
  jumpTo.type = 'number';
  jumpTo.min = '0';
  const jumpLabel = document.createElement('label');
  jumpLabel.append('起始字节', jumpTo);
  const keyword = document.createElement('input');
  keyword.type = 'search';
  keyword.maxLength = 120;
  keyword.autocomplete = 'off';
  keyword.value = initialQuery;
  const keywordLabel = document.createElement('label');
  keywordLabel.append('本页关键词', keyword);
  const previousHit = textButton('上一处命中');
  const nextHit = textButton('下一处命中');
  const matchesStatus = document.createElement('span');
  matchesStatus.className = 'mono';
  matchesStatus.setAttribute('role','status');
  const meta = document.createElement('p');
  meta.className = 'muted recall-meta';
  meta.setAttribute('role', 'status');
  const confirmRetry = textButton('人工确认后继续');
  confirmRetry.hidden = true;
  const body = document.createElement('pre');
  body.className = 'log recall-body';
  body.tabIndex = 0;
  body.setAttribute('aria-label', '召回正文');
  const previousOffsets = new Map<number, number>();
  const pages = new Map<number, NormalizedRecallSlice>();
  let page: NormalizedRecallSlice | undefined;
  let busy = false;
  let blocked = false;
  let confirmedOffset: number | null = null;
  let matches: HTMLElement[] = [];
  let focusedHit = 0;

  function moveHit(next: number, scroll = false) {
    matches[focusedHit]?.removeAttribute('aria-current');
    focusedHit = matches.length ? (next + matches.length) % matches.length : 0;
    const hit = matches[focusedHit];
    hit?.setAttribute('aria-current','true');
    if (scroll) hit?.scrollIntoView({ block:'nearest' });
    previousHit.disabled = nextHit.disabled = matches.length < 2;
    matchesStatus.textContent = keyword.value.trim() ? (hit ? focusedHit + 1 : 0) + '/' + matches.length + ' 命中' : '';
  }

  function paintBody() {
    const content = page?.content ?? '';
    const rendered = document.createDocumentFragment();
    matches = [];
    for (const part of recallTextParts(content, keyword.value)) {
      if (!part.match) { rendered.append(document.createTextNode(part.text)); continue; }
      const mark = document.createElement('mark');
      mark.textContent = part.text;
      matches.push(mark);
      rendered.append(mark);
    }
    body.replaceChildren(rendered);
    moveHit(0);
  }

  function open(show: boolean) {
    detail.hidden = !show;
    toggle.setAttribute('aria-expanded', String(show));
    toggle.textContent = show ? '收起全文' : page ? '展开全文' : '按需召回全文';
  }

  async function load(offset: number, useConfirm = false, confirmReason = '') {
    if (busy || blocked || !Number.isSafeInteger(offset) || offset < 0) return;
    busy = true;
    confirmRetry.hidden = true;
    open(true);
    body.setAttribute('aria-busy', 'true');
    meta.dataset.state = '';
    meta.textContent = useConfirm ? '正在人工确认后召回…' : '正在按需召回…';
    nav.hidden = !page;
    try {
      let raw: RawRecallSlice | null;
      if (pages.has(offset)) {
        raw = null;
      } else if (useConfirm && confirmFetcher) {
        raw = await confirmFetcher(offset, RECALL_PAGE_BYTES, confirmReason);
        if (!raw) {
          meta.dataset.state = 'error';
          meta.textContent = confirmReason ? `${confirmReason}（已取消确认，未重试）` : '已取消人工确认，未重试。';
          if (!page) {
            toggle.textContent = '需人工确认';
            toggle.disabled = true;
            nav.hidden = true;
          }
          return;
        }
      } else {
        raw = await fetcher(offset, RECALL_PAGE_BYTES);
      }
      const slice = pages.get(offset) ?? normalizeRecallSlice(raw!);
      if (slice.id !== recallId) throw new Error('召回编号与请求不符。');
      pages.set(offset,slice);
      pages.set(slice.offset,slice);
      if (slice.nextOffset !== null) previousOffsets.set(slice.nextOffset, offset);
      page = slice;
      confirmedOffset = null;
      toggle.disabled = false;
      open(true);
      nav.hidden = false;
      previous.disabled = slice.offset === 0;
      if (slice.nextOffset === null && document.activeElement === more) body.focus();
      more.disabled = slice.nextOffset === null;
      jump.disabled = false;
      jumpTo.value = String(slice.offset);
      jumpTo.max = String(Math.max(0, slice.totalBytes - 1));
      const end = slice.offset + slice.returnedBytes;
      meta.textContent = '本页 ' + slice.offset + '–' + end + ' B · ' +
        formatRecallMeta(end, slice.totalBytes, slice.sha256, slice.hasMore);
      paintBody();
      body.scrollTop = 0;
    } catch (error) {
      const classified = classifyGuardError(error);
      meta.dataset.state = 'error';
      if (classified.kind === 'forbidden') {
        blocked = true;
        meta.textContent = classified.message;
        previous.disabled = more.disabled = jump.disabled = true;
        if (!page) {
          toggle.textContent = '已拒绝 · 停止重试';
          toggle.disabled = true;
          nav.hidden = true;
        }
      } else if (classified.kind === 'confirm') {
        meta.textContent = classified.message;
        previous.disabled = more.disabled = jump.disabled = true;
        if (!page) {
          toggle.textContent = '需人工确认';
          toggle.disabled = true;
          nav.hidden = true;
        }
        if (!useConfirm && confirmFetcher && confirmedOffset !== offset) {
          confirmedOffset = offset;
          confirmRetry.hidden = false;
          confirmRetry.onclick = () => {
            confirmRetry.hidden = true;
            void load(offset, true, classified.message);
          };
        } else {
          blocked = true;
        }
      } else {
        meta.textContent = classified.message || '未能读取这一段。请重试或检查连接。';
        if (!page) {
          toggle.textContent = '重试召回全文';
          nav.hidden = true;
        }
      }
    } finally {
      busy = false;
      body.setAttribute('aria-busy', 'false');
    }
  }

  toggle.onclick = () => { if (!page) void load(0); else open(detail.hidden); };
  previous.onclick = () => {
    if (page) {
      const offset = previousOffsets.get(page.offset) ?? Math.max(0, page.offset - RECALL_PAGE_BYTES);
      if (offset === 0 && document.activeElement === previous) body.focus();
      void load(offset);
    }
  };
  more.onclick = () => { if (page?.nextOffset != null) void load(page.nextOffset); };
  jump.onclick = () => {
    if (!page || !jumpTo.value || !jumpTo.validity.valid) {
      meta.dataset.state = 'error';
      meta.textContent = '请输入范围内的整数起始字节。';
      return;
    }
    void load(jumpTo.valueAsNumber);
  };
  jumpTo.onkeydown = (event) => {
    if (event.key === 'Enter') { event.preventDefault(); jump.click(); }
  };
  keyword.oninput = paintBody;
  keyword.onkeydown = (event) => { if (event.key === 'Enter') { event.preventDefault(); moveHit(focusedHit + (event.shiftKey ? -1 : 1),true); } };
  previousHit.onclick = () => moveHit(focusedHit-1,true);
  nextHit.onclick = () => moveHit(focusedHit+1,true);
  copy.onclick = () => { if (page) void copyText(page.content, meta, '已复制本页。'); };

  nav.append(previous, more, jumpLabel, jump, copy, keywordLabel, previousHit, nextHit, matchesStatus);
  detail.append(nav, meta, confirmRetry, body);
  bar.append(tag, toggle);
  box.append(bar, detail);
  return box;
}

export interface AgyPanelOptions {
  native: boolean;
  present(id: string): Promise<boolean>;
  confirm(action: string, target: string, scope: string): Promise<boolean>;
  report(error: unknown): void;
  project(): { repo: string; branch: string; partner: Partner; suite: Suite; scopes: string[] };
  ensureRepo(): Promise<boolean>;
  draftPrompt(): string;
  onWorktrees(trees: Worktree[]): void;
  onRefresh(): Promise<void>;
}

export function setupAgyPanel(opts: AgyPanelOptions) {
  const modal = dialogEl('agy-dialog');
  const probePill = el('agy-probe-pill');
  const probeDetail = el('agy-probe-detail');
  const modeSelect = select('agy-mode');
  const workIdWrap = el('agy-work-id-wrap');
  const workIdInput = field('agy-work-id');
  const promptInput = textarea('agy-prompt');
  const runButton = button('agy-run');
  const refreshButton = button('agy-probe-refresh');
  const resultBox = el('agy-result');
  const resultMeta = el('agy-result-meta');
  const resultSummary = el('agy-result-summary');
  const resultRecall = el('agy-result-recall-wrap');
  let probe: AgyProbe | null = null;
  let running = false;

  function syncModeUI() {
    const mode = modeSelect.value as AgyMode;
    workIdWrap.hidden = mode !== 'delegate';
    const info = formatAgyProbe(probe);
    probePill.dataset.state = info.state;
    probePill.textContent = info.badge;
    probeDetail.textContent = info.detail;
    const ready = mode === 'acp' ? info.canAcp : info.canDelegate;
    runButton.disabled = !opts.native || running || !ready;
    runButton.textContent = mode === 'acp' ? '启动 agy acp 轻外壳' : '派发 agy -p 子代理';
  }

  async function refreshProbe() {
    if (!opts.native) {
      probe = null;
      probePill.dataset.state = 'idle';
      probePill.textContent = '桌面端可用';
      probeDetail.textContent = '请在舰桥桌面应用内检测本机 agy CLI 并派活。';
      runButton.disabled = true;
      return;
    }
    refreshButton.disabled = true;
    probePill.dataset.state = 'running';
    probePill.textContent = '检测中';
    try {
      probe = await invoke<AgyProbe>('agy_probe');
    } catch (error) {
      probe = { installed: false, version: null, acp_supported: false };
      opts.report(error);
    } finally {
      refreshButton.disabled = false;
      syncModeUI();
    }
  }

  modeSelect.onchange = syncModeUI;
  refreshButton.onclick = () => { void refreshProbe(); };

  runButton.onclick = () => {
    void (async () => {
      if (running || !opts.native) return;
      const mode = modeSelect.value as AgyMode;
      const current = opts.project();
      if (!current.repo && !(await opts.ensureRepo())) return;
      const proj = opts.project();
      const text = promptInput.value.trim();
      if (mode === 'delegate' && !text) {
        opts.report('外包 agy -p 子代理必须填写任务指令');
        promptInput.focus();
        return;
      }
      const workId = workIdInput.value.trim();
      if (mode === 'delegate' && workId && !isValidWorkId(workId)) {
        opts.report('工作编号格式应为 wk-YYYYMMDD-HHMM-4位十六进制');
        workIdInput.focus();
        return;
      }
      const copy = agyConfirmText(mode, proj.repo, proj.branch, text);
      if (!(await opts.confirm(copy.action, copy.target, copy.scope))) return;
      running = true;
      syncModeUI();
      try {
        if (mode === 'acp') {
          const trees = await invoke<Worktree[]>('agy_acp_start', {
            repo: proj.repo,
            base: proj.branch,
            prompt: text,
            suite: proj.suite,
            scopes: proj.scopes,
          });
          opts.onWorktrees(trees);
          await opts.onRefresh();
          if (modal.open) modal.close('done');
        } else {
          const outcome = await invoke<AgyDelegateResult>('agy_delegate', {
            repo: proj.repo,
            prompt: text,
            work_id: workId || null,
          });
          resultBox.hidden = false;
          resultMeta.dataset.state = outcome.ok ? 'ok' : 'error';
          resultMeta.textContent = `${outcome.ok ? '执行完成' : '执行返回异常'} · exit ${outcome.exit_code ?? '—'} · ${outcome.total_bytes} B${outcome.truncated ? '（已落盘本地 recall）' : ''}`;
          resultSummary.textContent = outcome.summary || '（无输出）';
          resultRecall.replaceChildren();
          if (outcome.recall_id) {
            const recallId = outcome.recall_id;
            resultRecall.append(createRecallExpander(
              recallId,
              (offset, limit) => invoke<RawRecallSlice>('local_recall', { id: recallId, offset, limit }),
              outcome.total_bytes,
            ));
          }
          await opts.onRefresh();
        }
      } catch (error) {
        opts.report(error);
      } finally {
        running = false;
        syncModeUI();
      }
    })();
  };

  button('agy-delegate-open').onclick = () => {
    if (modal.open) return;
    if (!promptInput.value.trim()) promptInput.value = opts.draftPrompt();
    resultBox.hidden = true;
    resultRecall.replaceChildren();
    syncModeUI();
    void opts.present('agy-dialog');
    void refreshProbe();
  };
}

export interface DiffAndSummaryOptions {
  native: boolean;
  report(error: unknown): void;
  project(): { repo: string };
  active(): number | undefined;
  ensureRepo(): Promise<boolean>;
  refreshDiff(): Promise<void>;
  diffSnapshot(): { total: number; lines: readonly DiffLine[]; read?(): Promise<readonly DiffLine[] | undefined> } | undefined;
  openTerminal(): void;
}

export function setupDiffAndToolSummary(opts: DiffAndSummaryOptions) {
  const explainButton = button('explain-diff');
  const explainCard = el('diff-explain');
  const explainSource = el('diff-explain-source');
  const explainRisk = el('diff-explain-risk');
  const explainMeta = el('diff-explain-meta');
  const explainSummary = el('diff-explain-summary');
  const explainFocus = el('diff-explain-focus');
  const explainRisks = el('diff-explain-risks');
  const explainFiles = el('diff-explain-files');
  const explainBody = el('diff-explain-body');
  const explainToggle = button('diff-explain-toggle');
  const explainClose = button('diff-explain-close');
  const analysisHint = el('diff-analysis-hint');

  const summaryFiles = el('tool-summary-files');
  const summaryCmd = el('tool-summary-cmd');
  const summaryStatus = el('tool-summary-status');
  const summaryOpen = button('tool-summary-open');
  const summaryHighlights = el('tool-summary-highlights');

  let explainCollapsed = false;
  let explainTicket = 0;
  let explainTarget = '';
  let modelUrl: string | null = null;
  let modelName: string | null = null;
  let summaryTarget = '';
  let summaryTicket = 0;

  explainToggle.onclick = () => {
    explainCollapsed = !explainCollapsed;
    explainBody.hidden = explainCollapsed;
    explainToggle.textContent = explainCollapsed ? '展开' : '收起';
    explainToggle.setAttribute('aria-expanded', String(!explainCollapsed));
  };
  explainClose.onclick = () => {
    explainCard.hidden = true;
    explainTicket += 1;
    explainButton.disabled = false;
    explainButton.focus();
  };

  function setModelUrl(url: string | null, model: string | null = null) {
    if (url === modelUrl && model === modelName) return;
    modelUrl = url;
    modelName = model;
    const onlineAnalysis = canUseNativeDiffModel(url);
    explainButton.textContent = onlineAnalysis ? '局域网小模型增强' : '离线静态规则分析';
    analysisHint.textContent = onlineAnalysis ? '先显示离线报告，再补充团队模型结果。'
      : '可在连接舰艇中配置局域网小模型增强。';
    explainTicket += 1;
    explainCard.hidden = true;
    explainButton.disabled = false;
  }

  function paintExplanation(result: DiffExplain, detail = '') {
    const formatted = formatDiffExplain(result);
    explainSource.dataset.state = formatted.sourceState;
    explainSource.textContent = result.source === 'karpo' ? '局域网小模型' : '离线静态规则分析';
    explainRisk.dataset.state = formatted.riskState;
    explainRisk.textContent = formatted.riskLabel;
    explainMeta.textContent = [formatted.changeKind, formatted.statText, detail].filter(Boolean).join(' · ');
    explainSummary.textContent = formatted.summary;
    explainFocus.textContent = `复核重点：${formatted.reviewFocus}`;
    explainRisks.replaceChildren(...formatted.risks.map((risk) => {
      const item = document.createElement('li');
      item.textContent = risk;
      return item;
    }));
    explainRisks.hidden = formatted.risks.length === 0;
    explainFiles.replaceChildren(...formatted.files.map((file) => {
      const item = document.createElement('li');
      const path = document.createElement('span');
      path.textContent = file.path;
      const stat = document.createElement('span');
      stat.className = 'mono';
      stat.textContent = `+${file.insertions} / -${file.deletions}`;
      item.append(path, stat);
      return item;
    }));
    explainFiles.hidden = formatted.files.length === 0;
  }

  explainButton.onclick = () => {
    void (async () => {
      if (!opts.native) {
        opts.report('请在舰桥桌面应用内生成 Diff 人话解释。');
        return;
      }
      if (!opts.project().repo && opts.active() === undefined && !(await opts.ensureRepo())) return;
      const ticket = ++explainTicket;
      const repo = opts.project().repo;
      const id = opts.active() ?? null;
      explainTarget = JSON.stringify([repo, id]);
      explainButton.disabled = true;
      explainCard.hidden = false;
      explainCollapsed = false;
      explainBody.hidden = false;
      explainToggle.textContent = '收起';
      explainToggle.setAttribute('aria-expanded', 'true');
      explainSource.dataset.state = 'idle';
      explainSource.textContent = '离线静态规则分析';
      explainRisk.dataset.state = 'idle';
      explainRisk.textContent = '风险未知';
      explainMeta.textContent = '正在读取本机差异…';
      explainSummary.textContent = '';
      explainFocus.textContent = '';
      explainRisks.hidden = true;
      explainFiles.hidden = true;
      let offline: DiffExplain | undefined;
      const modelEnabled = canUseNativeDiffModel(modelUrl);
      let detail = analysisHint.textContent ?? '';
      try {
        let snapshot = opts.diffSnapshot();
        if (!snapshot) {
          await opts.refreshDiff();
          if (ticket !== explainTicket) return;
          snapshot = opts.diffSnapshot();
        }
        if (!snapshot) throw new Error('差异不可用');
        offline = explainOfflineDiff(snapshot.lines, snapshot.total);
        paintExplanation(offline, detail);
        if (snapshot.read && snapshot.lines.length < snapshot.total) {
          const lines = await snapshot.read();
          if (ticket !== explainTicket) return;
          if (lines) {
            offline = explainOfflineDiff(lines, snapshot.total);
            paintExplanation(offline, detail);
          }
        }
        if (modelEnabled && (offline.files || offline.insertions || offline.deletions)) {
          paintExplanation(offline, '正在请求局域网小模型，已显示离线报告。');
          detail = '局域网小模型暂不可用，已显示离线报告。';
          const result = await invoke<DiffExplain>('explain_local_diff', {
            repo, id, local_llm_url: modelUrl, local_llm_model: modelName,
          });
          if (ticket === explainTicket) paintExplanation(result, result.source === 'karpo' ? '' : detail);
        }
      } catch {
        if (ticket !== explainTicket) return;
        if (offline) paintExplanation(offline, modelEnabled ? '已保留离线报告。' : detail);
        else explainMeta.textContent = '暂时无法读取本机差异。请刷新后重试。';
      } finally {
        if (ticket === explainTicket) explainButton.disabled = false;
      }
    })();
  };

  summaryOpen.onclick = () => {
    opts.openTerminal();
  };

  function paintSummary(card: ToolSummaryCard | null) {
    const view = formatToolSummary(card);
    summaryFiles.textContent = view.statText;
    summaryCmd.textContent = view.commandText;
    summaryCmd.title = view.commandText;
    summaryStatus.dataset.state = view.statusState;
    summaryStatus.textContent = view.statusLabel;
    summaryHighlights.replaceChildren(...view.highlights.map((line) => {
      const item = document.createElement('li');
      item.textContent = line;
      return item;
    }));
    summaryHighlights.hidden = view.highlights.length === 0;
  }

  async function refreshToolSummary() {
    if (!opts.native) return;
    const repo = opts.project().repo;
    const id = opts.active() ?? null;
    const target = JSON.stringify([repo, id]);
    if (explainTarget && explainTarget !== target) {
      explainTicket += 1;
      explainCard.hidden = true;
      explainButton.disabled = false;
      explainTarget = '';
    }
    const ticket = ++summaryTicket;
    if (summaryTarget !== target) {
      summaryTarget = target;
      paintSummary(null);
    }
    summaryOpen.disabled = id === null;
    if (!repo && id === null) return;
    try {
      const card = await invoke<ToolSummaryCard>('terminal_tool_summary', { repo, id });
      if (ticket === summaryTicket) paintSummary(card);
    } catch {
      // Keep previous summary on transient errors; terminal remains unaffected.
    }
  }

  function syncExpandedLabel(expanded: boolean) {
    summaryOpen.textContent = expanded ? '聚焦原始终端' : '展开原始终端';
    summaryHighlights.dataset.collapsed = String(!expanded);
    summaryCmd.dataset.collapsed = String(!expanded);
  }

  paintSummary(null);
  return { refreshToolSummary, syncExpandedLabel, setModelUrl };
}

export interface HandoverPanelOptions {
  native: boolean;
  present(id: string): Promise<boolean>;
  confirm(action: string, target: string, scope: string): Promise<boolean>;
  report(error: unknown): void;
  projects(): string[];
  connected(): boolean;
  hasMemberToken?(): boolean;
}

export function setupHandoverPanel(opts: HandoverPanelOptions) {
  const openButton = button('handover-open');
  const modal = dialogEl('handover-dialog');
  const projectSelect = select('handover-project');
  const docSelect = select('handover-select');
  const refreshButton = button('handover-refresh');
  const newToggle = button('handover-new-toggle');
  const createBox = el('handover-create-box');
  const createWorkId = field('handover-new-work-id');
  const createTitle = field('handover-new-title');
  const createSource = textarea('handover-new-source');
  const createRecalls = field('handover-new-recalls');
  const createSubmit = button('handover-create-submit');
  const statusEl = el('handover-status');
  const docBox = el('handover-doc');
  const docTitle = el('handover-doc-title');
  const docStatus = el('handover-doc-status');
  const docMeta = el('handover-doc-meta');
  const recallsBox = el('handover-recalls');
  const linesList = el('handover-lines');
  const annotateBox = el('handover-annotate-box');
  const opSelect = select('handover-op');
  const lineStartInput = field('handover-line-start');
  const lineEndWrap = el('handover-line-end-wrap');
  const lineEndInput = field('handover-line-end');
  const annTextWrap = el('handover-ann-text-wrap');
  const annTextInput = textarea('handover-ann-text');
  const annSubmit = button('handover-ann-submit');
  const annotationsList = el('handover-annotations');
  const finalBox = el('handover-final');
  const finalSha = el('handover-final-sha');
  const finalText = el('handover-final-text');
  const finalizeButton = button('handover-finalize');

  const reviewTools = el('handover-review-tools');
  const reviewStatus = el('handover-review-status');
  const reviewKeys = el('handover-review-keys');
  const reviewFilter = select('handover-filter');
  const previewMode = select('handover-preview');
  const cleanPreview = el('handover-clean-preview');
  const conflictNote = el('handover-conflict');
  const undoButton = button('handover-undo');
  const redoButton = button('handover-redo');
  const applyButton = button('handover-apply');
  const drafts = new Map<string, ReviewDraft>();
  let currentDoc: HandoverDoc | null = null;
  let visibleAnnotations: HandoverAnnotation[] = [];
  let draft = new ReviewDraft();
  let handovers: HandoverSummary[] = [];
  let reviewId: string | undefined;
  let generation = 0;
  let deciding = false;
  const draftKey = (doc: HandoverDoc) => doc.project_id + '/' + doc.work_id;
  const projectAnnotations = (doc: HandoverDoc) => draft.project(doc.annotations ?? []);

  async function runHandoverWrite<T>(
    action: string,
    target: string,
    call: (confirmGuard: boolean) => Promise<T>,
  ): Promise<T | undefined> {
    try {
      return await call(false);
    } catch (error) {
      const classified = classifyGuardError(error);
      if (classified.kind !== 'confirm') throw error;
      if (opts.hasMemberToken && !opts.hasMemberToken()) {
        throw new Error(`${classified.message} 请先在「连接舰艇 → 高级选项」补充 bm_ 成员令牌后再确认重试。`);
      }
      if (!await opts.confirm(action, target, classified.message)) return undefined;
      return call(true);
    }
  }

  function selectReview(id: string, focus = false) {
    const ann = currentDoc?.annotations?.find((item) => item.id === id);
    if (!ann) return;
    reviewId = id;
    for (const row of annotationsList.querySelectorAll<HTMLElement>('.handover-ann')) {
      const selected = row.dataset.annotation === id;
      row.setAttribute('aria-current', String(selected));
      if (focus && selected) row.focus();
    }
    for (const line of linesList.querySelectorAll<HTMLElement>('[data-line-number]')) {
      const no = Number(line.dataset.lineNumber);
      line.dataset.selected = String(ann.op === 'insert' ? line.dataset.insertion === id : no >= ann.line_start && no <= ann.line_end);
    }
    if (focus) {
      linesList.querySelector('[data-selected=true]')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      annotationsList.querySelector('[aria-current=true]')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    }
  }

  function nextReview(delta: number) {
    const rows = visibleAnnotations;
    if (!rows.length) return;
    const index = rows.findIndex((ann) => ann.id === reviewId);
    selectReview(rows[index < 0 ? 0 : (index + delta + rows.length) % rows.length].id, true);
  }

  button('handover-previous').onclick = () => nextReview(-1);
  button('handover-next').onclick = () => nextReview(1);
  annotationsList.addEventListener('keydown', (event) => {
    if (event.isComposing || event.ctrlKey || event.metaKey || event.altKey || event.defaultPrevented) return;
    if (['ArrowDown','ArrowUp','j','k'].includes(event.key)) {
      event.preventDefault();
      nextReview(event.key === 'ArrowDown' || event.key === 'j' ? 1 : -1);
    } else if (!event.repeat && reviewId && currentDoc?.status !== 'finalized' && /^[ar]$/i.test(event.key)) {
      event.preventDefault();
      stageAnnotation(reviewId, event.key.toLowerCase() === 'a' ? 'accepted' : 'rejected');
    }
  });
  button('handover-copy').onclick = () => {
    const text = currentDoc && handoverReview(currentDoc).finalText;
    if (text !== null) void copyText(text, statusEl, '已复制去标定稿。');
  };

  function setStatus(text: string, state: '' | 'ok' | 'error' = '') {
    statusEl.textContent = text;
    statusEl.dataset.state = state;
  }

  function syncOpFields() {
    const op = opSelect.value as HandoverOp;
    const isStrike = op === 'strike';
    const isInsert = op === 'insert';
    annTextWrap.hidden = isStrike;
    annTextInput.disabled = isStrike;
    if (isStrike) annTextInput.value = '';
    lineEndWrap.hidden = isInsert;
    lineEndInput.disabled = isInsert;
    lineStartInput.min = isInsert ? '0' : '1';
    lineEndInput.min = isInsert ? '0' : '1';
    if (isInsert) {
      lineEndInput.value = lineStartInput.value || '0';
    } else if (Number(lineStartInput.value) < 1) {
      lineStartInput.value = '1';
      if (Number(lineEndInput.value) < 1) lineEndInput.value = '1';
    }
  }

  function renderDoc(doc: HandoverDoc | null) {
    const old = currentDoc;
    const same = Boolean(old && doc && old.work_id === doc.work_id && old.project_id === doc.project_id);
    if (!same) {
      reviewId = undefined;
      reviewFilter.value = '';
      previewMode.value = 'review';
    }
    currentDoc = doc;
    docBox.hidden = !doc;
    finalizeButton.hidden = !doc || doc.status === 'finalized';
    if (!doc) return;
    const key = draftKey(doc);
    draft = drafts.get(key) ?? new ReviewDraft();
    if (doc.status === 'finalized') drafts.delete(key);
    docTitle.textContent = doc.title;
    docStatus.dataset.state = doc.status === 'finalized' ? 'passed' : doc.status === 'in_review' ? 'waiting_approval' : 'idle';
    docStatus.textContent = handoverStatusLabel[doc.status] ?? doc.status;
    const { finalText: cleanText } = handoverReview(doc);
    const annotations = projectAnnotations(doc);
    const pending = annotations.filter((item) => item.decision === 'pending').length;
    const staged = draft.decisions(doc.annotations ?? []).length;
    const finalized = doc.status === 'finalized';
    const preview = finalized ? { text:cleanText, issue:'' } : handoverPreview(doc.source_markdown,annotations);
    visibleAnnotations = filterReview(annotations,reviewFilter.value);
    cleanPreview.hidden = previewMode.value !== 'clean';
    cleanPreview.textContent = cleanPreview.hidden ? '' : preview.text ?? '没有可显示的去标定稿。';
    linesList.hidden = !cleanPreview.hidden;
    conflictNote.textContent = preview.issue;
    conflictNote.hidden = !preview.issue;
    finalizeButton.disabled = Boolean(preview.issue) || deciding;
    undoButton.disabled = finalized || deciding || !draft.canUndo;
    redoButton.disabled = finalized || deciding || !draft.canRedo;
    applyButton.disabled = finalized || deciding || !staged;
    button('handover-previous').disabled = button('handover-next').disabled = visibleAnnotations.length < 2;
    docMeta.textContent = doc.work_id + ' · 作者 ' + doc.author + ' · ' + annotations.length + ' 条批注';
    reviewTools.hidden = annotations.length === 0;
    reviewStatus.textContent = pending + ' 条未处理 · 共 ' + annotations.length + ' 条' + (staged ? ' · ' + staged + ' 条本机待写入' : '');
    reviewKeys.textContent = finalized ? '聚焦审批项后：↑ / ↓ 或 J / K 跳转' : '↑ / ↓ 或 J / K 跳转 · A 接受 · R 驳回';
    const recallIds = doc.recall_ids ?? [];
    if (!same || JSON.stringify(old?.recall_ids ?? []) !== JSON.stringify(recallIds)) {
      recallsBox.replaceChildren();
      recallsBox.hidden = recallIds.length === 0;
      const project = doc.project_id;
      for (const recallId of recallIds) {
        recallsBox.append(createRecallExpander(
          recallId,
          (offset, limit) => invoke<RawRecallSlice>('vessel_recall', { project, id: recallId, offset, limit }),
          undefined,
          '',
          async (offset, limit, reason) => {
            if (opts.hasMemberToken && !opts.hasMemberToken()) {
              opts.report('多步门卫需要人工确认，请先在「连接舰艇 → 高级选项」补充 bm_ 成员令牌后再确认重试。');
              return null;
            }
            if (!await opts.confirm('多步门卫人工确认 · 召回全文', recallId, reason)) return null;
            return invoke<RawRecallSlice>('vessel_recall', { project, id: recallId, offset, limit, confirm_guard: true });
          },
        ));
      }
    }

    const sourceLines = handoverLines(doc.source_markdown);
    const struckLines = new Set<number>();
    const commentedLines = new Set<number>();
    const inserted = new Map<number, HandoverAnnotation[]>();
    for (const ann of annotations) {
      if (ann.decision === 'rejected') continue;
      if (ann.op === 'insert') {
        const group = inserted.get(ann.line_start) ?? [];
        group.push(ann);
        inserted.set(ann.line_start, group);
        continue;
      }
      const marked = ann.op === 'strike' ? struckLines : commentedLines;
      for (let line = Math.max(1, ann.line_start); line <= Math.min(sourceLines.length, ann.line_end); line += 1) marked.add(line);
    }
    const insertRows = (lineNo: number) => (inserted.get(lineNo) ?? []).map((ann) => {
      const line = document.createElement('li');
      line.className = 'handover-line';
      line.dataset.lineNumber = String(lineNo);
      line.dataset.insertion = ann.id;
      line.dataset.mark = 'insert';
      const badge = document.createElement('span');
      badge.className = 'handover-lineno';
      badge.textContent = '新增';
      const text = document.createElement('ins');
      text.className = 'handover-linetext';
      text.textContent = ann.text ?? '';
      line.append(badge, text);
      return line;
    });
    const renderedLines = document.createDocumentFragment();
    renderedLines.append(...insertRows(0));
    sourceLines.forEach((text, index) => {
      const lineNo = index + 1;
      const item = document.createElement('li');
      item.className = 'handover-line';
      item.dataset.lineNumber = String(lineNo);
      if (struckLines.has(lineNo)) item.dataset.mark = 'strike';
      else if (commentedLines.has(lineNo)) item.dataset.mark = 'comment';
      const pick = document.createElement('button');
      pick.type = 'button';
      pick.className = 'handover-lineno';
      pick.textContent = String(lineNo);
      pick.title = `定位到第 ${lineNo} 行`;
      pick.onclick = () => {
        lineStartInput.value = String(lineNo);
        lineEndInput.value = String(lineNo);
      };
      const code = document.createElement(struckLines.has(lineNo) ? 'del' : 'span');
      code.className = 'handover-linetext';
      code.textContent = text;
      item.append(pick, code);
      renderedLines.append(item, ...insertRows(lineNo));
    });
    linesList.replaceChildren(renderedLines);

    annotateBox.hidden = doc.status === 'finalized';
    syncOpFields();

    annotationsList.replaceChildren();
    if (!visibleAnnotations.length) {
      const empty = document.createElement('p');
      empty.className = 'muted';
      empty.textContent = annotations.length ? '当前筛选无匹配动作。' : '暂无结构化批注；仅允许划掉、批注或新增。';
      annotationsList.append(empty);
    } else {
      for (const ann of visibleAnnotations) {
        const row = document.createElement('article');
        row.className = 'handover-ann';
        row.dataset.annotation = ann.id;
        row.tabIndex = 0;
        row.setAttribute('aria-describedby', 'handover-review-keys');
        row.setAttribute('aria-keyshortcuts', finalized ? 'ArrowUp ArrowDown J K' : 'ArrowUp ArrowDown J K A R');
        row.addEventListener('focusin', () => selectReview(ann.id));
        const head = document.createElement('div');
        head.className = 'handover-ann-head';
        const opPill = document.createElement('span');
        opPill.className = 'pill';
        opPill.dataset.state = ann.op === 'strike' ? 'failed' : ann.op === 'insert' ? 'passed' : 'running';
        opPill.textContent = handoverOpLabel[ann.op] ?? ann.op;
        const range = document.createElement('span');
        range.className = 'mono';
        range.textContent = ann.op === 'insert'
          ? (ann.line_start === 0 ? '首行前插入' : `第 ${ann.line_start} 行后插入`)
          : ann.line_start === ann.line_end ? `L${ann.line_start}` : `L${ann.line_start}-L${ann.line_end}`;
        const author = document.createElement('span');
        author.className = 'muted';
        author.textContent = ann.author;
        const decisionPill = document.createElement('span');
        decisionPill.className = 'pill';
        decisionPill.dataset.state = ann.decision === 'accepted' ? 'passed' : ann.decision === 'rejected' ? 'failed' : 'waiting_approval';
        decisionPill.textContent = handoverDecisionLabel[ann.decision] ?? ann.decision;
        head.append(opPill, range, author, decisionPill);
        row.append(head);
        if (ann.text) {
          const textNode = document.createElement('p');
          textNode.className = 'handover-ann-body';
          textNode.textContent = ann.text;
          row.append(textNode);
        }
        if (doc.status !== 'finalized') {
          const actions = document.createElement('div');
          actions.className = 'handover-ann-actions';
          for (const [decision, label] of [['accepted', '接受'], ['rejected', '驳回']] as const) {
            const btn = document.createElement('button');
            btn.type = 'button';
            btn.className = decision === 'accepted' ? 'button quiet' : 'text-button';
            btn.textContent = label;
            btn.disabled = deciding || ann.decision === decision;
            btn.onclick = () => stageAnnotation(ann.id, decision);
            actions.append(btn);
          }
          row.append(actions);
        }
        annotationsList.append(row);
      }
    }

    const nextId = visibleAnnotations.find((ann) => ann.id === reviewId)?.id
      ?? visibleAnnotations.find((ann) => ann.decision === 'pending')?.id ?? visibleAnnotations[0]?.id;
    reviewId = nextId;
    if (nextId) selectReview(nextId);
    const isFinal = cleanText !== null;
    finalBox.hidden = !isFinal;
    if (isFinal) {
      finalSha.textContent = `定稿 SHA-256：${doc.final_sha256 ?? '—'}`;
      finalText.textContent = cleanText;
    }
  }

  async function loadDoc(workId: string) {
    const ticket = ++generation;
    if (!workId) { renderDoc(null); return; }
    const project = projectSelect.value;
    if (currentDoc?.work_id !== workId || currentDoc.project_id !== project) renderDoc(null);
    setStatus('读取交接单…');
    try {
      const doc = await invoke<HandoverDoc>('vessel_handover_get', { project, work_id: workId });
      if (ticket !== generation || !modal.open) return;
      renderDoc(doc);
      setStatus('');
    } catch (error) {
      if (ticket === generation) setStatus(String(error), 'error');
    }
  }

  async function loadList(preferWorkId?: string) {
    const ticket = ++generation;
    const project = projectSelect.value;
    if (currentDoc?.project_id !== project) renderDoc(null);
    if (!project) {
      docSelect.replaceChildren();
      renderDoc(null);
      setStatus('尚未连接授权项目');
      return;
    }
    setStatus('正在加载交接单列表…');
    try {
      const res = await invoke<{ handovers?: HandoverSummary[] }>('vessel_handover_list', { project });
      if (ticket !== generation || !modal.open) return;
      handovers = res.handovers ?? [];
      docSelect.replaceChildren(...handovers.map((item) => new Option(
        `${item.title} (${item.work_id} · ${handoverStatusLabel[item.status] ?? item.status})`,
        item.work_id,
      )));
      if (!handovers.length) {
        renderDoc(null);
        setStatus('当前项目暂无交接单，可点击「新建交接单」创建。');
        return;
      }
      const target = preferWorkId && handovers.some((item) => item.work_id === preferWorkId)
        ? preferWorkId
        : handovers[0].work_id;
      docSelect.value = target;
      await loadDoc(target);
    } catch (error) {
      if (ticket === generation) setStatus(String(error), 'error');
    }
  }

  function stageAnnotation(id: string, decision: 'accepted' | 'rejected') {
    const selected = currentDoc;
    const annotation = selected?.annotations?.find((ann) => ann.id === id);
    if (!selected || deciding || annSubmit.disabled || selected.status === 'finalized' || !annotation) return;
    const restore = annotationsList.contains(document.activeElement);
    draft.change(id,decision,annotation.decision);
    drafts.set(draftKey(selected),draft);
    reviewId = id;
    renderDoc(selected);
    if (restore) { if (reviewId) selectReview(reviewId,true); else reviewFilter.focus(); }
  }

  async function applyDraft(selected: HandoverDoc) {
    const decisions = draft.decisions(selected.annotations ?? []);
    if (!decisions.length) return selected;
    const doc = await runHandoverWrite<HandoverDoc>(
      '多步门卫人工确认 · 写入交接审批',
      selected.work_id,
      (confirmGuard) => invoke<HandoverDoc>(
        'vessel_handover_decide',
        confirmGuard
          ? { project: selected.project_id, work_id: selected.work_id, decisions, confirm_guard: true }
          : { project: selected.project_id, work_id: selected.work_id, decisions },
      ),
    );
    if (!doc) return undefined;
    drafts.delete(draftKey(selected));
    return doc;
  }
  reviewFilter.onchange = previewMode.onchange = () => renderDoc(currentDoc);
  undoButton.onclick = () => { draft.undo(); renderDoc(currentDoc); if (undoButton.disabled) redoButton.focus(); };
  redoButton.onclick = () => { draft.redo(); renderDoc(currentDoc); if (redoButton.disabled) undoButton.focus(); };
  applyButton.onclick = async () => {
    const selected = currentDoc;
    if (!selected || deciding || annSubmit.disabled) return;
    deciding = true;
    renderDoc(selected);
    setStatus('正在写入本机待提交审批…');
    try {
      const doc = await applyDraft(selected);
      deciding = false;
      if (!doc) {
        if (selected === currentDoc && modal.open) {
          renderDoc(selected);
          setStatus('已取消人工确认。');
        }
        return;
      }
      if (selected !== currentDoc || !modal.open) return;
      renderDoc(doc);
      setStatus('已写入审批，撤销栈已清空。', 'ok');
    } catch (error) {
      deciding = false;
      if (selected === currentDoc && modal.open) {
        renderDoc(selected);
        setStatus(String(error), 'error');
      }
    }
  };

  opSelect.onchange = syncOpFields;
  lineStartInput.oninput = () => {
    if (opSelect.value === 'insert') lineEndInput.value = lineStartInput.value;
  };
  projectSelect.onchange = () => { void loadList(); };
  docSelect.onchange = () => { void loadDoc(docSelect.value); };
  refreshButton.onclick = () => { void loadList(currentDoc?.work_id); };
  newToggle.onclick = () => {
    createBox.hidden = !createBox.hidden;
    if (!createBox.hidden) createWorkId.focus();
  };

  createSubmit.onclick = () => {
    void (async () => {
      const workId = createWorkId.value.trim();
      const title = createTitle.value.trim();
      const source = createSource.value.trim();
      if (!isValidWorkId(workId)) { setStatus('工作编号格式应为 wk-YYYYMMDD-HHMM-4位十六进制', 'error'); return; }
      if (!title || !source) { setStatus('请填写交接单标题和正文 Markdown', 'error'); return; }
      const recalls = parseRecallIdList(createRecalls.value);
      if (!recalls.ok) { setStatus(recalls.error, 'error'); return; }
      createSubmit.disabled = true;
      setStatus('正在创建交接单…');
      try {
        const doc = await runHandoverWrite<HandoverDoc>(
          '多步门卫人工确认 · 创建交接单',
          workId,
          (confirmGuard) => invoke<HandoverDoc>(
            'vessel_handover_create',
            {
              project: projectSelect.value,
              work_id: workId,
              title,
              source_markdown: source,
              recall_ids: recalls.ids.length ? recalls.ids : null,
              ...(confirmGuard ? { confirm_guard: true } : {}),
            },
          ),
        );
        if (!doc) { setStatus('已取消人工确认。'); return; }
        createWorkId.value = '';
        createTitle.value = '';
        createSource.value = '';
        createRecalls.value = '';
        createBox.hidden = true;
        await loadList(doc.work_id);
        setStatus('交接单已创建', 'ok');
      } catch (error) {
        setStatus(String(error), 'error');
      } finally {
        createSubmit.disabled = false;
      }
    })();
  };

  annSubmit.onclick = () => {
    void (async () => {
      const selected = currentDoc;
      if (!selected || deciding || finalizeButton.disabled) return;
      const totalLines = handoverLines(selected.source_markdown).length;
      const start = Number(lineStartInput.value);
      const end = opSelect.value === 'insert' ? start : Number(lineEndInput.value);
      const checked = validateHandoverAnnotation(opSelect.value, start, end, annTextInput.value, totalLines);
      if (!checked.ok) {
        setStatus(checked.error, 'error');
        return;
      }
      annSubmit.disabled = true;
      setStatus('正在提交结构化批注…');
      try {
        const doc = await runHandoverWrite<HandoverDoc>(
          '多步门卫人工确认 · 提交结构化批注',
          selected.work_id,
          (confirmGuard) => invoke<HandoverDoc>(
            'vessel_handover_annotate',
            {
              project: selected.project_id,
              work_id: selected.work_id,
              op: checked.payload.op,
              line_start: checked.payload.line_start,
              line_end: checked.payload.line_end,
              text: checked.payload.text,
              ...(confirmGuard ? { confirm_guard: true } : {}),
            },
          ),
        );
        if (!doc) { setStatus('已取消人工确认。'); return; }
        if (selected !== currentDoc || !modal.open) return;
        annTextInput.value = '';
        renderDoc(doc);
        setStatus(`已添加「${handoverOpLabel[checked.payload.op]}」动作`, 'ok');
      } catch (error) {
        setStatus(String(error), 'error');
      } finally {
        annSubmit.disabled = false;
      }
    })();
  };

  finalizeButton.onclick = () => {
    void (async () => {
      const selected = currentDoc;
      if (!selected || deciding || annSubmit.disabled) return;
      const projected = projectAnnotations(selected);
      if (handoverPreview(selected.source_markdown,projected).issue) return;
      const pending = projected.filter((ann) => ann.decision === 'pending').length;
      const staged = draft.decisions(selected.annotations ?? []).length;
      const ok = await opts.confirm(
        '一键去标定稿',
        `${selected.project_id} · ${selected.work_id}`,
        (staged ? '先写入 ' + staged + ' 条本机待提交审批。' : '') +
          '只应用已接受的「划掉 / 新增」，移除批注并锁定定稿 SHA-256。' +
          (pending ? '还有 ' + pending + ' 条未处理，定稿后不会应用。' : ''),
      );
      if (!ok || selected !== currentDoc) return;
      deciding = true;
      renderDoc(selected);
      setStatus('正在去标定稿…');
      try {
        const approved = await applyDraft(selected);
        if (!approved) { setStatus('已取消人工确认。'); return; }
        if (selected !== currentDoc || !modal.open) return;
        renderDoc(approved);
        const doc = await runHandoverWrite<HandoverDoc>(
          '多步门卫人工确认 · 一键去标定稿',
          selected.work_id,
          (confirmGuard) => invoke<HandoverDoc>(
            'vessel_handover_finalize',
            confirmGuard
              ? { project: selected.project_id, work_id: selected.work_id, confirm_guard: true }
              : { project: selected.project_id, work_id: selected.work_id },
          ),
        );
        if (!doc) { setStatus('已取消人工确认。'); return; }
        if (approved !== currentDoc || !modal.open) return;
        renderDoc(doc);
        setStatus('已定稿并生成 SHA-256 校验值', 'ok');
        if (!finalBox.hidden) button('handover-copy').focus();
      } catch (error) {
        setStatus(String(error), 'error');
      } finally {
        deciding = false;
        if (modal.open) renderDoc(currentDoc);
      }
    })();
  };

  function open(project?: string, workId?: string) {
    if (modal.open) return;
    const list = opts.projects();
    projectSelect.replaceChildren(...list.map((id) => new Option(id, id)));
    if (project && list.includes(project)) projectSelect.value = project;
    createBox.hidden = true;
    syncOpFields();
    void opts.present('handover-dialog');
    void loadList(workId);
  }
  openButton.onclick = () => open();

  return {
    open,
    recallIds: () => currentDoc && opts.projects().includes(currentDoc.project_id)
      ? (currentDoc.recall_ids ?? []).map((id) => ({ id, project:currentDoc!.project_id })) : [],
    syncVesselState(connected: boolean, projects: string[]) {
      openButton.disabled = !opts.native || !connected || projects.length === 0;
    },
  };
}

export interface CallsPanelOptions {
  native: boolean;
  present(id: string): Promise<boolean>;
  inspect(event: AuditEvent): Promise<boolean>;
  projects(): string[];
  connected(): boolean;
}

export function setupCallsPanel(opts: CallsPanelOptions) {
  const openButton = button('calls-open');
  const modal = dialogEl('calls-dialog');
  const scopeSelect = select('calls-scope');
  const projectWrap = el('calls-project-wrap');
  const projectSelect = select('calls-project');
  const workIdInput = field('calls-work-id');
  const queryButton = button('calls-query');
  const refreshButton = button('calls-refresh');
  const exportButton = button('calls-export');
  const statusEl = el('calls-status');
  const listEl = el('calls-list');
  const verdictSelect = select('calls-verdict');
  const keyword = field('calls-keyword');
  let generation = 0;
  let entries: AuditEvent[] = [];
  let visible: AuditEvent[] = [];
  let sourceLabel = '';
  const collapsed = new Set<string>();

  function applyFilters() {
    if (!sourceLabel) return;
    visible = filterAuditEvents(entries, verdictSelect.value, keyword.value);
    exportButton.disabled = !visible.length;
    renderEvents(visible);
    statusEl.textContent = '显示 ' + visible.length + ' / ' + entries.length + ' 条记录（' + sourceLabel + '）';
  }

  function syncScope() {
    const vesselReady = opts.connected() && opts.projects().length > 0;
    const vesselOption = scopeSelect.querySelector<HTMLOptionElement>('option[value="vessel"]');
    if (vesselOption) vesselOption.disabled = !vesselReady;
    if (!vesselReady && scopeSelect.value === 'vessel') scopeSelect.value = 'local';
    projectWrap.hidden = scopeSelect.value !== 'vessel';
  }

  function renderEvents(events: AuditEvent[]) {
    listEl.replaceChildren();
    if (!events.length) {
      const empty = document.createElement('p');
      empty.className = 'muted';
      empty.textContent = '暂无匹配的审计调用记录';
      listEl.append(empty);
      return;
    }
    for (const [workId,group] of groupCalls(events)) {
      const section = document.createElement('details');
      section.className = 'calls-group';
      section.open = !collapsed.has(workId);
      const summary = document.createElement('summary');
      summary.textContent = (workId || '未绑定工作') + ' · ' + group.length + ' 条';
      section.append(summary);
      section.ontoggle = () => {
        if (section.open) collapsed.delete(workId);
        else collapsed.add(workId);
      };
      listEl.append(section);
      for (const item of group) section.append(eventCard(item));
    }
  }

  function eventCard(item: AuditEvent) {
      const card = document.createElement('article');
      card.className = 'call-entry';
      card.tabIndex = 0;
      card.setAttribute('aria-keyshortcuts', 'J K ArrowDown ArrowUp');
      const head = document.createElement('div');
      head.className = 'call-head';
      const ts = document.createElement('span');
      ts.className = 'mono';
      ts.textContent = formatAuditTime(item.ts);
      const surface = document.createElement('span');
      surface.className = 'pill';
      surface.dataset.state = 'idle';
      surface.textContent = auditSurfaceLabel(item.surface);
      const verdictInfo = auditVerdictInfo(item.verdict);
      const verdict = document.createElement('span');
      verdict.className = 'pill';
      verdict.dataset.state = verdictInfo.state;
      verdict.textContent = verdictInfo.label;
      const risk = document.createElement('span');
      risk.className = 'pill';
      const level = callRisk(item);
      risk.dataset.state = level.state;
      risk.textContent = level.text;
      head.append(ts, surface, verdict, risk);

      const main = document.createElement('p');
      main.className = 'call-main';
      const workPart = item.work_id ? ` · ${item.work_id}` : '';
      const actorPart = item.actor ? `${item.actor} · ` : '';
      main.textContent = `${actorPart}${item.action} → ${item.target}${workPart}`;
      card.setAttribute('aria-label', main.textContent);

      card.append(head, main);
      if (item.risk_flags?.length) {
        const flags = document.createElement('div');
        flags.className = 'call-flags';
        for (const flag of item.risk_flags) {
          const chip = document.createElement('span');
          chip.className = 'pill gold';
          chip.textContent = flag;
          flags.append(chip);
        }
        card.append(flags);
      }
      if (item.detail) {
        const detail = document.createElement('p');
        detail.className = 'muted';
        detail.textContent = item.detail;
        card.append(detail);
      }
      if (item.verdict === 'confirm') {
        const inspect = textButton('查看人工确认');
        inspect.onclick = () => { void opts.inspect(item); };
        card.append(inspect);
      }
      return card;
  }

  async function load() {
    if (!opts.native) {
      statusEl.textContent = '请在舰桥桌面应用内查看审计时间线。';
      listEl.replaceChildren();
      return;
    }
    const ticket = ++generation;
    const scope = scopeSelect.value;
    const project = projectSelect.value;
    sourceLabel = '';
    entries = [];
    visible = [];
    exportButton.disabled = true;
    listEl.replaceChildren();
    const workId = workIdInput.value.trim();
    if (workId && !isValidWorkId(workId)) {
      statusEl.dataset.state = 'error';
      statusEl.textContent = 'work_id 格式应为 wk-YYYYMMDD-HHMM-4位十六进制';
      return;
    }
    statusEl.dataset.state = '';
    statusEl.textContent = '正在读取审计时间线…';
    try {
      let calls: AuditEvent[];
      if (scope === 'vessel') {
        const res = await invoke<{ calls?: AuditEvent[] }>('vessel_calls_timeline', {
          project,
          work_id: workId || null,
          limit: 100,
        });
        calls = res.calls ?? [];
      } else {
        calls = await invoke<AuditEvent[]>('local_calls_timeline', {
          work_id: workId || null,
          limit: 100,
        });
      }
      if (ticket !== generation || !modal.open) return;
      entries = calls ?? [];
      sourceLabel = scope === 'vessel' ? '舰艇 · ' + project : '本机门卫';
      applyFilters();
    } catch (error) {
      if (ticket === generation) {
        statusEl.dataset.state = 'error';
        statusEl.textContent = String(error);
      }
    }
  }

  verdictSelect.onchange = applyFilters;
  exportButton.onclick = () => { if (visible.length) void copyText(exportCalls(visible),statusEl,'已复制脱敏摘要，不含目标、成员和路径。'); };
  keyword.oninput = applyFilters;
  keyword.onkeydown = (event) => {
    if (event.key === 'Enter') event.preventDefault();
  };
  scopeSelect.onchange = () => { syncScope(); void load(); };
  projectSelect.onchange = () => { void load(); };
  queryButton.onclick = () => { void load(); };
  refreshButton.onclick = () => { void load(); };
  workIdInput.onkeydown = (event) => {
    if (event.key === 'Enter') { event.preventDefault(); void load(); }
  };
  listEl.onkeydown = (event) => {
    if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey || !['j','k','ArrowDown','ArrowUp'].includes(event.key)) return;
    const target = event.target;
    if (!(target instanceof Element)) return;
    const cards = [...listEl.querySelectorAll<HTMLElement>('.call-entry')].filter((card) => card.getClientRects().length);
    const index = cards.findIndex((card) => card.contains(target));
    if (index < 0) return;
    event.preventDefault();
    cards[(index + (event.key === 'j' || event.key === 'ArrowDown' ? 1 : cards.length-1)) % cards.length].focus();
  };

  function open(verdict?: 'allow' | 'block' | 'confirm', workId?: string) {
    if (modal.open) return;
    const projects = opts.projects();
    projectSelect.replaceChildren(...projects.map((id) => new Option(id, id)));
    if (verdict) verdictSelect.value = verdict;
    if (workId && isValidWorkId(workId)) {
      scopeSelect.value = 'local';
      workIdInput.value = workId;
      keyword.value = verdictSelect.value = '';
      collapsed.delete(workId);
    }
    syncScope();
    void opts.present('calls-dialog');
    void load();
  }
  openButton.onclick = () => open();

  return {
    open,
    syncVesselState() {
      if (!modal.open) return;
      const oldScope = scopeSelect.value;
      const oldProject = projectSelect.value;
      const projects = opts.projects();
      if (JSON.stringify(projects) !== JSON.stringify([...projectSelect.options].map((option) => option.value))) {
        projectSelect.replaceChildren(...projects.map((id) => new Option(id, id)));
        if (projects.includes(oldProject)) projectSelect.value = oldProject;
      }
      syncScope();
      if (oldScope !== scopeSelect.value || (scopeSelect.value === 'vessel' && oldProject !== projectSelect.value)) void load();
    },
  };
}
