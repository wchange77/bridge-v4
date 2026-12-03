// 「待定」页（新结构，总计划 M8；老的是 static/curate.js）：数据集去留、无 git 目录两张勾选表（curate.py：/api/curate/datasets、/api/curate/bare）。
// 勾选 = 同意这一处按右边选的处理（默认是推荐）；选择 POST /api/curate 存进 agent-kit、15 秒后自动提交推送。「确认这批」只记一份快照，不执行任何操作。
// v10.1（11-12）：「建议」统一叫「推荐」，「全部按推荐」是主按钮；每行的理由只露一行（悬停看全文）。
import { html, raw } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { T, ago } from "../core/text.js";
import { part, pill, empty } from "../core/ui.js";
import { HOSTS, bytes, copyBtn, hostChip, commitText } from "../core/fmt.js";

const KIND = {
  datasets: { title: "数据集去留", api: "/api/curate/datasets", field: "category", archive: "归档到 ubuntu",
    cats: { "公开可重下": ["公开可重下", "run", "名字是知名公开数据集或 GitHub 下载包，需要时重新下载"], "自采必须留": ["自采必须留", "ok", "像自己采的，或来源不明：不能重下"],
      "重复": ["重复", "warn", "别处有一份同名、大小差 ≤1%、文件数相同的，留那一份"], "不是数据集": ["不是数据集", "idle", "名字像，其实是代码、配置、测试目录（太小或在代码树里）"] },
    redo: (r) => !!r.public,   // 一处都不剩也能重新下载
    note: "每个数据集整体定留不留。",
    more: raw(`<p>带 <span class="mono">≥</span> 的大小是下限。</p><p>重复的留一份，先留 ubuntu 数据盘上的。</p>`) },
  bare: { title: "无 git 目录", api: "/api/curate/bare", field: "class", archive: "归档",
    cats: { unknown: ["看不出", "warn", "名字太泛，看不出是什么"], "vendor-sdk": ["第三方/SDK", "idle", "按处理单元合并：一个库一行，带见过的版本"], project: ["超过 2 GB 的项目", "ok", "git-adopt 自动收 git 的上限是 2 GB，这些留给人定"] },
    redo: (r) => r.class === "vendor-sdk",
    note: "还要人看的无 git 目录。",
    more: raw("<p>看不出归属的、第三方库、超过 2 GB 的自有项目。</p><p>同名、大小差不到 1% 的算副本，推荐只留一处。</p>") },
};
const ORDER = Object.keys(KIND), LIMIT = 300;
const S = Object.fromEntries(ORDER.map((k) => [k, { res: null, busy: false, f: { host: "", cat: "", rec: "", q: "", only: "" }, all: false, more: false, arm: "", saving: false, timer: 0 }]));
let ctx = null;

const gb = (v) => bytes(Number(v) * 1073741824);
const sizeText = (r) => (r.size_gb === "" || r.size_gb == null ? "—" : r.size_kind === "min" ? "≥ " + gb(r.size_gb) : Number(r.size_gb) < 0.001 ? "< 1 MB" : gb(r.size_gb));
const where = (r) => (/^[A-Za-z]:/.test(r.path) ? `${r.host}:${r.path[0].toUpperCase()}` : r.host);   // Windows 带盘符
const segs = (p) => p.split(/[\\/]/).filter(Boolean);
const TAGS = [(p) => (segs(p).length > 2 ? segs(p)[1] + "…" : "盘根"), (p) => (segs(p).length > 2 ? "…" + segs(p).at(-2) : "盘根"), (p) => "…" + p.slice(-28)];
export function copyLabel(m, members) {   // 同一台同一个盘上有几处时，用最先能区分它们的那段路径
  const peers = members.filter((o) => where(o) === where(m));
  if (peers.length < 2) return where(m);
  const tag = TAGS.find((f) => new Set(peers.map((o) => f(o.path))).size === peers.length) || TAGS[2];
  return `${where(m)} ${tag(m.path)}`;
}
const totText = (t) => (!t || !t.n ? "—" : t.gb || t.gb_min ? (t.gb_min ? "≥ " : "") + gb((t.gb || 0) + (t.gb_min || 0)) : "大小未知");

export function model(kind) {   // 每一处选了什么、所在那组按现在的选择还剩哪几处、筛选后的列表
  const K = KIND[kind], s = S[kind], r = s.res, items = r.decisions?.items || {}, rows = r.rows || [], removes = r.removes || [];
  const groups = new Map();
  for (const x of rows) { const g = x.group || x.key; if (!groups.has(g)) groups.set(g, []); groups.get(g).push(x); }
  const st = new Map(rows.map((x) => { const it = items[x.key], members = groups.get(x.group || x.key), left = members.filter((m) => !removes.includes(items[m.key]?.choice));
    return [x.key, { it, choice: it?.choice || x.recommend, members, left, risk: left.length ? "" : K.redo(x) ? "redo" : "lost" }]; }));
  const f = s.f, q = f.q.trim().toLowerCase();
  const list = rows.filter((x) => {
    const y = st.get(x.key);
    if ((f.host && x.host !== f.host) || (f.cat && x[K.field] !== f.cat) || (f.rec && x.recommend !== f.rec)) return false;
    if (q && !(x.path + " " + x.reason + " " + (x.versions || "")).toLowerCase().includes(q)) return false;
    if ((f.only === "todo" && y.it) || (f.only === "done" && !y.it) || (f.only === "risk" && !y.risk) || (f.only === "changed" && !(y.it && y.it.choice !== x.recommend))) return false;
    return !(!f.only && !f.cat && x.nested_in);   // 套在别的数据集里面的默认不列（随外层处理）
  });
  if (f.only === "risk") list.sort((a, b) => (st.get(a.key).risk === "lost" ? 0 : 1) - (st.get(b.key).risk === "lost" ? 0 : 1));   // 不能重下的排前面
  return { K, s, r, items, rows, removes, groups, st, list, shown: s.more ? list : list.slice(0, LIMIT) };
}

async function fetchKind(kind, force) {
  const qs = new URLSearchParams();
  if (S[kind].all) qs.set("all", "1");
  if (force) qs.set("force", "1");
  try { return await get(KIND[kind].api + (qs.toString() ? "?" + qs : "")); } catch (e) { return { ok: false, error: "读取失败：" + e.message }; }
}
async function load(c, force) {
  await Promise.all(ORDER.map(async (k) => {
    const s = S[k]; if (s.busy || (s.res && !force)) return;
    s.busy = true; c.rerender();
    s.res = await fetchKind(k, force);
    s.busy = false; c.rerender();
  }));
}
async function save(c, kind, body, msg) {
  const s = S[kind]; s.saving = true; s.arm = "";
  try {
    const j = await post("/api/curate", { kind, ...body });
    if (s.res) { s.res.decisions = j.decisions; s.res.commit = j.commit; }
    if (msg) window.toast?.(msg);
    clearTimeout(s.timer);
    s.timer = setTimeout(async () => { const j2 = await fetchKind(kind, false); if (j2.ok !== false) { S[kind].res = j2; c.rerender(); } }, 17000);   // 推送以后刷新"已推送"，不清空页面
  } catch (e) { window.toast?.("没保存成功：" + e.message); }
  s.saving = false; c.rerender();
}

function rowHtml(kind, x, y, items, choices) {
  const K = KIND[kind], [label, cls] = K.cats[x[K.field]] || [x[K.field], "idle"];
  const flag = y.it && y.it.recommend && y.it.recommend !== x.recommend ? html`<div class="small warn">勾的时候推荐“${y.it.recommend}”，现在推荐“${x.recommend}”</div>`
    : y.it && y.it.choice !== x.recommend ? html`<div class="small muted">没按推荐</div>` : "";
  let left = "";
  if (y.risk) left = html`<span class="pill ${y.risk === "lost" ? "crit" : "warn"}">${y.risk === "lost" ? "一处都不剩" : "一处都不剩（可重下）"}</span>`;
  else if (y.members.length > 1 || y.it) {
    left = html`<div class="chips">${y.left.map((m) => { const arch = items[m.key]?.choice === K.archive, at = copyLabel(m, y.members);
      return html`<span class="chip${m.key === x.key ? " self" : ""}" title="${m.host + " " + m.path}">${arch ? (kind === "datasets" ? "ubuntu（归档后）" : `${at}（归档）`) : at}</span>`; })}</div>
      ${y.members.length > 1 ? html`<div class="small muted">同一份共 ${y.members.length} 处</div>` : ""}`;
  }
  return html`<tr class="${y.it ? "picked" : ""}${y.risk ? " risk-" + y.risk : ""}" data-cz-key="${x.key}" data-cz-kind="${kind}">
    <td class="cb"><input type="checkbox" data-cz-pick="1"${y.it ? " checked" : ""} aria-label="同意这一处的处理"></td>
    <td class="dir">${hostChip(x.host)} <span class="path">${x.path}</span>${copyBtn(x.path)}<div class="small muted cu-why" title="${x.reason}">${x.reason}</div>
      ${x.keep_copy ? html`<div class="small">留：<span class="path">${x.keep_copy}</span></div>` : ""}${/[、×]/.test(x.versions || "") ? html`<div class="small muted">见过的版本：${x.versions}</div>` : ""}
      ${x.dirs > 1 ? html`<div class="small muted">合并了 ${x.dirs} 个目录</div>` : ""}${x.nested_in ? html`<div class="small muted">在 ${x.nested_in} 里面</div>` : ""}</td>
    <td class="cat">${pill(cls, label)}</td>
    <td class="r size">${sizeText(x)}${x.files ? html`<div class="small muted">${Number(x.files).toLocaleString()} 个文件</div>` : ""}</td>
    <td class="choice"><select data-cz-choice="1" aria-label="处理"${S[kind].saving ? " disabled" : ""}>${choices.map((c) => html`<option value="${c}"${y.choice === c ? " selected" : ""}>${c}${c === x.recommend ? "（推荐）" : ""}</option>`)}</select>${flag}</td>
    <td class="left">${left}</td></tr>`;
}

function section(kind) {
  const K = KIND[kind], s = S[kind];
  if (!s.res) return part(K.title, K.note, empty(s.busy ? "正在计算（读清单和 ubuntu 上的文件索引）…" : T.notLoaded));
  if (s.res.ok === false) {
    const n = Object.keys(s.res.decisions?.items || {}).length;
    return part(K.title, K.note, html`<div class="empty">${s.res.error}${n ? html`<br>已保存的选择（${n} 处）都还在，算得出来以后照常显示。` : ""}</div>`);
  }
  const { r, items, rows, removes, groups, st, list, shown } = model(kind), f = s.f, byKey = new Map(rows.map((x) => [x.key, x])), t = r.totals || {};
  const tiles = Object.entries(K.cats).map(([c, [label, cls, hint]]) => { const x = t[c] || { n: 0 };
    return html`<button type="button" class="cu-tile ${cls}" data-cz-cat="${kind}|${c}" aria-pressed="${String(f.cat === c)}" title="${hint}"><span class="lbl">${label}</span><b>${x.n}</b>
      <span class="small muted">${c === "不是数据集" && r.hidden ? `${r.hidden} 个没列出，点开列出` : `${totText(x)}${x.unknown ? ` · ${x.unknown} 个大小未知` : ""}`}</span></button>`; });
  const picked = Object.keys(items).filter((k) => byKey.has(k)), stale = Object.keys(items).length - picked.length, byChoice = {};
  for (const k of picked) { const c = (byChoice[items[k].choice] ||= { n: 0, gb: 0 }); c.n++; c.gb += Number(byKey.get(k).size_gb) || 0; }
  const gone = [...groups.values()].filter((g) => g.every((x) => removes.includes(items[x.key]?.choice)));
  const lost = gone.filter((g) => !K.redo(g[0])).length, redo = gone.length - lost, freed = removes.reduce((a, c) => a + (byChoice[c]?.gb || 0), 0);
  const summary = picked.length ? Object.entries(byChoice).map(([c, v]) => `${c} ${v.n} 处${v.gb ? `（${gb(v.gb)}）` : ""}`).join("，") : "还没有勾选";
  const conf = r.decisions?.confirmed, confItems = conf?.items || {};
  const changed = conf ? [...new Set([...Object.keys(confItems), ...Object.keys(items)])].filter((k) => confItems[k] !== items[k]?.choice).length : 0;
  const seg = (v, txt) => html`<button type="button" data-cz-only="${kind}|${v}" aria-pressed="${String(f.only === v)}">${txt}</button>`;
  const nRisk = rows.filter((x) => st.get(x.key).risk).length, todo = shown.filter((x) => !st.get(x.key).it), done = shown.filter((x) => st.get(x.key).it);
  return part(K.title, { more: K.more, note: html`${K.note}${(r.notes || []).map((n) => html`<br><span class="warn">注意：${n}</span>`)}${r.computed?.at ? html`<br><span class="small">${ago(r.computed.at)}算的</span>` : ""}` },
    html`<div class="cu-tiles">${tiles}</div>
    <div class="cu-confirm"><div><b>已勾 ${picked.length} 处</b><span class="muted small">：${summary}${stale ? `；${stale} 处已不在清单里` : ""}</span></div>
      ${gone.length ? html`<div class="cu-risk ${lost ? "crit" : "warn"}">${lost ? html`<b>${lost} 组会一处不剩、也下不回来</b>` : ""}${lost && redo ? "；" : ""}${redo ? `${redo} 组删了只能重新下载` : ""}。
        <button type="button" class="link small" data-cz-only="${kind}|risk">只看这些</button></div>` : ""}
      <div class="filters">${picked.length && !(conf && !changed) ? html`<button type="button" class="btn ${lost ? "danger" : "primary"}" data-cz-confirm="${kind}"${s.saving ? " disabled" : ""}>${s.arm === "confirm" ? `再点一次确认（${lost} 组会一处不剩）` : `确认这批（${picked.length} 处${freed ? `，可腾出 ${gb(freed)}` : ""}）`}</button>` : ""}
        ${conf ? html`<span class="${changed ? "warn" : "ok"} small"><b>已确认</b> ${ago(conf.at)} · ${conf.by || ""} · ${conf.n} 处${changed ? `；之后又改了 ${changed} 处，要重新确认` : ""}</span>
          <button type="button" class="link small" data-cz-unconfirm="${kind}">撤销确认</button>` : html`<span class="muted small">还没有确认</span>`}
        <span class="muted small">${commitText(r.commit)}</span></div></div>
    <div class="filters"><input type="search" id="cz-q-${kind}" placeholder="搜路径、理由" value="${f.q}" data-cz-q="${kind}" aria-label="搜路径、理由">
      <select data-cz-host="${kind}" aria-label="机器"><option value="">全部机器</option>${HOSTS.map((h) => html`<option${f.host === h ? " selected" : ""}>${h}</option>`)}</select>
      <select data-cz-rec="${kind}" aria-label="推荐"><option value="">全部推荐</option>${(r.choices || []).map((c) => html`<option${f.rec === c ? " selected" : ""}>${c}</option>`)}</select>
      <span class="seg">${seg("", "全部")}${seg("todo", "没勾")}${seg("done", `已勾 ${picked.length}`)}${seg("changed", "没按推荐")}${seg("risk", `有风险 ${nRisk}`)}</span></div>
    <div class="filters">
      ${todo.length ? html`<button type="button" class="btn sm primary" data-cz-bulk="${kind}"${s.saving ? " disabled" : ""} title="列表里还没勾的，都按推荐的处理勾上（只是记下选择，不动文件）">${raw('<svg class="ic" aria-hidden="true"><use href="#i-sparkle"/></svg>')}${s.arm === "bulk" ? `确认：${todo.length} 处按推荐勾上` : `全部按推荐（${todo.length}）`}</button>` : ""}
      ${done.length ? html`<button type="button" class="link small" data-cz-clear="${kind}">${s.arm === "clear" ? `确认：取消列表里的 ${done.length} 个勾` : `取消列表里的 ${done.length} 个勾…`}</button>` : ""}
      <span class="muted small">${list.length} 处${list.length > shown.length ? `，显示前 ${shown.length}` : ""}</span>
      ${kind === "datasets" ? html`<label class="small cu-check"><input type="checkbox" data-cz-allbox="${kind}"${s.all ? " checked" : ""}> 也列出“不是数据集”的${r.hidden ? ` ${r.hidden} 个` : ""}</label>` : ""}</div>
    <div class="tbl-wrap cu-table"><table class="t"><thead><tr><th><span class="sr">勾选</span></th><th>目录</th><th>类别</th><th class="r">大小</th><th>处理</th><th>处理后还剩</th></tr></thead>
      <tbody>${shown.length ? shown.map((x) => rowHtml(kind, x, st.get(x.key), items, r.choices || [])) : raw('<tr><td colspan="6" class="muted">没有匹配的。</td></tr>')}</tbody></table></div>
    ${list.length > LIMIT ? html`<button type="button" class="link small" data-cz-more="${kind}">${s.more ? `只显示前 ${LIMIT}` : `显示全部 ${list.length} 处`}</button>` : ""}`);
}

function render() {
  const scans = S.datasets.res?.scans || S.bare.res?.scans, idx = scans ? Object.entries(scans).map(([h, t]) => `${h} ${ago(t)}`).join(" · ") : "", missing = scans ? HOSTS.filter((h) => !scans[h]) : [];
  return html`<p class="muted small cu-lead">勾上就是同意右边的处理。确认也只是记下来，不动文件。${idx ? html`<span title="${`文件索引：${idx}`}">文件索引 ${missing.length ? `缺 ${missing.join("、")}` : "四台都有"}。</span>` : ""}</p>
    <details class="small cu-lead"><summary>之后怎么处理</summary>确认后由协调者照着做。删除也是先挪进 <span class="mono">_dup_待删除</span>，30 天内能撤回。</details>${ORDER.map(section)}`;
}

function mount(root, c) {
  ctx = c;
  const rowOf = (el) => { const tr = el.closest("tr[data-cz-key]"); if (!tr) return null;
    const kind = tr.dataset.czKind, x = (S[kind].res?.rows || []).find((y) => y.key === tr.dataset.czKey); return x ? { kind, x, tr } : null; };
  const showAll = (kind) => { const s = S[kind]; if (!s.all) { s.all = true; s.res = null; load(c); } };
  root.addEventListener("change", (e) => {
    if (!c.active()) return;
    const el = e.target, d = el.dataset || {};
    if ("czPick" in d) { const o = rowOf(el); if (o) save(c, o.kind, el.checked ? { set: [{ key: o.x.key, choice: o.tr.querySelector("[data-cz-choice]")?.value || o.x.recommend }] } : { unset: [o.x.key] }); }
    else if ("czChoice" in d) { const o = rowOf(el); if (o) save(c, o.kind, { set: [{ key: o.x.key, choice: el.value }] }, `已选：${el.value}`); }   // 改了处理就算勾上
    else if (d.czHost) { S[d.czHost].f.host = el.value; c.rerender(); }
    else if (d.czRec) { S[d.czRec].f.rec = el.value; c.rerender(); }
    else if (d.czAllbox) { const s = S[d.czAllbox]; s.all = el.checked; s.res = null; load(c); }
  });
  root.addEventListener("input", (e) => { const d = e.target.dataset || {}; if (c.active() && d.czQ) { S[d.czQ].f.q = e.target.value; c.rerender(); } });
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-cz-cat],[data-cz-only],[data-cz-bulk],[data-cz-clear],[data-cz-confirm],[data-cz-unconfirm],[data-cz-more]");
    if (!b) return;
    const d = b.dataset;
    if (d.czCat) { const [k, cat] = d.czCat.split("|"), s = S[k]; s.f.cat = s.f.cat === cat ? "" : cat; s.arm = ""; if (s.f.cat === "不是数据集" && s.res?.hidden) showAll(k); else c.rerender(); }
    else if (d.czOnly !== undefined) { const [k, v] = d.czOnly.split("|"); S[k].f.only = v; S[k].arm = ""; c.rerender(); }
    else if (d.czMore) { S[d.czMore].more = !S[d.czMore].more; c.rerender(); }
    else if (d.czBulk || d.czClear) {   // 只对列表里显示出来的那些（超过 300 处时先点"显示全部"）
      const kind = d.czBulk || d.czClear, s = S[kind], mode = d.czBulk ? "bulk" : "clear";
      if (s.arm !== mode) { s.arm = mode; return c.rerender(); }
      const { shown, items } = model(kind);
      if (mode === "bulk") save(c, kind, { set: shown.filter((x) => !items[x.key]).map((x) => ({ key: x.key, choice: x.recommend })) }, "已按推荐勾上");
      else save(c, kind, { unset: shown.filter((x) => items[x.key]).map((x) => x.key) }, "已取消勾选");
    } else if (d.czConfirm) {
      const kind = d.czConfirm, s = S[kind];
      if (b.classList.contains("danger") && s.arm !== "confirm") { s.arm = "confirm"; return c.rerender(); }   // 有"一处都不剩"的：点两次
      save(c, kind, { confirm: true }, "已确认这批：只记下来，执行由协调者做");
    } else if (d.czUnconfirm) save(c, d.czUnconfirm, { confirm: false }, "已撤销确认");
  });
}

export default { id: "curate", load, render, mount };
