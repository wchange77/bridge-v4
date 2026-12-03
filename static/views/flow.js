// 「流程」页（新结构，总计划 M8；老的是 app.js 的 viewFlow / loadFlow / flowLocal……）：做项目怎么做（agent-kit docs/WORKFLOW.md）；本机项目一键开工 / 收工 / 取到本机 / 新建 / 清理 / 移走；谁在做什么。
// 「这台电脑」使用页面同源的 kit-agentd 接口 /api/local/*。
// 数据：GET /api/workflow、/api/work、/api/agentd（各台和正本对的结果、能移走的）、/api/local/flow（只有本机舰桥有）；/api/status 的 projects_live、git（外壳给 render 的第二个参数）。
import { html, raw } from "../core/dom.js";
import { get } from "../core/api.js";
import { ago } from "../core/text.js";
import { part, pill, empty, tabsHtml } from "../core/ui.js";
import { bytes, md } from "../core/fmt.js";
import { repoNames } from "../core/projects.js";

const OK = /^(一致|已拉取|已推送|已合并并推送)/;
const INFO = /^(没连正本|当前分支不跟正本)/;
const S = { doc: null, work: null, local: undefined, agentd: null, busy: "", msg: {}, form: null, newName: "", getName: "", timer: 0, tab: "work" };
const tbl = (head, rows) => html`<div class="tbl-wrap"><table class="t"><thead><tr>${raw(head)}</tr></thead><tbody>${rows}</tbody></table></div>`;
const mono = (xs) => xs.map((x, i) => html`${i ? "、" : ""}<span class="mono">${x}</span>`);

export function syncPill(sy) {
  if (!sy) return pill("idle", "还没和正本对过");
  return pill(OK.test(sy.state) ? (sy.state.includes("未提交") ? "warn" : "ok") : INFO.test(sy.state) ? "idle" : "crit", sy.state);
}
async function localAct(body) {   // 本机代理的动作（开工、收工……）；只有从本机舰桥打开时才走得通。ok:false 也要拿到回的东西（need、problems），所以不走 core/api 的 post
  try {
    const r = await fetch("/api/local/action", { method: "POST", headers: { "Content-Type": "application/json", "X-Bridge": "1" }, body: JSON.stringify({ agent: "bridge", ...body }) });
    return await r.json();
  } catch (e) { return { ok: false, error: "本机代理没有响应：" + e.message }; }
}

async function load(c, force) {
  const [doc, work, local, ag] = await Promise.all([
    S.doc?.ok && !force ? S.doc : get("/api/workflow").catch((e) => ({ ok: false, error: e.message })),
    get("/api/work").catch(() => null),
    fetch("/api/local/flow").then((r) => (r.ok ? r.json() : null)).catch(() => null),
    get("/api/agentd").catch(() => null),
  ]);
  Object.assign(S, { doc, work, local: local?.ok ? local : null, agentd: ag?.ok ? ag.agentd || {} : S.agentd });
  if (!S.form) c.rerender();   // 正填着收工 / 清理 / 移走的表：不重画，免得冲掉输入
  clearTimeout(S.timer);
  if (c.active()) S.timer = setTimeout(() => { if (c.active()) load(c); }, 30_000);
}

function result(a, r) {   // 动作的结果写成一行（放在那份工作副本下面）
  if (!r.ok && r.error) return { ok: false, html: html`${r.error}` };
  const sy = r.sync ? html`正本：${syncPill(r.sync)}${r.sync.hint ? html` <span class="muted">${r.sync.hint}</span>` : ""}${r.sync.conflicts?.length ? html` 冲突的文件：${mono(r.sync.conflicts)}` : ""}` : "";
  const next = r.handoff?.next?.length ? html`<div>交接记录里的下一步：${r.handoff.next.map((x, i) => `${i ? "　" : ""}${i + 1}. ${x}`)}</div>` : "";
  const warn = (r.warn || []).map((w) => html`<div class="warn">${w}</div>`);
  if (a === "start") return { ok: r.ok, html: html`开工（分支 <span class="mono">${r.branch}</span>）。${sy}${warn}${next}` };
  if (a === "finish") {   // released：在中枢注销"在做"的结果（FB-0005）
    const rel = r.released === false ? ` 中枢上没有这份工作副本的"在做"登记（开工时用的路径或 agent 名字和这次的 ${r.agent || ""} 不一样？）。`
      : "released" in r && r.released === null && r.ok ? ` 中枢连不上，"在做"还没注销：本机服务连上后会自动补上。` : "";
    return { ok: r.ok, html: html`${r.commit ? html`提交 <span class="mono">${r.commit}</span>。` : "没有要提交的改动。"}${sy}${rel}${warn}` };   // warn：日志这次没新行之类的提醒（kit-agentd act_finish）
  }
  if (a === "snapshot") return { ok: r.ok, html: html`<pre class="doc">${(r.out || "").trim()}</pre>` };
  if (a === "connect") return { ok: r.ok, html: r.already ? html`已经连着正本 ${r.already}` : html`连上中枢正本 <b>${r.project}</b>（远程名 ${r.remote}）。${sy}` };
  if (a === "init") return { ok: r.ok, html: html`${r.added?.length ? `补齐了：${r.added.join("、")}（已提交）` : "标准文件都在"}` };
  return { ok: r.ok !== false, html: html`${r.error || "好了"}` };
}

function form(fm) {   // 收工 / 清理 / 移走：在那份工作副本下面展开一行
  const wrap = (inner) => html`<tr class="sub"><td colspan="4">${inner}</td></tr>`;
  const cancel = html`<button type="button" class="link small" data-fw-act="cancel">取消</button>`;
  if (fm.kind === "finish") {
    const s = fm.sec || {};
    const ta = (k, label, rows) => html`<label class="small muted" for="fw-${k}">${label}</label><textarea id="fw-${k}" data-fw-ff="${k}" rows="${rows}">${s[k] || ""}</textarea>`;
    const probs = (fm.problems || []).map((p) => html`<li>${p.hint}：${(p.files || []).slice(0, 6).map((x, i) => html`${i ? "、" : ""}<span class="mono">${x.file}</span>${x.bytes ? " " + bytes(x.bytes) : ""}${x.count ? `（${x.count} 个）` : ""}`)}</li>`);
    return wrap(html`<form class="taskform" id="fw-form" autocomplete="off">
      <div class="filters"><input id="fw-msg" data-fw-ff="msg" type="text" maxlength="200" placeholder="这次做了什么（一句话，写进提交说明）" value="${fm.msg || ""}" aria-label="这次做了什么"></div>
      ${fm.loading ? html`<div class="muted small">正在读交接记录…</div>` : html`${ta("state", "当前状态：做到哪了，有什么没提交、没推送", 4)}${ta("next", "下一步：最具体的下一个动作（换一台、换个 agent 读完就能接着做）", 4)}${ta("decide", "待你决定：要用户定的事，每件带选项和推荐（没有就写「无」）", 2)}${ta("blockers", "卡点（没有就写「无」）", 2)}`}
      <label class="small"><input type="checkbox" data-fw-ff="noHandoff"${fm.noHandoff ? " checked" : ""}> 这次不写交接（来不及的时候用）</label>
      ${fm.err ? html`<div class="crit small">${fm.err}</div>` : ""}
      ${probs.length ? html`<div class="crit small">要提交的东西里有不该进 git 的：<ul class="md">${probs}</ul></div>` : ""}
      <div class="filters"><button type="submit" class="btn primary"${fm.busy || fm.loading ? " disabled" : ""}>${fm.busy ? "正在收工…" : probs.length ? "把它们加进 .gitignore，再收工" : "收工：提交并推到中枢"}</button>
        ${cancel}</div></form>`);
  }
  if (fm.kind === "clean") {
    const dirs = fm.dirs || [];
    const pickBytes = dirs.filter((x, i) => fm.pick.has(i)).reduce((a, x) => a + x.bytes, 0);
    const rows = dirs.map((x, i) => html`<label class="small fw-pick"><input type="checkbox" data-fw-pick="${i}"${fm.pick.has(i) ? " checked" : ""}>
        <span class="num">${bytes(x.bytes)}</span><span class="mono brk">${x.path}</span><span class="muted">${x.kind || ""}${x.safe ? " · 稳妥" : ""}</span></label>`);
    return wrap(html`<div class="taskform">${fm.loading ? html`<div class="muted small">kondo 正在找能清的目录…</div>` : rows.length
      ? html`<div class="small muted">能重建的目录：依赖、构建产物、缓存。默认勾上"稳妥"的（依赖和缓存）；构建产物、虚拟环境删了要重新构建 / 安装。里面有 git 跟踪的文件就不删。</div>${rows}`
      : html`<div class="empty small">没有能清的目录</div>`}
      <div class="filters">${rows.length ? html`<button type="button" class="btn danger" data-fw-act="clean-do"${fm.busy || !fm.pick.size ? " disabled" : ""}>${fm.busy ? "正在删…" : `删掉选中的 ${fm.pick.size} 个（${bytes(pickBytes)}）`}</button>` : ""}
        ${cancel}</div></div>`);
  }
  const k = fm.check || {};
  const body = fm.loading ? html`<div class="muted small">正在核对：每个分支、tag、stash 是不是都在中枢正本里，git 不管的文件有哪些…</div>`
    : !k.ok ? html`<div class="crit small">现在还不能移走：${(k.reasons || [k.error]).join("；")}</div>`
    : html`<div class="small">所有提交都在中枢正本 <b>${k.hub}</b> 里。git 不管、又重建不了的 ${k.keep_files || 0} 个文件（${bytes(k.keep_bytes || 0)}）先存到中枢${(k.keep || []).length ? html`：${mono(k.keep.slice(0, 8).map((x) => x.path))}` : ""}；
        能重建的 ${bytes(k.rebuild_bytes || 0)} 不带走${(k.rebuild || []).length ? html`：${mono(k.rebuild.slice(0, 8))}` : ""}。</div>
      <div class="small">移走 = 从这台删掉这份工作副本。要用时点「取到本机」，附带的文件一起回来。</div>`;
  return wrap(html`<div class="taskform">${body}<div class="filters">${k.ok && !fm.loading ? html`<button type="button" class="btn danger" data-fw-act="offload-do"${fm.busy ? " disabled" : ""}>${fm.busy ? "正在移走…" : "确认移走（删掉这台上的这份）"}</button>` : ""}
    ${cancel}</div></div>`);
}

function repoRow(r) {
  const p = r.path, o = r.offload, busy = S.busy === p;
  const chips = [syncPill(r.sync)];
  if (r.dirty) chips.push(pill("warn", `${r.dirty} 处未提交`));
  if (r.ahead) chips.push(pill("warn", `领先 ${r.ahead}`));
  if (r.behind) chips.push(pill("warn", `落后 ${r.behind}`));
  chips.push(r.handoff ? html`<span class="chip">交接 ${ago(r.handoff.updated)}</span>` : pill("idle", "没有交接记录"));
  if (o?.ok) chips.push(pill("ok", `可以移走 · ${o.idle_days} 天没动 · ${bytes(o.size)}`));
  if (r.cleanable > 1e8) chips.push(html`<span class="chip">能清 ${bytes(r.cleanable)}</span>`);
  if (r.snapshot && !r.snapshot.ok) chips.push(pill("crit", "夜里的快照失败"));
  const btn = (a, t) => html`<button type="button" class="link small" data-fw-act="${a}" data-fw-path="${p}"${busy || S.form ? " disabled" : ""}>${t}</button>`;
  const acts = r.hub ? [btn("start", "开工"), btn("finish", "收工"), btn("snapshot", "快照"), btn("clean", "清理"), btn("offload-check", "移走…")]
    : [btn("connect", "连上正本"), btn("clean", "清理")];
  if (!r.handoff) acts.push(btn("init", "补齐标准文件"));
  const m = S.msg[p];
  return html`<tr${busy ? html` data-node="run" data-node-id="fw:${p}" data-pulse="1"` : ""}><td><b>${r.name}</b>${r.hub && r.hub !== r.name ? html` <span class="muted small">正本 ${r.hub}</span>` : ""}
      <div class="mono small muted fw-path">${p}</div>${r.handoff?.next?.length ? html`<div class="small">下一步：${r.handoff.next[0]}</div>` : ""}</td>
    <td class="mono small">${r.branch || ""}</td><td><div class="chips">${chips}</div></td><td><div class="acts-row">${busy ? html`<span class="muted small">正在做…</span>` : acts}</div></td></tr>
    ${m ? html`<tr class="sub"><td colspan="4" class="small ${m.ok ? "" : "crit"}">${m.html}</td></tr>` : ""}${S.form?.path === p ? form(S.form) : ""}`;
}

function localPart(L, d) {
  const have = new Set((L.repos || []).map((r) => (r.hub || r.name || "").toLowerCase()));
  const missing = repoNames(d).filter((n) => !have.has(n.toLowerCase())).sort((a, b) => a.localeCompare(b, "zh"));
  const dis = S.busy || S.form ? " disabled" : "";
  const bar = html`<div class="filters">
      <input id="fw-new" type="text" maxlength="80" placeholder="新项目的名字（字母、数字、汉字、- _ .）" value="${S.newName}" aria-label="新项目的名字">
      <button type="button" class="btn primary" data-fw-act="new"${dis}>新建项目</button></div>
    <div class="filters"><select id="fw-get" aria-label="中枢上有、这台没有的项目"><option value="">中枢上有、这台没有的 ${missing.length} 个…</option>${missing.map((n) => html`<option${S.getName === n ? " selected" : ""}>${n}</option>`)}</select>
      <button type="button" class="btn" data-fw-act="get"${dis}>取到本机</button>
      <button type="button" class="btn quiet" data-fw-act="sync"${dis}>现在和正本对一次</button>
      <button type="button" class="btn quiet" data-fw-act="offload-scan"${dis}>现在找能移走的</button></div>
    ${S.msg[""] ? html`<div class="small ${S.msg[""].ok ? "" : "crit"}">${S.msg[""].html}</div>` : ""}`;
  const rows = (L.repos || []).slice().sort((a, b) => (b.head_time || 0) - (a.head_time || 0)).map(repoRow);
  const note = { note: "这台的项目：开工、收工、取到本机、新建都在这里。", more: html`<p>项目根 <span class="mono">${L.root}</span></p>
    <p>和正本对：${L.sync_at ? ago(L.sync_at) : "还没跑"}（每 30 分钟）。夜里的快照：${L.nightly?.at ? ago(L.nightly.at) : "还没跑"}。</p>
    <p>能移走的：${L.offload_at ? ago(L.offload_at) + "查的" : "还没查"}（${L.offload_idle_days ?? "?"} 天没动的${L.offload_auto ? "，自动移走已打开" : ""}）。</p>` };
  return part(`这台电脑 · ${L.host}`, note, html`${bar}${rows.length ? tbl("<th>项目</th><th>分支</th><th>状态</th><th>操作</th>", rows)
    : html`<div class="empty"><b class="empty-t">这台还没有项目</b><p>从上面「取到本机」拿一个中枢上的，或者新建一个。</p><label class="btn" for="fw-new">新建项目</label></div>`}${L.tcc_blocked ? html`<p class="muted small">macOS：本机服务没有"完全磁盘访问"，桌面、文稿、下载里的项目这里看不到（中枢那边照常有）。</p>` : ""}`);
}

function workPart() {
  const w = S.work;
  const note = { note: "谁在哪台做哪个项目。", more: html`<p>开工时登记、收工时注销：用 <span class="mono">kit start</span> / <span class="mono">kit finish</span>，或者这一页的按钮。</p>
    <p>同一个项目已经有人在做，后开工的会收到提醒。改不同的文件没关系，收工时自动合并；要大改就开分支。</p><p>同一台上两个 agent 用 <span class="mono">--worktree</span> 各开一份。</p>` };
  if (!w) return part("谁在做什么", note, empty("正在读取…"));
  const who = (a) => (a === "bridge" ? "你（舰桥）" : a === "kit" ? "你（终端）" : a);
  const rows = (w.claims || []).map((c) => html`<tr><td><b>${c.project}</b>${c.task ? html`<div class="small muted">任务 ${c.task}</div>` : ""}<div class="mono small muted brk">${c.path}</div></td>
    <td><span class="host">${c.host}</span></td><td>${who(c.agent)}</td><td class="mono small">${c.branch}</td>
    <td class="small">${ago(c.since)}开工${c.stale ? html` ${pill("warn", "12 小时没动静，可能忘了收工")}` : ""}</td></tr>`);
  return part("谁在做什么", note, rows.length ? tbl("<th>项目</th><th>机器</th><th>谁</th><th>分支</th><th>开工</th>", rows) : empty("现在没有人登记在做。"));
}

function adoptionPart(d) {   // 旧项目接进流程了没有：连没连中枢正本、有没有交接记录（新项目建出来就都有）
  const P = d.projects_live || {};
  const list = (xs) => (xs.length ? html`<details class="small"><summary>${xs.length} 份</summary><div class="mono brk">${xs.map((r, i) => html`${i ? raw("<br>") : ""}${r.path}`)}</div></details>` : html`<span class="ok small">都有</span>`);
  const rows = Object.entries(P).map(([h, p]) => {
    const rs = (p.repos || []).filter((r) => !r.broken);
    return html`<tr><td><span class="host">${h}</span></td><td class="r num">${rs.length}</td><td>${list(rs.filter((r) => "hub" in r && !r.hub))}</td><td>${list(rs.filter((r) => !r.handoff))}</td></tr>`;
  });
  return part("旧项目接进流程了没有", { note: "还没连上正本、缺标准文件的旧项目。", more: html`<p>新项目建出来就接好了。</p>
      <p>旧项目到那台的本机舰桥点「连上正本」「补齐标准文件」就好。</p>` },
    rows.length ? tbl("<th>机器</th><th class='r'>工作副本</th><th>还没连中枢正本</th><th>缺交接记录（标准文件）</th>", rows) : empty("正在读取各台的项目…"));
}

function syncPart() {
  const title = "和正本对不上的";
  if (!S.agentd) return part(title, "", empty("正在读取各台和正本对的结果…"));
  const bad = [], info = Object.create(null);
  for (const [h, a] of Object.entries(S.agentd)) for (const [p, v] of Object.entries(a?.sync?.repos || {})) {
    if (INFO.test(v.state)) (info[h] ||= []).push(p);
    else if (!OK.test(v.state)) bad.push([h, p, v]);
  }
  const rows = bad.map(([h, p, v]) => html`<tr><td><span class="host">${h}</span></td><td class="mono small brk">${p}</td><td>${syncPill(v)}</td><td class="small">${v.hint || v.error || ""}</td></tr>`);
  const unl = Object.entries(info).map(([h, ps]) => `${h} ${ps.length} 份`).join("、");
  return part(title, { note: "自动同步处理不了的工作副本。", more: html`<p>各台每 30 分钟和正本对一次，能自动的都自动了。</p>
      <p>到那台点「开工」或「收工」一般就好。</p>${unl ? html`<p>还没连正本的：${unl}。</p>` : ""}` },
    rows.length ? tbl("<th>机器</th><th>工作副本</th><th>状态</th><th>怎么办</th>", rows) : empty("都对得上。"));
}

function offloadPart(d) {
  const AG = S.agentd || {};
  const machines = d.machines || [];
  const hub = machines.find((m) => m.self)?.name;
  const hosts = new Set([...machines.map((m) => m.name), ...Object.keys(AG)]);
  let idle = 30;
  const cards = [...hosts].filter((h) => h !== hub).map((h) => {
    const o = AG[h]?.offload;
    const head = html`<span><i class="hdot" data-h="${h}"></i> ${h}</span>`;
    if (!o?.at) return html`<article class="card"><h3>${head}</h3><div class="muted small">${S.agentd ? "还没查过：每天夜里查一次；在那台的本机舰桥点「现在找能移走的」马上查。" : "正在读取…"}</div></article>`;
    idle = o.idle_days || idle;
    const ok = (o.candidates || []).filter((x) => x.ok), no = (o.candidates || []).filter((x) => !x.ok);
    const total = ok.reduce((a, x) => a + (x.size || 0), 0);
    const rows = ok.map((x) => html`<tr><td class="mono small brk">${x.path}</td><td class="small">${x.idle_days} 天</td><td class="r num">${bytes(x.size)}</td><td class="small">${x.keep_files ? `${x.keep_files} 个（${bytes(x.keep_bytes)}）` : "无"}</td></tr>`);
    const why = no.map((x) => html`<li><span class="mono">${x.path}</span>：${(x.reasons || []).join("；")}</li>`);
    return html`<article class="card"><h3>${head} ${pill(ok.length ? "ok" : "idle", ok.length ? `${ok.length} 份 · ${bytes(total)}` : "没有")}</h3>
      <div class="muted small">${ago(o.at)}查的</div>
      ${rows.length ? tbl("<th>工作副本</th><th>没动</th><th class='r'>大小</th><th>附带文件</th>", rows) : ""}
      ${why.length ? html`<details class="small"><summary>${no.length} 份很久没动、但还不能移走</summary><ul class="md">${why}</ul></details>` : ""}</article>`;
  });
  return part("可以移走的工作副本", { note: `${idle} 天没动、可以从那台删掉的副本。`, more: html`<p>正本都在中枢，要用时「取到本机」就回来了。</p>
      <p>.env、输出这类会先存到中枢，取回时放回。</p>` },
    cards.length ? html`<div class="grid2">${cards}</div>` : empty("暂无可查看的主机。"));
}

function docParts() {   // agent-kit docs/WORKFLOW.md：一个 ## 一块
  const p = S.doc;
  if (!p) return [empty("正在读取流程…")];
  if (p.ok === false) return [part("流程", "", empty(p.error))];
  const secs = []; let cur = null;
  for (const l of (p.md || "").split("\n")) {
    if (/^# /.test(l)) continue;
    if (/^## /.test(l)) { cur = { h: l.slice(3), lines: [] }; secs.push(cur); continue; }
    if (!cur) { cur = { h: "做项目的流程", lines: [] }; secs.push(cur); }
    cur.lines.push(l);
  }
  return secs.map((s) => part(s.h.replace(/^\d+\.\s*/, ""), "", md(s.lines, {})));
}

function render(c, d) {
  d = d || {};
  const L = S.local;
  const here = L === undefined ? part("这台电脑", "", empty("正在看这一页是不是从本机舰桥打开的…"))
    : !L ? part("这台电脑", { note: "请通过已配置的本机代理打开「流程」。", more: html`<p>从本机舰桥进入后，这里会显示这台的项目和按钮。</p>
        <p>也可以在那台的终端里用 <span class="mono">kit start</span>、<span class="mono">kit finish "说明"</span>、<span class="mono">kit get 项目</span>、<span class="mono">kit new 名字</span>。</p>` }, "")
    : localPart(L, d);
  return html`${here}${raw(tabsHtml([   // v10.1：下面几块进标签页；流程说明单独一个标签
    ["work", "谁在做", "", false, String(workPart())],
    ["sync", "和正本对不上", "", false, String(syncPart())],
    ["off", "可以移走", "", false, String(offloadPart(d))],
    ["adopt", "旧项目", "", false, String(adoptionPart(d))],
    ["doc", "怎么做", "", false, docParts().map(String).join("")],
  ], S.tab, "fw", "流程"))}`;
}

async function finish(c) {   // 收工表单提交：要清理（不该进 git 的）或要写交接时留在表单里
  const fm = S.form; if (!fm || fm.busy) return;
  fm.busy = true; fm.err = ""; c.rerender();
  const body = { action: "finish", path: fm.path, message: fm.msg || "", no_handoff: !!fm.noHandoff };
  if (fm.edited && !fm.noHandoff) body.handoff = fm.sec;
  if (fm.problems) body.ignore = fm.problems.flatMap((p) => p.ignore || []);
  const r = await localAct(body);
  fm.busy = false;
  if (r.need === "clean") { fm.problems = r.problems; c.rerender(); return; }
  if (r.need === "handoff" || (!r.ok && r.error && !r.sync)) { fm.err = r.need === "handoff" ? "交接记录还没改：在上面几栏里写这次的情况（这次的决定记进 docs/log.tsv），或者勾选「这次不写交接」。" : r.error; c.rerender(); return; }
  S.form = null; S.msg[fm.path] = result("finish", r); window.toast?.(r.ok ? "收工了" : "收工没走完，看下面的说明"); load(c);
}

async function act(c, a, p) {
  const done = (key, res) => { S.busy = ""; S.msg[key] = res; load(c); };
  if (a === "cancel") { S.form = null; c.rerender(); return; }
  if (a === "finish") {
    S.form = { kind: "finish", path: p, loading: true, sec: {}, msg: "" }; c.rerender();
    const r = await localAct({ action: "handoff", path: p });
    if (S.form?.path === p) { S.form.loading = false; S.form.sec = r.sections || {}; c.rerender(); document.getElementById("fw-msg")?.focus(); }
    return;
  }
  if (a === "clean") {
    S.form = { kind: "clean", path: p, loading: true, pick: new Set() }; c.rerender();
    const r = await localAct({ action: "clean", path: p });
    if (S.form?.path !== p) return;
    if (!r.ok) { S.form = null; S.msg[p] = { ok: false, html: html`${r.error}` }; c.rerender(); return; }
    Object.assign(S.form, { loading: false, dirs: r.dirs || [], pick: new Set((r.dirs || []).map((x, i) => (x.safe ? i : -1)).filter((i) => i >= 0)) }); c.rerender();
    return;
  }
  if (a === "clean-do") {
    const fm = S.form; fm.busy = true; c.rerender();
    const r = await localAct({ action: "clean", path: fm.path, dirs: fm.dirs.filter((x, i) => fm.pick.has(i)).map((x) => x.path) });
    S.form = null;
    done(fm.path, r.ok ? { ok: true, html: html`清理完，腾出 ${bytes(r.freed)}。${(r.done || []).filter((x) => x.skipped).map((x, i) => html`${i ? "；" : ""}没删 <span class="mono">${x.path}</span>：${x.skipped}`)}` } : { ok: false, html: html`${r.error}` });
    return;
  }
  if (a === "offload-check") {
    S.form = { kind: "offload", path: p, loading: true }; c.rerender();
    const r = await localAct({ action: "offload-check", path: p });
    if (S.form?.path === p) { Object.assign(S.form, { loading: false, check: r }); c.rerender(); }
    return;
  }
  if (a === "offload-do") {
    const fm = S.form; fm.busy = true; c.rerender();
    const r = await localAct({ action: "offload", path: fm.path });
    S.form = null;
    done(r.ok ? "" : fm.path, r.ok ? { ok: true, html: html`移走了 <span class="mono">${r.path}</span>，腾出 ${bytes(r.freed)}；附带文件 ${r.extras?.files || 0} 个存在中枢 <span class="mono">${r.dest}</span>。要用时选它「取到本机」。` } : { ok: false, html: html`${r.error}` });
    return;
  }
  if (a === "new" || a === "get") {
    const name = a === "new" ? (S.newName || "").trim() : S.getName;
    if (!name) { window.toast?.(a === "new" ? "先填新项目的名字" : "先选一个项目"); return; }
    S.busy = "*"; S.msg[""] = { ok: true, html: html`${a === "new" ? `正在新建 ${name}…` : `正在从中枢取 ${name}…`}` }; c.rerender();
    const r = await localAct({ action: a, name });
    if (r.ok && a === "new") S.newName = "";
    if (r.ok && a === "get") S.getName = "";
    done("", !r.ok ? { ok: false, html: html`${r.error}` } : a === "new"
      ? { ok: true, html: html`新建了 <span class="mono">${r.path}</span>，正本 <span class="mono">${r.url}</span>。下一步：在 docs/HANDOFF.md 写这个项目要做什么，AGENTS.md 的「项目特定说明」写怎么运行。` }
      : { ok: true, html: html`${r.already ? "这台已经有了" : "取到本机"}：<span class="mono">${r.path}</span>${r.extras ? html`；以前移走时存的附带文件${r.extras.restored ? `放回 ${r.extras.files} 个` : `没放回（${r.extras.hint || ""}）`}` : ""}。` });
    return;
  }
  if (a === "sync" || a === "offload-scan") {
    S.busy = "*"; S.msg[""] = { ok: true, html: html`${a === "sync" ? "正在和正本对…" : "正在找能移走的（很久没动的工作副本逐个核对，要一会儿）…"}` }; c.rerender();
    const r = await localAct(a === "sync" ? { action: "sync", wait: true } : { action: "offload-scan" });
    const n = {}; for (const v of Object.values(r.repos || {})) n[v.state] = (n[v.state] || 0) + 1;
    const cand = r.candidates || [];
    done("", !r.ok ? { ok: false, html: html`${r.error}` } : a === "sync" ? { ok: true, html: html`对完了：${Object.entries(n).map(([k, v]) => `${k} ${v}`).join("、") || "没有工作副本"}` }
      : { ok: true, html: html`找完了：${cand.filter((x) => x.ok).length} 份可以移走，${cand.filter((x) => !x.ok).length} 份很久没动但还不能移。` });
    return;
  }
  S.busy = p; c.rerender();
  done(p, result(a, await localAct({ action: a, path: p })));
}

function mount(root, c) {
  root.addEventListener("input", (e) => {
    if (!c.active()) return;
    const t = e.target;
    if (t.id === "fw-new") S.newName = t.value;
    const k = t.dataset?.fwFf; if (!k || !S.form) return;
    if (k === "msg") S.form.msg = t.value;
    else if (k === "noHandoff") S.form.noHandoff = t.checked;
    else { S.form.sec = { ...S.form.sec, [k]: t.value }; S.form.edited = true; }
  });
  root.addEventListener("change", (e) => {
    if (!c.active()) return;
    const t = e.target;
    if (t.id === "fw-get") S.getName = t.value;
    if (t.dataset?.fwFf === "noHandoff" && S.form) S.form.noHandoff = t.checked;
    if (t.dataset?.fwPick != null && S.form?.pick) { const i = Number(t.dataset.fwPick); t.checked ? S.form.pick.add(i) : S.form.pick.delete(i); c.rerender(); }
  });
  root.addEventListener("submit", (e) => {
    if (!c.active() || e.target.id !== "fw-form") return;
    e.preventDefault();
    return finish(c);   // 回 promise 只是给测试等（tools/test_core.mjs）
  });
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const t = e.target.closest?.("[data-fw-tab]"); if (t) { S.tab = t.dataset.fwTab; return c.rerender(); }
    const b = e.target.closest?.("[data-fw-act]"); if (!b) return;
    return act(c, b.dataset.fwAct, b.dataset.fwPath || "");
  });
}

// hold()：正填着表时，外壳的每分钟自动刷新别重画这一页（app.js 的 load）
export default { id: "flow", load, render, mount, hold: () => !!S.form };
