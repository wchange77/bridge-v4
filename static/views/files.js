// 「文件」页（新结构，总计划 M8；老的是 app.js 的 viewFiles / runSearch / copiesTable）：四台文件名的索引（只记路径、大小、时间，不读内容）。
// GET /api/search?q=&host=&ext=&min_mb=&days=&sort=&limit=300、GET /api/copies?name=&size=（同名同大小的其他副本）。顶上的全站搜索经 bridge:search 事件交过来。
import { html, raw, esc } from "../core/dom.js";
import { get } from "../core/api.js";
import { ago } from "../core/text.js";
import { part, pill, empty, table, action } from "../core/ui.js";
import { HOSTS, bytes, copyBtn, hostChip } from "../core/fmt.js";

const S = { q: "", host: "", ext: "", min_mb: 0, days: 0, sort: "mtime", group: false, res: null, busy: false, seq: 0, open: null, copies: {}, timer: 0 };
let ctx = null;

async function search(c) {
  const seq = ++S.seq;
  if (!S.q.trim() && !S.ext.trim()) { S.res = null; return c.rerender(); }
  S.busy = true; S.open = null; c.rerender();
  try {
    const r = await get("/api/search?" + new URLSearchParams({ q: S.q, host: S.host, ext: S.ext, min_mb: S.min_mb, days: S.days, sort: S.sort, limit: 300 }));
    if (seq === S.seq) S.res = r;
  } catch (e) { if (seq === S.seq) S.res = { ok: false, error: "搜索失败：" + e.message }; }
  if (seq === S.seq) { S.busy = false; c.rerender(); }
}
const later = (c, ms) => { clearTimeout(S.timer); S.timer = setTimeout(() => search(c), ms); };

function load(c) {
  setTimeout(() => document.getElementById("fs-q")?.focus(), 0);   // 进这页就能直接打字
}

function copiesTable(cp, x) {
  const same = (c) => c.host === x.host && c.dir === x.dir && c.name === x.name;
  const rows = (list) => list.map((c) => { const full = c.dir + (c.dir.includes("\\") ? "\\" : "/") + c.name;
    return [hostChip(c.host), html`<span class="path">${full}${same(c) ? " （就是这个）" : ""}</span>`, ago(c.mtime), copyBtn(full)]; });
  const cols = [{ th: "机器" }, { th: "路径", wide: true }, { th: "修改", cls: "r" }, { th: "", act: true }];
  const others = cp.same.filter((c) => !same(c));
  return html`${others.length ? html`<p class="small">同名、同大小的有 ${others.length} 个：</p>${table({ cards: false, cols, rows: rows(cp.same) })}` : html`<p class="muted small">四台的索引里没有同名同大小的其他副本。</p>`}
    ${cp.renamed.length ? html`<p class="small">大小完全相同、名字不同的 ${cp.renamed.length} 个（可能是改了名的拷贝）：</p>${table({ cards: false, cols, rows: rows(cp.renamed) })}` : ""}`;
}

function results() {
  const r = S.res;
  if (!r) return empty("输入文件名的一部分，或扩展名。");
  if (r.ok === false) return empty(r.error);
  const re = S.q ? new RegExp(esc(S.q).replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "ig") : null;
  const hl = (s) => raw(re ? esc(s).replace(re, (m) => `<mark>${m}</mark>`) : esc(s));
  let list = r.rows || [];
  if (S.group) list = [...list].sort((a, b) => (a.host + a.dir).localeCompare(b.host + b.dir));
  const dirCount = {}; if (S.group) list.forEach((x) => { const k = x.host + "|" + x.dir; dirCount[k] = (dirCount[k] || 0) + 1; });
  let lastDir = null;
  const rows = list.map((x) => {
    const full = x.dir + (x.dir.includes("\\") ? "\\" : "/") + x.name, ck = `${x.host}|${full}|${x.size}`, k = x.host + "|" + x.dir;
    const head = S.group && k !== lastDir ? html`<tr class="sub"><td colspan="5">${hostChip(x.host)} <span class="path">${hl(x.dir)}</span> <span class="muted small">${dirCount[k]} 个</span> ${copyBtn(x.dir)}</td></tr>` : "";
    lastDir = k;
    const open = S.open === ck, cp = S.copies[ck];
    return html`${head}<tr><td><b>${hl(x.name)}</b>${S.group ? "" : html`<div class="path muted">${hl(x.dir)}</div>`}</td><td>${hostChip(x.host)}</td><td class="r">${bytes(x.size)}</td><td class="r">${ago(x.mtime)}</td>
      <td class="nowrap">${copyBtn(full)} <button type="button" class="link small" data-fs-copies="${ck}">${open ? "收起" : "其他副本"}</button></td></tr>
      ${open ? html`<tr class="sub"><td colspan="5">${!cp ? html`<span class="muted">查找中…</span>` : cp.ok === false ? cp.error : copiesTable(cp, x)}</td></tr>` : ""}`;
  });
  const sp = (r.specials || []).map((s) => [html`<b>${hl(s.path)}</b>`, hostChip(s.host), pill("idle", { dataset: "数据集", old: "旧目录", dup: "待删除" }[s.cat] || s.cat), bytes(s.size), `${(s.files || 0).toLocaleString()} 个文件`]);
  const shown = `显示${{ size: "最大", name: "按名称排序的前", mtime: "最近修改" }[S.sort] || ""} ${(r.rows || []).length} 个`;
  const howMany = r.more ? `命中太多，只在前 ${(r.cap || 0).toLocaleString()} 个里找${r.total != null ? `：其中 ${r.total.toLocaleString()} 个符合条件` : ""}，${shown}。关键词写长一点、选上机器或扩展名可以缩小范围。`
    : r.exact ? `共 ${r.total.toLocaleString()} 个文件匹配${r.total > r.rows.length ? `，${shown}` : ""}。`
    : r.partial ? (S.q.trim().length >= 3 ? `搜索超过 10 秒停下，列出已找到的 ${r.rows.length} 个。关键词写长一点、选上机器或扩展名会快很多。` : `扫描 4 秒后停下，列出已找到的 ${r.rows.length} 个（1–2 个字用不上全文索引；多输入一个字更快更全）。`)
    : `找到 ${r.rows.length >= 300 ? "至少 " : ""}${r.rows.length} 个（${S.q.trim() ? "1–2 个字用不上全文索引，不排序、只列前 300 个" : "只按扩展名时不排序；加上“≥10MB”可以排序计数"}）。`;
  return html`${sp.length ? table({ cards: false, cols: [{ th: "整体目录（内部文件不进索引）", wide: true }, { th: "机器" }, { th: "类别" }, { th: "大小", cls: "r" }, { th: "文件数", cls: "r" }], rows: sp }) : ""}
    <p class="muted small">${howMany}</p>
    ${rows.length ? html`<div class="tbl-wrap"><table class="t"><thead><tr><th>文件</th><th>机器</th><th class="r">大小</th><th class="r">修改</th><th></th></tr></thead><tbody>${rows}</tbody></table></div>` : ""}`;
}

function render() {
  const scans = S.res?.scans ? Object.entries(S.res.scans).map(([h, t]) => `${h} ${ago(t)}`).join(" · ") : "";
  const opt = (id, cur, pairs, label) => html`<select id="${id}" aria-label="${label}">${pairs.map(([v, t]) => html`<option value="${v}"${String(cur) === String(v) ? " selected" : ""}>${t}</option>`)}</select>`;
  return part("文件", { note: scans ? "索引更新于：" + scans : "", more: html`<p>只记路径、大小、时间，不读内容。</p><p>数据集按整个目录列，不列里面的文件。</p>` },
    html`<div class="filters"><input id="fs-q" class="big" type="search" placeholder="输入文件名的一部分，比如 golf、2026-09、报告" value="${S.q}" autocomplete="off" aria-label="文件名">
      ${opt("fs-host", S.host, [["", "全部机器"], ...HOSTS.map((h) => [h, h])], "机器")}</div>
    <div class="filters"><input id="fs-ext" type="text" placeholder="扩展名，如 .pptx" value="${S.ext}" aria-label="扩展名">
      ${opt("fs-min", S.min_mb, [[0, "大小不限"], [10, "≥ 10 MB"], [100, "≥ 100 MB"], [1024, "≥ 1 GB"]], "大小")}
      ${opt("fs-days", S.days, [[0, "时间不限"], [7, "7 天内改过"], [30, "30 天内改过"], [365, "一年内改过"]], "时间")}
      ${opt("fs-sort", S.sort, [["mtime", "最近修改在前"], ["size", "最大的在前"], ["name", "按名称"]], "排序")}
      <label class="small"><input type="checkbox" id="fs-group"${S.group ? " checked" : ""}> 按目录归组</label>
      ${S.busy ? html`<span class="muted">搜索中…</span>` : ""}</div>${results()}`);
}

function mount(root, c) {
  ctx = c;
  document.addEventListener("bridge:search", (e) => { S.q = String(e.detail?.q || ""); search(c); });   // 顶上的全站搜索
  root.addEventListener("input", (e) => {
    if (!c.active()) return;
    if (e.target.id === "fs-q") { S.q = e.target.value; later(c, 300); }
    else if (e.target.id === "fs-ext") { S.ext = e.target.value; later(c, 400); }
  });
  root.addEventListener("change", (e) => {
    if (!c.active()) return;
    const t = e.target, v = t.value;
    if (t.id === "fs-host") S.host = v; else if (t.id === "fs-min") S.min_mb = Number(v); else if (t.id === "fs-days") S.days = Number(v); else if (t.id === "fs-sort") S.sort = v;
    else if (t.id === "fs-group") { S.group = t.checked; return c.rerender(); } else return;
    search(c);
  });
  root.addEventListener("click", async (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-fs-copies]");
    if (!b) return;
    const ck = b.dataset.fsCopies;
    if (S.open === ck) { S.open = null; return c.rerender(); }
    S.open = ck; c.rerender();
    if (!S.copies[ck]) {
      const [, full, size] = ck.split("|");
      try { S.copies[ck] = await get(`/api/copies?name=${encodeURIComponent(full.split(/[\\/]/).pop())}&size=${size}`); } catch (err) { S.copies[ck] = { ok: false, error: err.message }; }
      c.rerender();
    }
  });
}

export default { id: "files", load, render, mount };
