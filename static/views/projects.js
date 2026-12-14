// 「项目」页（总计划 M8 从老 app.js 的 viewProjects / decideBar / saveDecisions 搬过来）：同一个项目在各台的副本归为一组；标状态、优先级、备注（写回 agent-kit 的 inventory/project_decisions.json）。
// 数据：/api/status 的 projects_live、private（外壳给 render 的第二个参数）；GET /api/decisions 自己取，改了经 bridge:decisions 事件告诉 app.js（页眉、今天页的「还没定状态」跟着变）；
// /api/whoami 只用来猜"我在"哪台（VS Code 链接：本机用 vscode://file，别的机器走 Remote-SSH）。「在 ubuntu 跑…」的对话框是实时页（views/live.js）的 runDialog。页眉那行数字由 head(d) 给。
// v10.1（11-12）：统计卡（点了筛选）→ 一行一个项目，没定状态的右边直接「推荐…」+「采纳」，顶上「全部按推荐」→ 点一行才展开副本、下一步、改状态。
// 公司舰桥（11-16，成员模式 + config members_git_root）：数据带 projects_from: "git"，每个项目一个 git 仓（副本带 gitmeta：分支数、大小、仓在不在），
// 不是哪台机器上的副本——不出机器筛选、「我在」、VS Code、「在 ubuntu 跑…」。没有 gitmeta 的（个人舰桥）照旧。
import { html, raw } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { ago } from "../core/text.js";
import { part, pill, empty, headNum } from "../core/ui.js";
import { HOSTS, bytes, copyBtn, commitText } from "../core/fmt.js";
import { projectGroups, STATUS, suggest } from "../core/projects.js";

const S = { decisions: null, commit: null, err: "", busy: false, me: null, q: "", host: "", only: "all", pfilter: "", bulkArm: false, bulk: [], groups: new Map(), open: new Set() };
const drafts = new Map();  // 每个项目保留自己的草稿，直到对应的写入成功。切页和刷新列表也不丢。
let writes = Promise.resolve();
const ico = (id) => raw(`<svg class="ic" aria-hidden="true"><use href="#i-${id}"/></svg>`);
try { S.me = localStorage.getItem("bridge.me") || null; } catch (e) { /* 没有就等 whoami */ }
const decisionOf = (g) => S.decisions?.projects?.[g.key] || {};
const isIssue = (g) => g.dirty || g.ahead || g.broken || g.empty;

async function load(c, force) {
  if (S.busy || (S.decisions && !force)) return;
  const before = S.decisions;
  S.busy = true;
  const [dc, who] = await Promise.all([get("/api/decisions").catch((e) => ({ ok: false, error: e.message })), S.me ? null : get("/api/whoami").catch(() => null)]);
  S.busy = false;
  if (S.decisions === before) {
    if (dc?.ok) { S.decisions = dc.decisions || {}; S.commit = dc.commit; S.err = ""; } else S.err = dc?.error || "读不到";
  }
  if (!S.me && who?.host) S.me = who.host;
  c.rerender();
}

// 写入返回整张项目表，按提交顺序处理，避免旧快照盖掉另一行刚写好的备注。
function save(c, items, quiet) {
  writes = writes.then(() => write(c, items, quiet));
  return writes;
}

async function write(c, items, quiet) {
  try {
    const j = await post("/api/decisions", { items });
    S.decisions = j.decisions || {}; S.commit = j.commit;
    document.dispatchEvent(new CustomEvent("bridge:decisions", { detail: { decisions: S.decisions, commit: S.commit } }));
    if (!quiet) {
      c.rerender();
      window.toast?.(document.body.dataset.profile === "vessel" ? `已保存 ${items.length} 项` : `已保存 ${items.length} 项，15 秒后提交到 agent-kit`);
    }
    return true;
  } catch (e) { window.toast?.("没保存成功：" + e.message); return false; }
}

function noteFeedback(draft) {
  if (!draft) return "";
  if (draft.failed) return "保存失败，草稿仍在本页";
  return draft.saving ? "保存中…" : "待保存";
}

// 只改这一行的反馈，保存另一项时不打断正在使用的输入法。
function updateNote(key) {
  const input = document.getElementById("pj-n-" + encodeURIComponent(key));
  if (!input) return;
  const draft = drafts.get(key);
  const bar = input.closest(".decide");
  bar.querySelector("[role=status]").textContent = noteFeedback(draft) || "已保存";
  bar.querySelector("[data-pj-retry]").hidden = !draft?.failed;
}

async function saveNote(c, key) {
  const draft = drafts.get(key);
  if (!draft || draft.saving) return;
  clearTimeout(draft.timer);
  draft.saving = true;
  draft.failed = false;
  updateNote(key);
  const ok = await save(c, [draft.item], true);
  if (drafts.get(key) !== draft) return;  // 发送后又输入过，只能由新草稿自己的结果清除它。
  if (ok) drafts.delete(key);
  else { draft.failed = true; draft.saving = false; }
  updateNote(key);
}

function vscodeUrl(host, path) {
  const p = path.replace(/\\/g, "/"), abs = p.startsWith("/") ? p : "/" + p;
  return host === S.me ? "vscode://file" + abs : `vscode://vscode-remote/ssh-remote+${host}${abs}`;
}

function decideBar(g) {   // 状态（再点一下 = 去掉）、优先级、备注（推荐在行上）
  const dec = decisionOf(g), draft = drafts.get(g.key), id = encodeURIComponent(g.key);
  const btns = Object.entries(STATUS).map(([k, [t]]) => html`<button type="button" id="pj-st-${id}-${k}" data-pj-st="${k}" aria-pressed="${String(dec.status === k)}">${t}</button>`);
  return html`<div class="decide" data-pj-key="${g.key}" data-pj-name="${g.name}"><span class="seg small">${btns}</span>
    <select id="pj-prio-${id}" data-pj-prio aria-label="优先级"><option value="">优先级</option>${["P1", "P2", "P3"].map((p) => html`<option${dec.priority === p ? " selected" : ""}>${p}</option>`)}</select>
    <input id="pj-n-${id}" data-pj-note type="text" placeholder="备注（比如：等论文投完再归档）" value="${draft?.item.note ?? dec.note ?? ""}" aria-label="${g.name} 的备注" aria-describedby="pj-feedback-${id}">
    <span class="small" role="status" id="pj-feedback-${id}">${noteFeedback(draft)}</span>
    <button type="button" class="btn sm" data-pj-retry="${g.key}"${draft?.failed ? "" : raw(" hidden")}>重试保存</button></div>`;
}

function gitRow(c) {   // 公司 git 的仓：只有元数据（默认分支、分支数、最近一次提交、大小）
  const m = c.gitmeta, flags = m.missing ? [pill("crit", "git 仓不在")] : !c.head ? [pill("warn", "还没有提交")] : [];
  const meta = m.missing ? "公司 git 上没有这个仓" : [c.branch ? `默认分支 ${c.branch}` : "", `${m.branches} 个分支`, c.head ? `最近一次提交 ${c.head.slice(0, 7)} · ${ago(c.head_time)}` : "", bytes(m.size)].filter(Boolean).join(" · ");
  return html`<div class="copy"><span class="host-chip">${c.host}</span>
    <div class="copy-main"><div class="path">${c.path} ${copyBtn(c.path)}</div><div class="small muted">${meta}</div><div class="flags">${flags}</div></div></div>`;
}

function copyRow(g, c) {
  if (c.gitmeta) return gitRow(c);
  const flags = [];
  if (c.broken) flags.push(pill("crit", "空 .git"));
  else if (!c.head) flags.push(pill("warn", "没有提交"));
  if (c.dirty) flags.push(pill("warn", `未提交 ${c.dirty}`));
  if (c.ahead) flags.push(pill("warn", `未推送 ${c.ahead}`));
  if (c.stash) flags.push(html`<span class="chip">stash ${c.stash}</span>`);
  if (c.worktrees) flags.push(html`<span class="chip">worktree ${c.worktrees}</span>`);
  if (c.server_repo) flags.push(html`<span class="chip ok">正本 ${c.server_repo}</span>`);
  const same = g.newest && c.head && c.head === g.newest.head && c !== g.newest ? html`<span class="chip">与最新一致</span>` : "";
  const who = [c.agent, c.machine].filter(Boolean).join(" @ ");
  return html`<div class="copy"><span class="host-chip ${c === g.newest && g.copies.length > 1 ? "canon" : ""}">${c.host}</span>
    <div class="copy-main"><div class="path">${c.path} ${copyBtn(c.path)} <a class="link copybtn" href="${vscodeUrl(c.host, c.path)}" title="${S.me === c.host ? "在本机的 VS Code 打开" : `用 VS Code 通过 ssh 打开 ${c.host} 上的这个目录`}">VS Code</a></div>
    <div class="small muted">${c.branch ? c.branch + " · " : ""}${c.head ? c.head.slice(0, 7) + " · " + ago(c.head_time) : ""}${who ? " · " + who : ""}${c.subject ? " · " + c.subject : ""}</div>
    <div class="flags">${flags}${same}</div></div></div>`;
}

function card(g) {   // 一行一个项目；点开（面板一直画着、收着时 hidden）看副本、下一步、改状态
  const copies = g.copies.map((c) => copyRow(g, c));
  const next = g.handoff?.next?.length ? html`<div class="next"><span class="muted small">下一步（HANDOFF，${ago(g.handoff.updated)}更新）</span><ol>${g.handoff.next.map((n) => html`<li>${n}</li>`)}</ol></div>` : "";
  const dec = decisionOf(g), open = S.open.has(g.key), [sg, why] = suggest(g), git = g.copies.every((c) => c.gitmeta);
  const tag = dec.status ? pill(STATUS[dec.status]?.[1] || "idle", STATUS[dec.status]?.[0] || dec.status) : html`<span class="chip miss">未定状态</span>`;
  const run = html`<button type="button" class="link" data-pj-run="${g.key}" title="在 ubuntu 的显卡上排队跑">在 ubuntu 跑…</button>`;
  const hot = g.latest && Date.now() / 1000 - g.latest < 86400;
  const hosts = [...new Set(g.copies.map((c) => c.host))].map((h) => html`<span class="host-chip">${h}</span>`);
  const flags = [g.broken ? pill("crit", "空 .git") : "", g.dirty ? pill("warn", "有未提交") : "", g.ahead ? pill("warn", "有未推送") : ""];
  const rec = !dec.status ? html`<span class="pj-act"><span class="pj-rec" title="${why}">推荐「${STATUS[sg][0]}」：${why}</span>
    <button type="button" class="btn sm primary" data-pj-st="${sg}">采纳</button></span>` : "";
  return html`<div class="pj-row${open ? " open" : ""}" data-pj-key="${g.key}" data-pj-name="${g.name}" data-node="${hot ? "run" : ""}" data-node-id="p:${g.key}" data-pulse="${g.latest ? g.latest * 1000 : ""}">
    <button type="button" id="pj-open-${encodeURIComponent(g.key)}" class="pj-main" data-pj-open="${g.key}" aria-expanded="${String(open)}"><span class="pj-name">${g.name}</span>${tag}${dec.priority ? html`<span class="chip">${dec.priority}</span>` : ""}
      <span class="pj-hosts">${hosts}</span>${flags}<span class="pj-when">${ago(g.latest)}</span>${ico("chevron")}</button>${rec}
    <div class="pj-body"${open ? "" : raw(" hidden")}>${decideBar(g)}${copies}${next}<div class="small muted">${git ? "公司 git 上的仓：只看分支、提交时刻、大小，不读代码" : html`${g.copies.length} 处副本 · ${run}`}</div></div></div>`;
}

function render(c, d) {
  d = d || {};
  const all = projectGroups(d);
  for (const g of all) g.copies.sort((a, b) => (b.head_time || 0) - (a.head_time || 0));   // 最新的那份在前：建议按它的 PROJECT.yaml（和老页面一样）
  S.groups = new Map(all.map((g) => [g.key, g]));
  const collected = Object.entries(d.projects_live || {}).map(([h, p]) => `${h} ${ago(p.collected_at)}`).join(" · ");
  const co = d.projects_from === "git";   // 公司舰桥：项目 = 成员表登记的，数据 = 公司 git 仓的元数据
  const note = co ? { note: "一个项目一行，点开看它在公司 git 上的仓。", more: html`<p>项目是管理员在成员页登记的，只列你被授权的。</p>
    <p>每个项目只看它的 git 仓：默认分支、分支数、最近一次提交、大小，不读代码。</p><p>取于：${collected}</p>` }
    : { note: "一个项目一行，点开看各台的副本。", more: html`<p>每 10 分钟看一次各台的 git，只看提交，不读代码。</p>
    <p>标的状态会存进 agent-kit，各台的 agent 都看得到。</p><p>采集于：${collected}</p>` };
  if (!S.decisions) return part("项目", note, empty(S.err ? `各项目的状态没读到（${S.err}），点右上角的刷新再试` : "正在读取各项目的状态…"));
  const counts = { all: all.length, multi: 0, issue: 0, todo: 0 };
  all.forEach((g) => { if (g.copies.length > 1) counts.multi++; if (isIssue(g)) counts.issue++; if (!decisionOf(g).status) counts.todo++; });
  const q = S.q.toLowerCase();
  const groups = all.filter((g) => {
    if (S.only === "multi" && g.copies.length < 2) return false;
    if (S.only === "issue" && !isIssue(g)) return false;
    if (S.only === "todo" && decisionOf(g).status) return false;
    if (S.pfilter && decisionOf(g).status !== S.pfilter) return false;
    if (S.host && !g.copies.some((x) => x.host === S.host)) return false;
    if (q && !(g.name + " " + g.copies.map((x) => x.path).join(" ")).toLowerCase().includes(q)) return false;
    return true;
  }).sort((a, b) => b.latest - a.latest);
  S.bulk = groups.filter((g) => !decisionOf(g).status);
  const bulk = S.bulk.length ? html`<button type="button" class="btn sm primary" id="pj-bulk" data-pj-bulk="1">${ico("sparkle")}${S.bulkArm ? `确认：${S.bulk.length} 项按推荐标注` : `全部按推荐（${S.bulk.length}）`}</button>` : "";
  const tile = (k, icon, tone, n, label) => html`<button type="button" class="ov-tile ${tone}" id="pj-only-${k}" data-pj-only="${k}" aria-pressed="${String(S.only === k)}"><span class="ov-tile-ic">${ico(icon)}</span><b>${n}</b><span>${label}</span></button>`;
  return html`<div class="ov-tiles">${tile("all", "projects", "gray", counts.all, "全部项目")}${tile("todo", "decide", counts.todo ? "orange" : "gray", counts.todo, "未定状态")}`
    + html`${tile("issue", "alert", counts.issue ? "orange" : "gray", counts.issue, "有问题")}${tile("multi", "files", "gray", counts.multi, "多处副本")}</div>`
    + part("项目", note, html`<div class="filters"><input id="pj-q" type="search" placeholder="搜项目名或路径" value="${S.q}" aria-label="搜项目名或路径">
     ${co ? "" : html`<select id="pj-host" aria-label="哪台机器"><option value="">全部机器</option>${HOSTS.map((h) => html`<option${S.host === h ? " selected" : ""}>${h}</option>`)}</select>`}
     <select id="pj-st" aria-label="按状态筛选"><option value="">全部状态</option>${Object.entries(STATUS).map(([k, [t]]) => html`<option value="${k}"${S.pfilter === k ? " selected" : ""}>${t}</option>`)}</select>
     ${co ? "" : html`<label class="small muted" title="VS Code 链接用：本机直接开，别的机器走 Remote-SSH">我在 <select id="pj-me" aria-label="我现在用的是哪台">${HOSTS.map((h) => html`<option${S.me === h ? " selected" : ""}>${h}</option>`)}</select></label>`}
     <span class="muted small">${groups.length} 项${groups.length > 400 ? "（显示前 400）" : ""} · ${commitText(S.commit)}</span>${bulk}</div>
    ${d.private?.present ? html`<div class="small muted">还有私有仓，现在的身份看不到${d.private.alerts ? "（里面有告警）" : ""}。</div>` : ""}
    <div class="pj-list">${groups.length ? groups.slice(0, 400).map(card) : empty("没有匹配的项目。")}</div>`);
}

function mount(root, c) {
  root.addEventListener("bridge:decisions", (e) => { S.decisions = e.detail.decisions || {}; S.commit = e.detail.commit; S.err = ""; });   // app.js 每分钟取一次，或者这页自己刚存的
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const b = e.target.closest?.("[data-pj-st],[data-pj-only],[data-pj-bulk],[data-pj-run],[data-pj-open],[data-pj-retry]"); if (!b) return;
    const d = b.dataset;
    if (d.pjRetry) { b.closest(".decide").querySelector("[data-pj-note]").focus(); return saveNote(c, d.pjRetry); }
    if (d.pjOpen) { S.open.has(d.pjOpen) ? S.open.delete(d.pjOpen) : S.open.add(d.pjOpen); return c.rerender(); }
    if (d.pjSt) {
      const bar = b.closest("[data-pj-key]"), key = bar.dataset.pjKey;
      return save(c, [{ key, name: bar.dataset.pjName, status: S.decisions?.projects?.[key]?.status === d.pjSt ? "" : d.pjSt }]);
    }
    if (d.pjOnly) { S.only = d.pjOnly; S.bulkArm = false; return c.rerender(); }
    if (d.pjBulk) {
      if (!S.bulkArm) { S.bulkArm = true; return c.rerender(); }
      S.bulkArm = false;
      return save(c, S.bulk.map((g) => ({ key: g.key, name: g.name, status: suggest(g)[0] })));
    }
    const g = S.groups.get(d.pjRun), lv = window.BridgeShell?.views?.live;   // 对话框在实时页的模块里
    if (g && lv) lv.runDialog({ key: g.key, name: g.name, server: g.server, copies: g.copies.map((x) => ({ host: x.host, path: x.path, head_time: x.head_time })) });
  });
  root.addEventListener("change", (e) => {
    if (!c.active()) return;
    const t = e.target;
    if (t.id === "pj-host") { S.host = t.value; c.rerender(); }
    else if (t.id === "pj-st") { S.pfilter = t.value; S.bulkArm = false; c.rerender(); }
    else if (t.id === "pj-me") { S.me = t.value; try { localStorage.setItem("bridge.me", S.me); } catch (err) { /* 只是记住 */ } c.rerender(); }
    else if (t.matches?.("[data-pj-prio]")) { const bar = t.closest(".decide"); return save(c, [{ key: bar.dataset.pjKey, name: bar.dataset.pjName, priority: t.value }]); }
  });
  root.addEventListener("input", (e) => {
    if (!c.active()) return;
    const t = e.target;
    if (t.id === "pj-q") { S.q = t.value; S.bulkArm = false; c.rerender(); return; }
    if (!t.matches?.("[data-pj-note]")) return;
    const bar = t.closest(".decide"), item = { key: bar.dataset.pjKey, name: bar.dataset.pjName, note: t.value };
    clearTimeout(drafts.get(item.key)?.timer);
    drafts.set(item.key, { item, timer: setTimeout(() => saveNote(c, item.key), 900) });
    updateNote(item.key);
  });
  root.addEventListener("focusout", (e) => {
    if (!e.target.matches?.("[data-pj-note]")) return;
    const key = e.target.closest(".decide").dataset.pjKey;
    if (!drafts.get(key)?.failed) void saveNote(c, key);
  });
}

function head(d) {   // 页眉：项目几个、有未提交的几个、还没定状态的几个
  const g = projectGroups(d), dec = S.decisions?.projects || {};
  return [html`项目${headNum(g.length)}个`, html`有未提交${headNum(g.filter((x) => x.dirty).length)}个`, html`还没定状态${headNum(g.filter((x) => !dec[x.key]?.status).length)}个`];
}

export default { id: "projects", load, render, mount, head };
