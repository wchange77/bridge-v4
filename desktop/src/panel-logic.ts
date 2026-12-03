import { isValidWorkId, auditSurfaceLabel, formatAuditTime, type AuditEvent, type HandoverAnnotation } from './workbench.ts';

export const JOIN_CONFIG_LIMIT = 24_576;
export const VESSEL_PROJECT_LIMIT = 16;
const JOIN_SCHEMA = 'bridge-vessel-join-v1';
const JOIN_FIELDS = ['schema', 'vessel_url', 'intel_url', 'clean_signing_key', 'local_llm_url', 'local_llm_model', 'projects'];
const CREDENTIAL = /(?:bvl_|bm_|brf_|gh[pousr]_|github_pat_|glpat-|sk[-_])[a-z0-9_-]{12,}|\b(?:AKIA|ASIA)[A-Z0-9]{16}\b|\bAIza[a-z0-9_-]{25,}\b|\beyJ[a-z0-9_-]{8,}\.[a-z0-9_-]{8,}\.[a-z0-9_-]{12,}\b|-----BEGIN .*PRIVATE KEY-----/i;
const PRIVATE_REF = /private|\.env|\.ssh|\.gemini|\.claude|\.codex|oauth|credential|cookie|api_key|bvl_|bm_|brf_|sk[-_]|ghp_|github_pat_|glpat-|akia|asia|aiza|secret_key|access_token|refresh_token|client_secret|passwd/i;
const IPV6_LOOPBACK = '[' + ['', '', '1'].join(':') + ']';

export interface VesselProjectRef { project_id: string; repo: string }

function joinRecord(value: unknown, fields: readonly string[], description: string): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error(`${description}须为 JSON 对象。`);
  const entries = Object.entries(value);
  if (entries.some(([key]) => !fields.includes(key))) {
    throw new Error(`${description}含未知字段。请移除令牌、本机路径或其他额外字段。`);
  }
  if (entries.some(([, text]) => typeof text === 'string' && CREDENTIAL.test(text))) {
    throw new Error('入舰配置含疑似个人令牌或私钥。请向管理员索取不含凭证的配置。');
  }
  return value as Record<string, unknown>;
}

function optionalText(value: unknown, label: string): string | null {
  if (value == null) return null;
  if (typeof value !== 'string') throw new Error(`${label}须填写文本或留空。`);
  return value.trim() || null;
}

function isIpv4Loopback(host: string) {
  const m = /^(\d+)\.(\d+)\.(\d+)\.(\d+)$/.exec(host);
  return Boolean(m && Number(m[1]) === 127 && Number(m[2]) === 0 && Number(m[3]) === 0 && Number(m[4]) === 1);
}

function httpUrl(text: string, issue: string): URL {
  if (!/^https?:\/\/[^/]/i.test(text) || /[\s\x00-\x1f\x7f\\@?#%]/.test(text)) throw new Error(issue);
  try {
    const url = new URL(text);
    if (!url.hostname || CREDENTIAL.test(text)) throw new Error(issue);
    return url;
  } catch { throw new Error(issue); }
}

function vesselOrigin(value: unknown, label: string, required = false): string | null {
  const issue = `${label}须为 HTTPS 源地址（无账号、路径、查询或片段）。本机联调支持回环 HTTP。`;
  const text = optionalText(value, label);
  if (!text) {
    if (required) throw new Error(`缺少${label}。`);
    return null;
  }
  const url = httpUrl(text, issue);
  const loopback = isIpv4Loopback(url.hostname) || url.hostname === IPV6_LOOPBACK;
  if (url.pathname !== '/' || (url.protocol === 'http:' && !loopback)) throw new Error(issue);
  return url.origin;
}

function isLanHttpModelHost(host: string) {
  if (host === 'localhost' || host === IPV6_LOOPBACK) return true;
  const ipv4 = /^(\d+)\.(\d+)\.(\d+)\.(\d+)$/.exec(host);
  if (!ipv4) return false;
  const first = Number(ipv4[1]), second = Number(ipv4[2]);
  return first === 10 || first === 127 || (first === 192 && second === 168)
    || (first === 172 && second >= 16 && second <= 31)
    || (first === 100 && second >= 64 && second <= 127);
}

export function parseLocalModelUrl(value: unknown): string | null {
  const label = '局域网小模型地址';
  const text = optionalText(value, label);
  if (!text) return null;
  const issue = `${label}须为局域网/回环 HTTP 或无凭证 HTTPS 地址，且不含查询、片段或百分号编码。`;
  const url = httpUrl(text, issue);
  if (url.protocol === 'http:' && !isLanHttpModelHost(url.hostname)) throw new Error(issue);
  return url.pathname === '/' ? url.origin : url.href;
}

export function parseLocalModelName(value: unknown): string | null {
  const label = '本地模型名称';
  const text = optionalText(value, label);
  if (!text) return null;
  if (text.length > 128 || /[\s\x00-\x1f\x7f]/.test(text) || CREDENTIAL.test(text) || PRIVATE_REF.test(text)) {
    throw new Error(`${label}无效或含疑似敏感前缀。`);
  }
  return text;
}

export function canUseNativeDiffModel(url: string | null) {
  if (!url) return false;
  try { return Boolean(parseLocalModelUrl(url)); }
  catch { return false; }
}

function projectSlug(value: string) {
  return /^[a-z0-9][a-z0-9._-]{0,79}$/i.test(value) && !value.includes('..') && !PRIVATE_REF.test(value);
}

function parseVesselProjects(value: unknown): VesselProjectRef[] {
  if (!Array.isArray(value)) throw new Error('项目列表 projects 须为 JSON 数组。');
  if (value.length > VESSEL_PROJECT_LIMIT) throw new Error(`最多登记 ${VESSEL_PROJECT_LIMIT} 个公开项目。`);
  const ids = new Set<string>();
  return value.map((entry) => {
    const row = joinRecord(entry, ['project_id', 'repo'], '项目条目');
    const project_id = optionalText(row.project_id, '项目 ID');
    const repo = optionalText(row.repo, '仓库标识');
    if (!project_id || !projectSlug(project_id)) throw new Error('请填写有效的公开项目 ID。');
    if (!repo) throw new Error('请填写仓库标识（仓库名或 owner/repo）。');
    const parts = repo.split('/');
    if (parts.length > 2 || !parts.every(projectSlug)) throw new Error('请填写有效的公开仓库标识（仓库名或 owner/repo）。');
    if (ids.has(project_id)) throw new Error('项目列表含重复的项目 ID。');
    ids.add(project_id);
    return { project_id, repo };
  });
}

export function parseVesselJoinConfig(raw: string) {
  // shortcut: 24 KiB 足以容纳 16 个项目，入舰协议扩充时再调整。
  if (raw.length > JOIN_CONFIG_LIMIT) throw new Error('入舰配置过长，请检查是否粘贴了其他内容。');
  if (CREDENTIAL.test(raw)) throw new Error('入舰配置含疑似个人令牌或私钥。请向管理员索取不含凭证的配置。');
  let parsed: unknown;
  try { parsed = JSON.parse(raw); }
  catch { throw new Error('入舰配置不是有效的 JSON，请完整复制后重试。'); }
  const pack = joinRecord(parsed, JOIN_FIELDS, '入舰配置');
  if (pack.schema !== JOIN_SCHEMA) throw new Error(`入舰配置缺少或不支持 schema，须为 ${JOIN_SCHEMA}。`);
  const endpoint = vesselOrigin(pack.vessel_url, '舰艇地址', true)!;
  const intel_endpoint = vesselOrigin(pack.intel_url, 'Intel 地址');
  const local_llm_url = parseLocalModelUrl(pack.local_llm_url);
  const local_llm_model = parseLocalModelName(pack.local_llm_model);
  const clean_signing_key = optionalText(pack.clean_signing_key, '清理签名公钥')?.toLowerCase() ?? null;
  if (clean_signing_key && !/^[0-9a-f]{64}$/.test(clean_signing_key)) {
    throw new Error('清理签名公钥须为 64 位十六进制 Ed25519 公钥。');
  }
  return { endpoint, intel_endpoint, clean_signing_key, local_llm_url, local_llm_model, projects: parseVesselProjects(pack.projects) };
}

type Decision = 'accepted' | 'rejected';
type Change = { id: string; before?: Decision; after?: Decision };

export class ReviewDraft {
  private past: Change[] = [];
  private future: Change[] = [];
  private readonly staged = new Map<string, Decision>();
  get canUndo() { return this.past.length > 0; }
  get canRedo() { return this.future.length > 0; }
  change(id: string, decision: Decision, original: HandoverAnnotation['decision']) {
    const before = this.staged.get(id);
    if ((before ?? original) === decision) return;
    const after = decision === original ? undefined : decision;
    this.past.push({ id,before,after });
    // shortcut: keep 256 local undo steps (backend caps annotations at 256), expand if review scope grows.
    if (this.past.length > 256) this.past.shift();
    this.future = [];
    this.set(id,after);
  }
  private set(id: string, value?: Decision) {
    if (value) this.staged.set(id,value);
    else this.staged.delete(id);
  }
  undo() {
    const old = this.past.pop();
    if (old) { this.future.push(old); this.set(old.id,old.before); }
  }
  redo() {
    const next = this.future.pop();
    if (next) { this.past.push(next); this.set(next.id,next.after); }
  }
  decisions(annotations: readonly HandoverAnnotation[]) {
    return annotations.flatMap((item) => {
      const decision = this.staged.get(item.id);
      return decision && item.decision !== decision ? [{ id:item.id, decision }] : [];
    });
  }
  project(annotations: readonly HandoverAnnotation[]) {
    return annotations.map((item) => ({ ...item, decision:this.staged.get(item.id) ?? item.decision }));
  }
}

export function handoverPreview(source: string, annotations: readonly HandoverAnnotation[]) {
  if (source.length > 65536) return { text:null, issue:'正文超出后端支持的 64 KiB 上限。' };
  const lines = source.split(/\r?\n/);
  if (source === '' || source.endsWith('\n')) lines.pop();
  const inserts = new Map<number, string[]>();
  const cuts: [number, number][] = [];
  const invalid = { text:null, issue:'已接受的动作超出正文范围，无法预览。' };
  for (const item of annotations) {
    if (item.decision !== 'accepted' || item.op === 'comment') continue;
    const start = item.line_start, end = item.line_end;
    if (!Number.isInteger(start) || !Number.isInteger(end) || start < 0 || end < start || end > lines.length) return invalid;
    if (item.op === 'insert') {
      if (start !== end || !item.text || item.text.length > 4096) return invalid;
      const group = inserts.get(start) ?? [];
      group.push(item.text);
      inserts.set(start,group);
    } else if (item.op === 'strike' && start > 0) cuts.push([start,end]);
    else return invalid;
  }
  cuts.sort((a,b) => a[0]-b[0]);
  for (let i=1;i<cuts.length;i+=1) if (cuts[i-1][1]>=cuts[i][0]) {
    return { text:null, issue:'已接受的划掉区间重叠：L' + cuts[i][0] + '–L' + Math.min(cuts[i-1][1],cuts[i][1]) };
  }
  const output = [...(inserts.get(0) ?? [])];
  let cursor = 0;
  for (const [i,line] of lines.entries()) {
    const no = i+1;
    if (!cuts[cursor] || no < cuts[cursor][0]) output.push(line);
    if (no === cuts[cursor]?.[1]) cursor += 1;
    const after = inserts.get(no);
    if (after) for (const text of after) output.push(text);
  }
  return { text:output.join('\n'), issue:'' };
}

export function filterReview(annotations: readonly HandoverAnnotation[], filter: string) {
  return annotations.filter((item) => !filter || (filter === 'pending' ? item.decision === 'pending' : item.op === filter));
}

export function groupCalls(entries: readonly AuditEvent[]) {
  const groups = new Map<string, AuditEvent[]>();
  for (const item of entries) {
    const id = typeof item.work_id === 'string' ? item.work_id.trim() : '';
    const key = isValidWorkId(id) ? id : '';
    const rows = groups.get(key) ?? [];
    rows.push(item);
    groups.set(key,rows);
  }
  return groups;
}

export function callRisk(item: AuditEvent) {
  if (item.verdict === 'block') return { text:'高风险 · 已阻断', state:'failed' };
  if (item.verdict === 'confirm' || item.risk_flags?.length) return { text:'需复核', state:'waiting_approval' };
  return item.verdict === 'allow' ? { text:'常规', state:'idle' } : { text:'风险未知', state:'waiting_approval' };
}

export function exportCalls(entries: readonly AuditEvent[]) {
  const rows = ['Calls 脱敏摘要 · ' + entries.length + ' 条', '时间\t工作号\t类别\t状态\t风险标记数'];
  for (const [key,items] of groupCalls(entries)) for (const item of items) {
    // Never export free text, host, actor, risk names, path, target, or backend error.
    const surface = ['mcp','git_gate','clean','handover','help','pod','agy'].includes(item.surface)
      ? auditSurfaceLabel(item.surface) : '其他';
    const verdict = ['allow','block','confirm'].includes(item.verdict) ? item.verdict : '未知';
    rows.push([formatAuditTime(item.ts),key || '—',surface,verdict,item.risk_flags?.length ?? 0].join('\t'));
  }
  return rows.join('\n');
}

export function latencyRank<T extends { delay?: number | null; alive?: boolean | null }>(nodes: readonly T[]): T[] {
  const score = (node: T) => node.alive === false ? Infinity :
    typeof node.delay === 'number' && Number.isFinite(node.delay) && node.delay >= 0 ? node.delay : Number.MAX_VALUE;
  return [...nodes].sort((a,b) => score(a)-score(b));
}

export function egressHealth(listening: boolean, gate?: boolean | null) {
  if (!listening) return { state:'failed', label:'出口未就绪 · 检查本机代理监听后刷新。' };
  if (gate === true) return { state:'passed', label:'已核验 · 当前出口符合固定基线。' };
  if (gate === false) return { state:'failed', label:'出口偏离基线 · 暂停 Cage，检查固定节点后重试。' };
  return { state:'waiting_approval', label:'正在等待独立核验；未把监听状态当作出口合规。' };
}
