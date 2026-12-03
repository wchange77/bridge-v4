// 「任务」页（新结构，总计划 M8；老的是 app.js 的 viewTasks / loadTasks）：给某台的 agent 发任务卡（agent-kit 的 tasks/<机器>/NN-名字.md，格式同 kit-task），看回报。
// GET /api/tasks、POST /api/tasks {host, title, body}（KitCommitter 15 秒后提交推送）。「复制给 agent 的话」走全站的 [data-copy]。
import { html, raw } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { take } from "../core/bus.js";
import { T, ago } from "../core/text.js";
import { part, pill, empty, action } from "../core/ui.js";
import { HOSTS, commitText } from "../core/fmt.js";

const STATE = { waiting: ["等待执行", "warn"], reported: ["已回报", "ok"], done: ["已完成（没写报告）", "idle"] };
const TEMPLATE = "## 目标\n\n\n## 步骤\n1. \n\n## 回传\n- ";
export const askText = (c) => `请在 ${c.host} 上做 agent-kit 的任务卡 ${c.no}：cd ~/work/agent-kit && git pull --rebase && kit-task show ${c.no}。按 AGENTS.md 的任务卡协议执行，做完用 kit-task report ${c.no} 写报告，再 kit-task done ${c.no} 回传。`;
const S = { res: null, busy: false, host: HOSTS[0], title: "", body: "", only: "", open: new Set(), sending: false };

async function load(c, force) {
  if (S.busy || (S.res && !force)) return;
  S.busy = true; c.rerender();
  try { S.res = await get("/api/tasks"); } catch (e) { S.res = { ok: false, error: "读取失败：" + e.message }; }
  S.busy = false; c.rerender();
}

function form() {
  return html`<form class="taskform" id="ts-form" autocomplete="off">
    <div class="filters"><select id="ts-host" aria-label="发给哪台">${HOSTS.map((h) => html`<option${S.host === h ? " selected" : ""}>${h}</option>`)}</select>
      <input id="ts-title" type="text" maxlength="120" placeholder="标题：一句话说清要做什么" value="${S.title}" aria-label="标题"></div>
    <textarea id="ts-body" rows="9" aria-label="任务内容" placeholder="目标、步骤（要用户亲手做的标 [人工]）、要回传什么。可以先点“填入模板”。">${S.body}</textarea>
    <div class="filters"><button type="submit" class="btn primary"${S.sending ? " disabled" : ""}>${S.sending ? "正在写入…" : "发出任务卡"}</button>
      <button type="button" class="link small" data-ts-template="1">填入模板</button><span class="muted small">${commitText(S.res?.commit)}</span></div></form>`;
}

function list() {
  const r = S.res;
  if (!r) return empty(S.busy ? "正在读取任务卡…" : T.notLoaded);
  if (r.ok === false) return empty(r.error);
  const cards = r.cards || [], n = (st) => cards.filter((c) => c.state === st).length;
  const seg = (k, txt) => html`<button type="button" data-ts-only="${k}" aria-pressed="${String(S.only === k)}">${txt}</button>`;
  const rows = [...new Set([...HOSTS, ...cards.map((c) => c.host)])].map((h) => {   // 一张表，每台一个小标题行
    const all = cards.filter((c) => c.host === h), wait = all.filter((c) => c.state === "waiting").length;
    const shown = all.filter((c) => !S.only || c.state === S.only).sort((a, b) => Number(b.no) - Number(a.no));
    return html`<tr class="sub"><td colspan="2"><b>${h}</b> <span class="muted small">${all.length ? `${all.length} 张${wait ? ` · ${wait} 张等待执行` : ""}` : "还没有任务卡"}${all.length && !shown.length ? " · 没有这种状态的" : ""}</span></td></tr>
      ${shown.map((c) => {
        const [st, cls] = STATE[c.state] || [c.state, "idle"], oc = S.open.has("c:" + c.path), orp = S.open.has("r:" + c.path);
        return html`<tr${raw(c.state === "waiting" ? ` data-node="run" data-pulse="${c.created ? c.created * 1000 : ""}"` : "")}><td><span class="mono muted">${c.no}</span> <b>${c.title}</b>
            <div class="small muted">${c.name}.md · 派发 ${ago(c.created)}${c.reported_at ? ` · 回报 ${ago(c.reported_at)}` : ""}</div>
            <div class="acts-row"><button type="button" class="link small" data-ts-open="c:${c.path}" aria-expanded="${String(oc)}">${oc ? "收起卡片" : "看卡片"}</button>
              ${c.report != null ? html`<button type="button" class="link small" data-ts-open="r:${c.path}" aria-expanded="${String(orp)}">${orp ? "收起报告" : "看报告"}</button>` : ""}
              ${c.state === "waiting" ? html`<button type="button" class="link small" data-copy="${askText(c)}" title="复制一句话，发给那台机器上的 agent">复制给 agent 的话</button>` : ""}</div></td>
          <td class="nowrap">${pill(cls, st)}${c.pending ? html`<div><span class="chip">待推送</span></div>` : ""}</td></tr>
          ${oc ? html`<tr class="sub"><td colspan="2"><div class="small muted">agent-kit/${c.path}</div><pre class="doc">${c.body}</pre></td></tr>` : ""}
          ${orp ? html`<tr class="sub"><td colspan="2"><div class="small muted">agent-kit/reports/${c.host}/${c.name}.md</div><pre class="doc">${c.report}</pre></td></tr>` : ""}`;
      })}`;
  });
  return html`<div class="filters"><span class="seg">${seg("", `全部 ${cards.length}`)}${seg("waiting", `等待执行 ${n("waiting")}`)}${seg("reported", `已回报 ${n("reported")}`)}${n("done") ? seg("done", `完成没报告 ${n("done")}`) : ""}</span></div>
    <div class="tbl-wrap"><table class="t"><thead><tr><th>任务</th><th>状态</th></tr></thead><tbody>${rows}</tbody></table></div>`;
}

function render() {
  const p = take("task");   // 别的页（协作室「转任务卡」「要改代码 → 任务卡」）放下的预填（core/bus.js）
  if (p) { S.title = p.title; S.body = p.body; }
  return html`${part("发任务卡", { note: "给某台的 agent 写一张任务卡。", more: raw(`<p>15 秒后自动提交。那台的 agent 用 <span class="mono">kit-task list</span> 能看到。</p>`) }, form())}
    ${part("任务卡", { note: "各台的任务卡和回报。", more: raw(`<p>回报是那台的 agent 写的，照原样显示。</p>`) }, list())}`;
}

function mount(root, c) {
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-ts-open],[data-ts-only],[data-ts-template]");
    if (!b) return;
    const d = b.dataset;
    if (d.tsOpen) { S.open.has(d.tsOpen) ? S.open.delete(d.tsOpen) : S.open.add(d.tsOpen); }
    else if ("tsOnly" in d) S.only = d.tsOnly;
    else if (S.body.trim()) return window.toast?.("内容不是空的，没有覆盖");
    else S.body = TEMPLATE;
    c.rerender();
  });
  root.addEventListener("input", (e) => {
    if (!c.active()) return;
    if (e.target.id === "ts-title") S.title = e.target.value;
    else if (e.target.id === "ts-body") S.body = e.target.value;
  });
  root.addEventListener("change", (e) => { if (c.active() && e.target.id === "ts-host") S.host = e.target.value; });
  root.addEventListener("submit", async (e) => {
    if (!c.active() || e.target.id !== "ts-form") return;
    e.preventDefault();
    if (!S.title.trim()) { window.toast?.("先写标题"); return document.getElementById("ts-title")?.focus(); }
    S.sending = true; c.rerender();
    try {
      const j = await post("/api/tasks", { host: S.host, title: S.title, body: S.body });
      S.title = ""; S.body = ""; S.open.add("c:" + j.path);
      window.toast?.(`已写入 ${j.path}，15 秒后提交推送`);
      setTimeout(() => { if (c.active()) load(c, true); }, 17000);   // 推送后刷新"待推送"标记
    } catch (err) { window.toast?.("没发出去：" + err.message); }
    S.sending = false; c.rerender(); load(c, true);
  });
}

export default { id: "tasks", load, render, mount };
