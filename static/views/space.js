// 「空间」页（新结构，总计划 M8；老的是 app.js 的 viewSpace / loadSpace）：每块盘逐层看大目录——缓存、数据集、待删除、旧目录各占多少。
// GET /api/space/summary、GET /api/space?host=&path=。只看，不删；清理走「清理」页审批。
import { html } from "../core/dom.js";
import { get } from "../core/api.js";
import { T, ago } from "../core/text.js";
import { part, pill, empty, table } from "../core/ui.js";
import { HOSTS, bytes, copyBtn, hostChip, chip } from "../core/fmt.js";

const CAT = { cache: ["缓存", "node_modules、虚拟环境、pip/npm 缓存等，可重建"], dataset: ["数据集", "按性质整体决定"], dup: ["待删除", "_dup_待删除，30 天后删"],
  old: ["旧目录", "_old_ 开头的（整理时改名留下的）、Syncthing 的 .stversions 旧版本"], system: ["系统/应用", "AppData、Library 等"], vcs: [".git", "版本历史"] };
const S = { summary: null, host: "", path: "", res: null, roots: [], busy: false };
const bar = (pct) => html`<div class="bar"><i style="width:${pct.toFixed(1)}%"></i></div>`;

async function load(c, force, host, path) {
  S.busy = true; c.rerender();
  try {
    if (!S.summary || force) S.summary = await get("/api/space/summary");
    if (host !== undefined) {
      S.host = host; S.path = path || "";
      S.res = await get(`/api/space?host=${encodeURIComponent(host)}&path=${encodeURIComponent(S.path)}`);
      if (!S.path && S.res.roots) S.roots = S.res.roots;
    }
  } catch (e) { S.summary = S.summary || { ok: false, error: "读取失败：" + e.message }; }
  S.busy = false; c.rerender();
}

function drill() {
  if (!S.host) return "";
  if (!S.res?.ok) return S.busy ? empty(`正在读取 ${S.host}…`) : S.res ? empty(S.res.error || "读取失败") : "";
  const r = S.res, max = Math.max(1, ...r.children.map((c) => c.size)), specialOf = new Map((r.specials || []).map((s) => [s.path, s.cat]));
  const crumbs = [html`<button type="button" class="link" data-sp-path="">${S.host}</button>`];
  if (r.path) {
    const root = S.roots.find((x) => r.path.startsWith(x.path)), base = root ? root.path : "";
    crumbs.push(html`<button type="button" class="link" data-sp-path="${base}">${base}</button>`);
    const sep = r.path.includes("\\") ? "\\" : "/";
    let acc = base.replace(/[\\/]$/, "");
    for (const seg of r.path.slice(base.length).split(/[\\/]/).filter(Boolean)) { acc += sep + seg; crumbs.push(html`<button type="button" class="link" data-sp-path="${acc}">${seg}</button>`); }
  }
  const kids = r.children.map((c) => { const name = r.path ? c.path.slice(r.path.replace(/[\\/]$/, "").length + 1) : c.path, cat = specialOf.get(c.path);
    return [html`<button type="button" class="link" data-sp-path="${c.path}">${name || c.path}</button> ${cat ? pill("idle", CAT[cat]?.[0] || cat) : ""}`, html`${bytes(c.size)}${bar(c.size / max * 100)}`, (c.files || 0).toLocaleString(), copyBtn(c.path)]; });
  const specials = (r.specials || []).slice(0, 30).map((s) => [html`<span class="path">${s.path}</span>`, pill("idle", CAT[s.cat]?.[0] || s.cat), bytes(s.size), (s.files || 0).toLocaleString(), copyBtn(s.path)]);
  const big = (r.big || []).map((b) => [html`<b>${b.name}</b><div class="path muted">${b.dir}</div>`, bytes(b.size), ago(b.mtime), copyBtn(b.dir + (b.dir.includes("\\") ? "\\" : "/") + b.name)]);
  return part("逐层查看", { note: "点目录往下看。", more: html`<p>只往下看 3 层。</p>` },
    html`<div class="crumbs">${crumbs.map((x, i) => html`${i ? html`<span class="muted"> / </span>` : ""}${x}`)}</div>
    ${!r.path && (r.roots || []).length ? html`<div class="chips">${r.roots.map((x) => chip("", `${x.path} · 盘剩 ${bytes(x.free)}`))}</div>` : ""}
    ${kids.length ? table({ cards: false, cols: [{ th: "目录", wide: true }, { th: "大小", cls: "r" }, { th: "文件数", cls: "r" }, { th: "", act: true }], rows: kids }) : empty("这一层下面没有更细的统计。")}
    ${specials.length ? html`<h3 class="sub">其中的特殊目录</h3>${table({ cards: false, cols: [{ th: "路径", wide: true }, { th: "类别" }, { th: "大小", cls: "r" }, { th: "文件数", cls: "r" }, { th: "", act: true }], rows: specials })}` : ""}
    ${big.length ? html`<h3 class="sub">大于 100MB 的文件</h3>${table({ cards: false, cols: [{ th: "文件", wide: true }, { th: "大小", cls: "r" }, { th: "修改", cls: "r" }, { th: "", act: true }], rows: big })}` : ""}`);
}

function render() {
  const sum = S.summary;
  if (!sum) return empty(S.busy ? "正在读取空间数据…" : T.notLoaded);
  if (sum.ok === false) return part("空间", "", empty(sum.error));
  const by = {}; for (const c of sum.cats || []) (by[c.host] ||= {})[c.cat] = c.size;
  const cats = ["cache", "dataset", "dup", "old", "system"];
  const rows = HOSTS.map((h) => { const v = by[h] || {}, scan = (sum.scans || []).find((s) => s.host === h), rec = (v.cache || 0) + (v.dup || 0) + (v.old || 0);
    return [html`<button type="button" class="link" data-sp-host="${h}"><b>${h}</b></button>`, ...cats.map((c) => (v[c] ? bytes(v[c]) : "—")), html`<b>${rec ? bytes(rec) : "—"}</b>`, scan ? ago(scan.scanned_at) : "未扫描"]; });
  const topList = (cat) => (sum.top?.[cat] || []).slice(0, 15).map((s) => [hostChip(s.host), html`<span class="path">${s.path}</span>`, bytes(s.size), copyBtn(s.path)]);
  const topCols = [{ th: "机器" }, { th: "路径", wide: true }, { th: "大小", cls: "r" }, { th: "", act: true }];
  const big = (sum.big || []).slice(0, 15).map((b) => [hostChip(b.host), html`<b>${b.name}</b><div class="path muted">${b.dir}</div>`, bytes(b.size), copyBtn(b.dir + (b.dir.includes("\\") ? "\\" : "/") + b.name)]);
  return html`${part("各机器的空间", { note: "点机器名一层层往下看。", more: html`<p>可清理 = 缓存 + 待删除 + 旧目录，不算数据集。</p>` },
      table({ cards: false, cols: [{ th: "机器" }, ...cats.map((c) => ({ th: html`<span title="${CAT[c][1]}">${CAT[c][0]}</span>`, cls: "r" })), { th: "可清理*", cls: "r" }, { th: "扫描于", cls: "small" }], rows,
        rowAttr: (i) => ((sum.scans || []).some((s) => s.host === HOSTS[i]) ? "" : 'class="dim"') }))}
    ${drill()}
    ${part("最大的缓存", "都能重新生成，删了最安全。", table({ cards: false, cols: topCols, rows: topList("cache") }))}
    ${part("最大的数据集", "", table({ cards: false, cols: topCols, rows: topList("dataset") }))}
    ${part("最大的文件", "全部机器里进了索引的单个文件。", table({ cards: false, cols: [{ th: "机器" }, { th: "文件", wide: true }, { th: "大小", cls: "r" }, { th: "", act: true }], rows: big }))}`;
}

function mount(root, c) {
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const h = e.target.closest("[data-sp-host]");
    if (h) return load(c, false, h.dataset.spHost, "");
    const p = e.target.closest("[data-sp-path]");
    if (p) load(c, false, S.host, p.dataset.spPath);
  });
}

export default { id: "space", load: (c, force) => load(c, force), render, mount };
