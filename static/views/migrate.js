// 「整理」页（新结构，总计划 M8；老的是 app.js 的 viewMigrate / invSection）：整理的阶段、查重、git 正本、副本分析；
// 无 git 的目录分类和数据集清单（agent-kit inventory/，GET /api/inventory?name=bare_classification | datasets）；已定规则。整理结束后可以不看。
import { html, raw } from "../core/dom.js";
import { get } from "../core/api.js";
import { ago } from "../core/text.js";
import { part, pill, empty, table } from "../core/ui.js";
import { HOSTS, bytes, copyBtn, hostChip } from "../core/fmt.js";

const BARE = {
  project: ["自有项目", "ok", "git init 收进正本（先按副本合并）"], nested: ["子目录", "idle", "外层才是项目，对外层做一次"],
  "vendor-sdk": ["第三方/SDK", "idle", "标为上游，记来源和版本"], "build-output": ["构建产物", "idle", "可重建，确认后挪走"],
  "extracted-archive": ["解压的下载", "idle", "记来源后归档或删"], unknown: ["看不出", "warn", "需要人看一眼"],
};
const S = { bare: null, ds: null, rules: null, busy: false, f: { cls: "", host: "", q: "" }, dsAll: false };

async function load(c) {
  if (S.busy || S.bare) return;
  S.busy = true;
  try { [S.bare, S.ds] = await Promise.all([get("/api/inventory?name=bare_classification"), get("/api/inventory?name=datasets")]); }
  catch (e) { S.bare = { ok: false, error: "读取失败：" + e.message }; S.ds = { rows: [] }; }
  // 「已定规则」不在页面每分钟取的 /api/status?lite=1 里（11-12 优化：压缩后还有 11 KB，只有这页用），这里自己取一次
  try { S.rules = (await get("/api/status?part=decisions"))?.data?.decisions || []; } catch (e) { S.rules = []; }
  S.busy = false; c.rerender();
}

function inv() {
  if (!S.bare || !S.ds) return empty("正在读取分类表…");
  if (S.bare.ok === false) return empty(S.bare.error);
  const rows = S.bare.rows || [], f = S.f;
  const sum = table({ cards: false, cols: [{ th: "类别" }, { th: "建议", cls: "small" }, ...HOSTS.map((h) => ({ th: h, cls: "r" }))], rows: Object.entries(BARE).map(([k, [t, cls, act]]) => [pill(cls, t), act,
    ...HOSTS.map((h) => { const n = rows.filter((r) => r.class === k && r.host === h).length; return n ? html`<button type="button" class="link" data-mg-f="${k}|${h}">${n}</button>` : "—"; })]) });
  const units = new Map();
  for (const r of rows) {
    if ((f.cls && r.class !== f.cls) || (f.host && r.host !== f.host)) continue;
    if (f.q && !(r.path + " " + r.parent_project).toLowerCase().includes(f.q.toLowerCase())) continue;
    const key = r.host + "|" + (r.parent_project || r.path);
    if (!units.has(key)) units.set(key, { host: r.host, path: r.parent_project || r.path, n: 0, mb: 0, lower: false, cls: {}, last: "", reason: r.reason });
    const u = units.get(key); u.n++; const mb = Number(r.size_mb) || 0; u.mb += Math.abs(mb); if (mb < 0) u.lower = true;
    u.cls[r.class] = (u.cls[r.class] || 0) + 1; if (r.last_modified > u.last) u.last = r.last_modified;
  }
  const list = [...units.values()].sort((a, b) => b.mb - a.mb);
  const urows = list.slice(0, 150).map((u) => [html`${hostChip(u.host)}<div class="path">${u.path} ${copyBtn(u.path)}</div><div class="small muted">${(u.reason || "").slice(0, 140)}</div>`,
    Object.entries(u.cls).map(([c, n]) => pill(BARE[c]?.[1] || "idle", `${BARE[c]?.[0] || c}${n > 1 ? " " + n : ""}`)), u.n, `${u.lower ? "≥ " : ""}${bytes(u.mb * 1048576)}`, u.last]);
  const all = S.ds.rows || [], ds = all.filter((r) => S.dsAll || r.real_data !== "no"), gb = (r) => Number(r.size_gb) || Number(r.min_size_gb) || 0;
  const dsRows = [...ds].sort((a, b) => gb(b) - gb(a)).slice(0, 120).map((r) => [html`${hostChip(r.host)}<div class="path">${r.path} ${copyBtn(r.path)}</div>${r.note ? html`<div class="small muted">${r.note}</div>` : ""}`,
    pill(r.likely_public === "yes" ? "ok" : r.likely_public === "no" ? "warn" : "idle", { yes: "公开", no: "自采", unknown: "不确定" }[r.likely_public] || r.likely_public),
    pill(r.real_data === "yes" ? "ok" : r.real_data === "no" ? "idle" : "warn", { yes: "像数据", no: "只是名字像", unknown: "待确认" }[r.real_data] || r.real_data),
    r.size_gb ? bytes(Number(r.size_gb) * 1073741824) : r.min_size_gb ? "≥ " + bytes(Number(r.min_size_gb) * 1073741824) : "—"]);
  const counts = { yes: 0, unknown: 0, no: 0 }; all.forEach((r) => { counts[r.real_data] = (counts[r.real_data] || 0) + 1; });
  return html`${part("无 git 的目录", { note: `${rows.length} 个目录，合成 ${new Set(rows.map((r) => r.host + "|" + (r.parent_project || r.path))).size} 组。`,
      more: html`<p>只看路径、大小、日期，不打开文件。</p>` },
      html`${sum}<div class="filters"><input id="mg-q" type="search" placeholder="搜路径" value="${f.q}" aria-label="搜路径">
        ${f.cls || f.host ? html`<span class="chip">${BARE[f.cls]?.[0] || "全部类别"} · ${f.host || "全部机器"}</span><button type="button" class="link small" data-mg-f="|">清除筛选</button>` : ""}
        <span class="muted">${list.length} 个处理单元${list.length > 150 ? "（按大小显示前 150）" : ""}</span></div>
      ${urows.length ? table({ cards: false, cols: [{ th: "处理单元", wide: true }, { th: "包含" }, { th: "目录数", cls: "r" }, { th: "大小", cls: "r" }, { th: "最后修改", cls: "r small" }], rows: urows }) : empty("没有匹配的。")}`)}
    ${part("数据集", { note: `像真数据 ${counts.yes}，待确认 ${counts.unknown}，只是名字像 ${counts.no}。`,
      more: html`<p>只是名字像的，多半是代码里的包。</p>` },
      html`<div class="filters"><label class="small"><input type="checkbox" id="mg-dsall"${S.dsAll ? " checked" : ""}> 也显示“只是名字像”的</label><span class="muted">${ds.length} 个，按大小显示前 120</span></div>
      ${table({ cards: false, cols: [{ th: "目录", wide: true }, { th: "来源" }, { th: "判断" }, { th: "大小", cls: "r" }], rows: dsRows })}`)}`;
}

function render(ctx, d = {}) {
  const notes = d.notes || {};
  const vc = (v) => (v.startsWith("保留") ? "ok" : v.startsWith("⚠") ? "warn" : "idle");
  const asks = (notes.asks || []).map((a) => html`<div class="ask"><div>${pill(a.level, a.tag)}</div><p>${a.text}</p></div>`);
  return html`<div class="phases">${(notes.phases || []).map((p) => html`<div class="phase ${p.state}"><span class="no">阶段 ${p.no}</span><span class="nm">${p.name}</span><span class="st">${p.note || (p.state === "done" ? "完成" : "")}</span></div>`)}</div>
    ${part("待你决定", "", asks.length ? html`<div class="asks">${asks}</div>` : empty("没有。"))}
    ${part("查重", "按大小和抽样比对，不查数据集。", table({ cards: false, cols: [{ th: "机器" }, { th: "≥20MB 文件", cls: "r" }, { th: "数据集目录", cls: "r" }, { th: "列表" }],
      rows: (d.dupscan?.lists || []).map((l) => [l.host, l.files.toLocaleString(), l.datasets ? l.datasets.toLocaleString() : "—", l.done ? pill("ok", "完成") : pill("run", "进行中")]) }))}
    ${part("git 正本", { note: "ubuntu 上的主仓库。", more: raw("<p>old/ 是旧副本收进来的分支，wip 是没提交的改动。</p>") }, table({ cards: false, cols: [{ th: "仓库", wide: true }, { th: "分支", cls: "r" }, { th: "old/", cls: "r" }, { th: "wip", cls: "r" }, { th: "大小", cls: "r" }, { th: "更新", cls: "r" }],
      rows: (d.git || []).map((g) => [html`<b>${g.name}</b>${g.lfs ? html` <span class="chip">LFS</span>` : ""}`, g.branches, g.old || "—", g.wip || "—", bytes(g.size), g.updated ? ago(g.updated) : "—"]) }))}
    ${part("副本分析", "", table({ cards: false, cols: [{ th: "组" }, { th: "项目" }, { th: "机器" }, { th: "路径", wide: true }, { th: "结论" }],
      rows: (d.copy_plan || []).map((r) => [html`<span class="mono">${r.group}</span>`, r.project, hostChip(r.host), html`<span class="path">${r.path}</span>`, pill(vc(r.verdict), r.verdict)]) }))}
    ${inv()}
    ${part("已定规则", { note: "整理时定下的规矩。", more: raw(`<p>原文在 agent-kit 的 <span class="mono">inventory/decisions.md</span>。</p>`) }, html`<ol class="decisions">${(d.decisions?.length ? d.decisions : S.rules || []).map((x) => html`<li value="${x.no}">${x.text}</li>`)}</ol>`)}`;
}

function mount(root, c) {
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-mg-f]");
    if (!b) return;
    [S.f.cls, S.f.host] = b.dataset.mgF.split("|");
    c.rerender();
  });
  root.addEventListener("change", (e) => { if (c.active() && e.target.id === "mg-dsall") { S.dsAll = e.target.checked; c.rerender(); } });
  root.addEventListener("input", (e) => { if (c.active() && e.target.id === "mg-q") { S.f.q = e.target.value; c.rerender(); } });
}

export default { id: "migrate", load, render, mount };
