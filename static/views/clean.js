// 「清理」页（新结构，总计划 M8；老的是 app.js 的 viewClean / loadClean / cleanPost）：查重结果按目录对归并 → 勾选进清理单 → 确认。
// 确认后也不会立刻动：等冻结备份全部完成，由协调者逐个全量校验 → 挪进各盘的 _dup_待删除 → 30 天后删，期间可撤销。
// GET /api/dups、GET /api/dups/pair?id=、GET /api/cleanup、POST /api/cleanup {add | remove | swap | confirm}。
// v10.1（11-12）：统计卡 → 标签页（目录对 / 清理单 / 各盘）；推荐的目录对带「推荐」，「全部按推荐」点两下加进清理单。
import { html, raw } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { T, ago } from "../core/text.js";
import { part, empty, table, action, tabsHtml } from "../core/ui.js";
import { bytes, hostChip, diskCls } from "../core/fmt.js";

const S = { dups: null, cleanup: null, busy: false, q: "", drive: "", kind: "", open: new Set(), rows: {}, tab: "pairs", recArm: false };
let ctx = null;

async function load(c, force) {
  if (S.busy || (S.dups && !force)) return;
  S.busy = true; c.rerender();
  try { [S.dups, S.cleanup] = await Promise.all([get("/api/dups"), get("/api/cleanup").then((j) => j.cleanup)]); }
  catch (e) { S.dups = { ok: false, error: "读取失败：" + e.message }; }
  S.busy = false; c.rerender();
}

async function save(c, body, msg) {
  try { const j = await post("/api/cleanup", body); S.cleanup = j.cleanup; if (msg) window.toast?.(msg); }
  catch (e) { window.toast?.("没保存成功：" + e.message); }
  c.rerender();
}

function diskFree(d, drive) {
  const separator = drive.indexOf(":");
  const host = separator === -1 ? drive : drive.slice(0, separator);
  const disks = d.env?.[host]?.disks || [];
  const volume = drive.slice(separator + 1);
  const letter = /^[a-z]:?$/i.test(volume) ? volume[0].toUpperCase() + ":" : "";
  const disk = separator === -1 ? (disks.length === 1 ? disks[0] : null)
    : disks.find(({ mount }) => mount === volume || (letter && mount.slice(0, 2).toUpperCase() === letter));
  return disk?.total > 0 ? { free: disk.free, pct: disk.used / disk.total * 100 } : null;
}

// 推荐（用户 11-12：要人定的都给推荐）：只推荐"恢复校验时拷的"和"下载包"这两类整体多余的拷贝；备份、快照、数据集、看不出的不推荐（备份就是用来多留一份的）。
// 推荐 = 加进清理单，执行前还要你确认、等冻结备份做完、逐个全量校验，只挪不删、30 天内能撤回。
const REC = { "恢复校验": "恢复校验时拷的一份，另一边是原件", "下载": "下载包，另一边有一模一样的" };
const ico = (id) => raw(`<svg class="ic" aria-hidden="true"><use href="#i-${id}"/></svg>`);

function render(ctx, d = {}) {
  const r = S.dups;
  if (!r) return empty(S.busy ? "正在读取查重结果…" : T.notLoaded);
  if (r.ok === false) return part("清理", "", empty(r.error));
  const items = S.cleanup?.items || {}, conf = S.cleanup?.confirmed;
  const picked = Object.entries(items).sort((a, b) => b[1].bytes - a[1].bytes), pickedBytes = picked.reduce((a, [, i]) => a + i.bytes, 0);
  const kinds = [...new Set(r.pairs.map((p) => p.kind).filter(Boolean))], q = S.q.trim().toLowerCase();
  const list = r.pairs.filter((p) => (!S.drive || p.drive === S.drive || p.keep_drive === S.drive) && (!S.kind || p.kind === S.kind) && (!q || (p.dir + " " + p.keep_dir).toLowerCase().includes(q)));
  const max = Math.max(1, ...list.map((p) => p.bytes));
  const recAll = r.pairs.filter((p) => REC[p.kind]), recTodo = list.filter((p) => REC[p.kind] && !items[p.id]);
  const drives = r.by_drive.map((x) => { const f = diskFree(d, x.drive);
    return [html`<button type="button" class="link" data-cl-drive="${x.drive}"><b>${x.drive}</b></button>`, bytes(x.dup_bytes), x.dup_files.toLocaleString(),
      f ? html`<span class="${diskCls(f.pct, d)}">剩 ${bytes(f.free)}（已用 ${f.pct.toFixed(0)}%）</span>` : "—"]; });
  const rows = list.slice(0, 300).map((p) => {
    const on = !!items[p.id], open = S.open.has(p.id), got = S.rows[p.id], why = REC[p.kind];
    return html`<tr class="${on ? "picked" : ""}"><td class="cb"><input type="checkbox" data-cl-pick="${p.id}"${on ? " checked" : ""} aria-label="加入清理单"></td>
      <td class="cl-dir">${p.kind ? html`<span class="chip">${p.kind}</span> ` : ""}${hostChip(p.host)} <span class="path" title="${p.dir}">${p.dir}</span>${p.n_roots > 1 ? html` <span class="chip">${p.n_roots} 个目录</span>` : ""}
        ${p.kind === "快照" ? html`<div class="small warn">定时快照：别按文件挪，旧的整个挪走。</div>` : ""}</td>
      <td class="cl-dir">${hostChip(p.keep_host)} <span class="path muted" title="${p.keep_dir}">${p.keep_dir}</span></td>
      <td class="r">${bytes(p.bytes)}<div class="bar"><i style="width:${(p.bytes / max * 100).toFixed(1)}%"></i></div><div class="small muted">${p.files.toLocaleString()} 个文件</div></td>
      <td class="cl-act">${why ? html`<span class="rec-tag2" title="${why}">推荐</span>` : ""}<button type="button" class="btn sm quiet" data-cl-pair="${p.id}">${open ? "收起" : "看文件"}</button></td></tr>
      ${open ? html`<tr class="sub"><td></td><td colspan="4">${got ? html`${table({ cards: false, cols: [{ th: "多余的副本", wide: true }, { th: "与之相同的保留份", wide: true }, { th: "大小", cls: "r" }],
        rows: got.slice(0, 200).map(([dp, kp, sz]) => [html`<span class="path">${dp}</span>`, html`<span class="path muted">${kp}</span>`, bytes(sz)]) })}
        ${got.length > 200 ? html`<p class="muted small">只显示最大的 200 个，共 ${got.length} 个。</p>` : ""}` : html`<span class="muted">读取中…</span>`}</td></tr>` : ""}`;
  });
  const pickedRows = picked.map(([id, i]) => [html`${hostChip(i.swap ? i.keep_host : i.host)} <span class="path" title="${i.swap ? i.keep_dir : i.dir}">${i.swap ? i.keep_dir : i.dir}</span>`, bytes(i.bytes),
    html`<label class="small cl-swap" title="反过来：保留左边这份，挪走另一边（快满的盘用）"><input type="checkbox" data-cl-swap="${id}"${i.swap ? " checked" : ""}> 反过来</label>`, action({ label: "移出", kind: "quiet", data: { "cl-unpick": id } })]);
  const seg = [["", "全部"], ...kinds.map((k) => [k, k])].map(([k, t]) => html`<button type="button" data-cl-kind="${k}" aria-pressed="${String(S.kind === k)}">${t}</button>`);
  const tile = (icon, num, label, tone = "gray") => html`<div class="ov-tile ${tone}"><span class="ov-tile-ic">${ico(icon)}</span><b>${num}</b><span>${label}</span></div>`;
  const recBtn = recTodo.length ? html`<button type="button" class="btn sm primary" data-cl-rec="1" title="把列表里推荐的（恢复校验、下载包）加进清理单；执行前还要你确认">${ico("sparkle")}${S.recArm ? `确认：${recTodo.length} 对加进清理单` : `全部按推荐（${recTodo.length}）`}</button>` : "";
  const listPane = picked.length ? html`${table({ cards: false, cols: [{ th: "要挪走的副本", wide: true }, { th: "大小", cls: "r" }, { th: "方向" }, { th: "", act: true }], rows: pickedRows })}
      <div class="filters">${conf ? action({ label: "撤销确认", data: { "cl-confirm": "0" } }) : action({ label: `确认这份清理单（${picked.length} 对，${bytes(pickedBytes)}）`, kind: "primary", data: { "cl-confirm": "1" } })}</div>
      ${conf ? html`<p class="ok"><b>已确认</b>（${ago(conf.at)}，${bytes(conf.bytes)}）。备份做完后才执行，挪走的 30 天内能撤回。</p>`
        : html`<p class="muted small">确认后也要等备份做完才执行，30 天内能撤回。</p>`}`
    : empty("还没有勾选。先在「目录对」里点「全部按推荐」，或者自己勾。");
  return html`<div class="ov-tiles">${tile("clean", bytes(r.total), "多余副本合计")}${tile("files", r.n_pairs.toLocaleString(), "对目录")}
      ${tile("sparkle", recAll.length, `推荐清理 · ${bytes(recAll.reduce((a, p) => a + p.bytes, 0))}`, recAll.length ? "blue" : "gray")}${tile("todo", picked.length ? bytes(pickedBytes) : "—", `清理单（${picked.length} 对）`, picked.length ? "orange" : "gray")}</div>
    ${raw(tabsHtml([
      ["pairs", "目录对", list.length, false, String(html`<div class="filters"><input id="cl-q" type="search" placeholder="搜目录" value="${S.q}" aria-label="搜目录">
        <select id="cl-drive" aria-label="哪块盘"><option value="">全部盘</option>${r.by_drive.map((x) => html`<option${S.drive === x.drive ? " selected" : ""}>${x.drive}</option>`)}</select>
        <span class="seg">${seg}</span><span class="muted small">${list.length} 对 · ${bytes(list.reduce((a, p) => a + p.bytes, 0))}${list.length > 300 ? "（显示前 300）" : ""} · ${ago(r.generated)}查的</span>${recBtn}</div>
      <div class="tbl-wrap cl-table"><table class="t"><thead><tr><th><span class="sr">勾选</span></th><th>多余的副本在</th><th>与之相同的保留份在</th><th class="r">大小</th><th></th></tr></thead>
        <tbody>${rows.length ? rows : raw('<tr><td colspan="5" class="muted">没有匹配的。</td></tr>')}</tbody></table></div>
      <p class="muted small">左右两边的文件一样，执行前还会逐个核对。</p>`)],
      ["list", "清理单", picked.length || "", false, String(listPane)],
      ["drives", "各盘", r.by_drive.length, false, String(html`<p class="muted small">点盘名只看这个盘。</p>
        ${table({ cards: false, cols: [{ th: "机器/盘" }, { th: "多余副本", cls: "r" }, { th: "文件数", cls: "r" }, { th: "盘的剩余", cls: "r" }], rows: drives })}`)],
    ], S.tab, "cl", "清理"))}`;
}

function mount(root, c) {
  ctx = c;
  root.addEventListener("click", async (e) => {
    if (!c.active()) return;
    const t = e.target.closest("[data-cl-pick],[data-cl-unpick],[data-cl-swap],[data-cl-pair],[data-cl-confirm],[data-cl-drive],[data-cl-kind],[data-cl-tab],[data-cl-rec]");
    if (!t) return;
    const d = t.dataset;
    if (d.clTab) { S.tab = d.clTab; return c.rerender(); }
    if (d.clRec) {   // 全部按推荐：点两下；只是加进清理单
      if (!S.recArm) { S.recArm = true; c.rerender(); setTimeout(() => { if (S.recArm) { S.recArm = false; c.rerender(); } }, 6000); return; }
      S.recArm = false;
      const items = S.cleanup?.items || {}, q = S.q.trim().toLowerCase();
      const ids = (S.dups?.pairs || []).filter((p) => REC[p.kind] && !items[p.id] && (!S.drive || p.drive === S.drive || p.keep_drive === S.drive) && (!S.kind || p.kind === S.kind)
        && (!q || (p.dir + " " + p.keep_dir).toLowerCase().includes(q))).map((p) => p.id);
      return save(c, { add: ids }, `按推荐加进清理单 ${ids.length} 对（还没确认）`);
    }
    if (d.clPick) return save(c, t.checked ? { add: [d.clPick] } : { remove: [d.clPick] });
    if (d.clUnpick) return save(c, { remove: [d.clUnpick] });
    if (d.clSwap) return save(c, { swap: { [d.clSwap]: t.checked } });
    if (d.clConfirm) return save(c, { confirm: d.clConfirm === "1" }, d.clConfirm === "1" ? "清理单已确认，备份完成后执行" : "已撤销确认");
    if (d.clDrive) { S.drive = S.drive === d.clDrive ? "" : d.clDrive; S.tab = "pairs"; return c.rerender(); }
    if ("clKind" in d) { S.kind = d.clKind; return c.rerender(); }
    const id = d.clPair;
    if (S.open.has(id)) { S.open.delete(id); return c.rerender(); }
    S.open.add(id); c.rerender();
    if (!S.rows[id]) { try { const j = await get("/api/dups/pair?id=" + encodeURIComponent(id)); S.rows[id] = j.ok ? j.rows : []; } catch { S.rows[id] = []; } c.rerender(); }
  });
  root.addEventListener("input", (e) => { if (c.active() && e.target.id === "cl-q") { S.q = e.target.value; c.rerender(); } });
  root.addEventListener("change", (e) => { if (c.active() && e.target.id === "cl-drive") { S.drive = e.target.value; c.rerender(); } });
}

export default { id: "clean", load, render, mount };
