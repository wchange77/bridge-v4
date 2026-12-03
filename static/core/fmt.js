// 舰桥前端新结构（总计划 M8）：几页都用的格式化——机器名单、字节数、提交状态、计划文档里那点 Markdown。
import { html, raw, esc } from "./dom.js";
import { pill, table } from "./ui.js";
import { ago } from "./text.js";

export const HOSTS = ["ubuntu", "mac", "win-desktop", "win-laptop"];
export const hostChip = (h) => html`<span class="host-chip">${h}</span>`;
export const hdot = (h) => html`<span class="hdot" data-h="${h}"></span>`;

export function bytes(b) {
  if (b == null || isNaN(b)) return "—";
  const u = ["B", "KB", "MB", "GB", "TB"]; let i = 0; let v = Number(b);
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  return (v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(1)) + " " + u[i];
}

// 告警阈值（agent-kit net/settings.json，随 /api/status 的 settings 来）；磁盘用到多少算黄 / 红
export const TH_DEFAULT = { disk_warn_pct: 85, disk_crit_pct: 90, mem_warn_pct: 90 };
export const th = (d) => ({ ...TH_DEFAULT, ...(d?.settings || {}) });
export const diskCls = (pct, d) => { const t = th(d); return pct >= t.disk_crit_pct ? "crit" : pct >= t.disk_warn_pct ? "warn" : ""; };
export const rate = (r) => (r == null ? "—" : r < 1048576 ? "<1 MB/s" : bytes(r) + "/s");
// 复制按钮：全站的 [data-copy] 处理（app.js）负责复制、出提示
export const copyBtn = (text) => html`<button type="button" class="link copybtn" data-copy="${text}" title="复制路径">复制</button>`;
export const chip = (cls, txt, title = "") => html`<span class="chip ${cls}"${title ? html` title="${title}"` : ""}>${txt}</span>`;

// agent-kit 提交推送的状态（KitCommitter）
export const commitText = (cm) => !cm ? "" : cm.state === "pending" ? "改动待提交（15 秒内）"
  : cm.state === "pushed" ? `已推送到 agent-kit 正本 ${cm.commit || ""}（${ago(cm.at)}）` : cm.state === "error" ? `提交失败：${cm.error}` : "";

// 计划文档（agent-kit docs/PLAN.md）里用到的那点 Markdown：表格、### 小标题、列表、段落；行内 `代码` 和 **粗体**。编号条目（A1、B2……）的表格加一列进度。
const mdInline = (s) => raw(esc(s).replace(/`([^`]+)`/g, '<span class="mono">$1</span>').replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>"));
const PROG = { done: ["完成", "ok"], doing: ["进行中", "run"], blocked: ["卡住", "crit"], todo: ["待开始", "idle"] };

function progressCell(id, block, progress) {
  const p = progress[id] || {}; let st = p.state;
  if (!st) st = block && block !== "—" && !block.startsWith("— ") ? "wait" : "todo";
  const [t, cls] = st === "wait" ? [`等：${block}`, "idle"] : PROG[st] || [st, "idle"];
  return html`${pill(cls, t)}${p.note ? html`<div class="muted small">${mdInline(p.note)}</div>` : ""}`;
}

export function md(lines, progress = {}) {
  const out = []; let i = 0;
  const cells = (r) => r.trim().replace(/^\||\|$/g, "").split("|").map((x) => x.trim());
  while (i < lines.length) {
    const l = lines[i];
    if (/^\s*\|/.test(l)) {
      const rows = []; while (i < lines.length && /^\s*\|/.test(lines[i])) rows.push(lines[i++]);
      const head = cells(rows[0]); const body = rows.slice(2).map(cells);
      const items = body.length && /^[A-D]\d+$/.test(body[0][0]);
      out.push(table({ cards: false, cols: [...head.map((h) => ({ th: mdInline(h) })), ...(items ? [{ th: "进度" }] : [])],
        rows: body.map((r) => [...r.map((c, j) => (items && j === 0 ? html`<span class="mono">${c}</span>` : mdInline(c))), ...(items ? [progressCell(r[0], r[2], progress)] : [])]) }));
      continue;
    }
    if (/^### /.test(l)) { out.push(html`<h3 class="sub">${mdInline(l.slice(4))}</h3>`); i++; continue; }
    if (/^\s*(\d+\.|-) /.test(l)) {
      const ordered = /^\s*\d+\./.test(l); const its = [];
      while (i < lines.length && /^\s*(\d+\.|-) /.test(lines[i])) its.push(lines[i++].replace(/^\s*(\d+\.|-) /, ""));
      const lis = its.map((x) => html`<li>${mdInline(x)}</li>`);
      out.push(ordered ? html`<ol class="md">${lis}</ol>` : html`<ul class="md">${lis}</ul>`); continue;
    }
    if (!l.trim()) { i++; continue; }
    const para = []; while (i < lines.length && lines[i].trim() && !/^\s*(\||#|\d+\. |- )/.test(lines[i])) para.push(lines[i++]);
    if (!para.length) { i++; continue; }
    out.push(html`<p class="md">${mdInline(para.join(" "))}</p>`);
  }
  return html`${out}`;
}

// 内存、负载的一行字：环境页、今天页的四台机器卡片共用（计划 4.4，原来在 views/env.js）
export const memText = (e) => { const m = e.mem; if (!m) return e.mem_total ? bytes(e.mem_total) : null;
  return `${bytes(m.used)} / ${bytes(m.total)}（${Math.round(m.pct)}%）${m.swap_total ? ` · 交换区 ${bytes(m.swap_used)} / ${bytes(m.swap_total)}` : ""}`; };
export const loadText = (e) => (e.load ? `${e.load.map((x) => x.toFixed(1)).join(" / ")}（${e.cpu?.cores || "?"} 核）` : e.cpu_pct != null ? `CPU ${Math.round(e.cpu_pct)}%` : null);
