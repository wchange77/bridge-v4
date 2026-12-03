// 「动态」页（新结构，总计划 M8；老的是 app.js 的 viewActivity）：四台所有仓库最近的提交（kit-projects 的 recent），同一提交在几处副本只算一次。
// 数据来自 /api/status（外壳把它传给 render 的第二个参数）；按机器 / agent / 项目筛选。
import { html } from "../core/dom.js";
import { part, empty } from "../core/ui.js";
import { hostChip } from "../core/fmt.js";

const F = { days: 7, machine: "", agent: "", repo: "" };

export function commits(d) {   // 同一个提交（hash）在几处副本只算一次，记下在哪几台
  const seen = new Map();
  for (const [host, p] of Object.entries(d.projects_live || {})) {
    for (const r of p.repos || []) {
      for (const c of r.recent || []) {
        if (!seen.has(c.hash)) seen.set(c.hash, { ...c, repo: r.name, copies: [] });
        seen.get(c.hash).copies.push({ host, path: r.path });
      }
    }
  }
  return [...seen.values()].sort((a, b) => b.time - a.time);
}

function render(ctx, d = {}) {
  const all = commits(d), since = Date.now() / 1000 - F.days * 86400, recent = all.filter((c) => c.time >= since);
  const list = recent.filter((c) => (!F.machine || (c.machine || "未标") === F.machine) && (!F.agent || (c.agent || "未标") === F.agent) && (!F.repo || c.repo === F.repo));
  const count = (key) => { const m = {}; recent.forEach((c) => { const v = c[key] || "未标"; m[v] = (m[v] || 0) + 1; }); return Object.entries(m).sort((a, b) => b[1] - a[1]); };
  const chips = (pairs, cur, attr) => pairs.map(([v, n]) => html`<button type="button" class="chipbtn" data-${attr}="${v}" aria-pressed="${String(cur === v)}">${v} <b>${n}</b></button>`);
  const repos = {}; recent.forEach((c) => { repos[c.repo] = (repos[c.repo] || 0) + 1; });
  const days = new Map();
  for (const c of list.slice(0, 600)) {
    const day = new Date(c.time * 1000).toLocaleDateString("zh-CN", { month: "long", day: "numeric", weekday: "short" });
    if (!days.has(day)) days.set(day, []);
    days.get(day).push(c);
  }
  const body = [...days.entries()].map(([day, cs]) => html`<div class="day"><h3 class="sub">${day} <span class="muted small">${cs.length} 次提交</span></h3>
    <div class="tbl-wrap"><table class="t"><tbody>${cs.map((c) => html`<tr><td class="r small muted nowrap">${new Date(c.time * 1000).toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" })}</td>
      <td><b>${c.repo}</b> <span class="muted">${c.subject}</span><div class="small muted"><span class="mono">${c.hash.slice(0, 8)}</span> · ${c.author || ""} · 在 ${c.copies.map((x) => x.host).join("、")}</div></td>
      <td class="nowrap">${c.agent ? html`<span class="chip">${c.agent}</span>` : html`<span class="chip miss">未标 agent</span>`} ${c.machine ? hostChip(c.machine) : ""}</td></tr>`)}</tbody></table></div></div>`);
  const seg = (v, t) => html`<button type="button" data-ac-days="${v}" aria-pressed="${String(F.days === v)}">${t}</button>`;
  const noRecent = !Object.values(d.projects_live || {}).some((p) => (p.repos || []).some((r) => "recent" in r));
  return part("动态", { note: noRecent ? "提交记录还没采到，10 分钟内出现。" : "", more: html`<p>同一个提交在几处副本只显示一次。</p>` },
    html`<div class="filters"><span class="seg">${seg(1, "今天")}${seg(7, "7 天")}${seg(30, "30 天")}</span><span class="muted">${list.length} 次提交</span>
      ${F.machine || F.agent || F.repo ? html`<button type="button" class="link small" data-ac-clear="1">清除筛选</button>` : ""}</div>
    <div class="chips"><span class="muted small">机器：</span>${chips(count("machine"), F.machine, "ac-machine")}</div>
    <div class="chips"><span class="muted small">agent：</span>${chips(count("agent"), F.agent, "ac-agent")}</div>
    <div class="chips"><span class="muted small">项目：</span>${chips(Object.entries(repos).sort((a, b) => b[1] - a[1]).slice(0, 30), F.repo, "ac-repo")}</div>
    ${body.length ? body : empty("这段时间没有提交。")}`);
}

function mount(root, c) {
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const t = e.target.closest("[data-ac-days],[data-ac-machine],[data-ac-agent],[data-ac-repo],[data-ac-clear]");
    if (!t) return;
    const d = t.dataset;
    if (d.acDays) F.days = Number(d.acDays);
    else if ("acClear" in d) F.machine = F.agent = F.repo = "";
    else if (d.acMachine !== undefined) F.machine = F.machine === d.acMachine ? "" : d.acMachine;
    else if (d.acAgent !== undefined) F.agent = F.agent === d.acAgent ? "" : d.acAgent;
    else if (d.acRepo !== undefined) F.repo = F.repo === d.acRepo ? "" : d.acRepo;
    c.rerender();
  });
}

export default { id: "activity", load() {}, render, mount };
