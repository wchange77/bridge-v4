// 「反馈」页（新结构，总计划 M8；老的是 app.js 的 viewFeedback）：人和所有 agent 提 bug、提需求（agent-kit inventory/feedback.json；agent 用 kit bug / kit want）。
// GET /api/feedback、POST /api/feedback {op: new | update, …}（只收四台的白名单走统一的写接口门；KitCommitter 15 秒后提交推送）。
import { html, raw } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { T, ago } from "../core/text.js";
import { part, pill, empty, table, action } from "../core/ui.js";
import { commitText } from "../core/fmt.js";

const KIND = { bug: ["bug", "crit"], want: ["需求", "run"] };
const STATUS = { new: ["新", "warn"], doing: ["在做", "run"], done: ["已解决", "ok"], wontfix: ["不做", "idle"], dup: ["重复", "idle"] };
const SEV = { crit: "严重", normal: "一般", minor: "小问题" };
const COMP = ["舰桥", "kit 和本机服务", "agent-kit 脚本", "某个项目（写在标题里）", "其他"];
const S = { res: null, busy: false, kind: "bug", title: "", body: "", component: "舰桥", severity: "normal", only: "open", open: new Set(), cmt: {}, sending: false };

async function load(c, force) {
  if (S.busy && !force) return;
  S.busy = true;
  try { S.res = await get("/api/feedback"); } catch (e) { S.res = { ok: false, error: "读取失败：" + e.message }; }
  S.busy = false; c.rerender();
}

const seg = (k, v, cur, attr) => html`<button type="button" data-${attr}="${k}" aria-pressed="${String(cur === k)}">${v}</button>`;

function form() {
  return html`<form class="taskform" id="fe-form" autocomplete="off">
    <div class="filters"><div class="seg">${seg("bug", "bug（坏了）", S.kind, "fe-kind")}${seg("want", "需求（想要）", S.kind, "fe-kind")}</div>
      <select id="fe-comp" aria-label="哪一块">${COMP.map((c) => html`<option${S.component === c ? " selected" : ""}>${c}</option>`)}</select>
      ${S.kind === "bug" ? html`<select id="fe-sev" aria-label="多严重">${Object.entries(SEV).map(([k, v]) => html`<option value="${k}"${S.severity === k ? " selected" : ""}>${v}</option>`)}</select>` : ""}</div>
    <div class="filters"><input id="fe-title" type="text" maxlength="120" placeholder="${S.kind === "bug" ? "一句话：哪里坏了" : "一句话：想要什么"}" value="${S.title}" aria-label="标题"></div>
    <textarea id="fe-body" rows="5" aria-label="详细说明" placeholder="${S.kind === "bug" ? "怎么出现的、本来应该怎样、看到的报错（贴出来）" : "想解决什么问题、大概怎么用"}">${S.body}</textarea>
    <div class="filters"><button type="submit" class="btn primary"${S.sending ? " disabled" : ""}>${S.sending ? "正在提交…" : "提交"}</button><span class="muted small">${commitText(S.res?.commit)}</span></div></form>`;
}

function row(x) {
  const [kt, kc] = KIND[x.kind] || [x.kind, "idle"], open = S.open.has(x.id);
  return [html`<span class="mono small muted">${x.id}</span><div>${pill(kc, kt)}</div>${x.kind === "bug" && x.severity !== "normal" ? html`<div>${pill(x.severity === "crit" ? "crit" : "idle", SEV[x.severity] || x.severity)}</div>` : ""}`,
    html`<b>${x.title}</b>${x.seen > 1 ? html` <span class="chip">遇到 ${x.seen} 次</span>` : ""}
      <div class="small muted">${x.component} · <span class="host">${x.host}</span> · ${x.agent} · ${ago(x.created)}${x.comments?.length ? ` · ${x.comments.length} 条留言` : ""}</div>
      <button type="button" class="link small" data-fe-open="${x.id}" aria-expanded="${String(open)}">${open ? "收起" : "看详情、留言"}</button>
      ${open ? html`<div class="taskform">${x.body ? html`<pre class="doc">${x.body}</pre>` : ""}
        ${x.context && Object.keys(x.context).length ? html`<pre class="doc small">${JSON.stringify(x.context, null, 1)}</pre>` : ""}
        ${(x.comments || []).map((m) => html`<div class="small"><span class="muted">${ago(m.at)} · ${m.by}：</span>${m.text}</div>`)}
        <div class="filters"><input type="text" maxlength="4000" data-fe-cmt="${x.id}" placeholder="留言（怎么修的、还缺什么……）" value="${S.cmt[x.id] || ""}" aria-label="留言">
          ${action({ label: "留言", data: { "fe-send": x.id } })}</div></div>` : ""}`,
    html`<select data-fe-status="${x.id}" aria-label="状态">${Object.entries(STATUS).map(([k, [v]]) => html`<option value="${k}"${x.status === k ? " selected" : ""}>${v}</option>`)}</select>`];
}

function list() {
  const r = S.res;
  if (!r) return empty(S.busy ? T.loading : T.notLoaded);
  if (r.ok === false) return empty(r.error);
  const c = r.counts || {}, live = (x) => ["new", "doing"].includes(x.status);
  const items = (r.items || []).filter((x) => S.only === "all" || (S.only === "open" ? live(x) : !live(x)));
  return html`<div class="filters"><div class="seg">${seg("open", `没解决 ${(c.new || 0) + (c.doing || 0)}`, S.only, "fe-only")}${seg("closed", `已处理 ${(c.done || 0) + (c.wontfix || 0) + (c.dup || 0)}`, S.only, "fe-only")}${seg("all", "全部", S.only, "fe-only")}</div></div>
    ${items.length ? table({ cols: [{ th: "编号" }, { th: "内容", wide: true }, { th: "状态" }], rows: items.map(row) }) : empty(S.only === "open" ? "没有没解决的。" : "这里还没有。")}`;
}

function render() {
  return html`${part("提一条", { note: "哪里坏了、想要什么，写在这里。", more: raw(`<p>agent 用 <span class="mono">kit bug</span> / <span class="mono">kit want</span> 提。</p><p>同一个问题重复提，记成「又遇到一次」。</p>`) }, form())}
    ${part("反馈", "修好了标「已解决」，写一句怎么修的。", list())}`;
}

function mount(root, c) {
  root.addEventListener("click", async (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-fe-kind],[data-fe-only],[data-fe-open],[data-fe-send]");
    if (!b) return;
    const d = b.dataset;
    if (d.feKind) { S.kind = d.feKind; return c.rerender(); }
    if (d.feOnly) { S.only = d.feOnly; return c.rerender(); }
    if (d.feOpen) { S.open.has(d.feOpen) ? S.open.delete(d.feOpen) : S.open.add(d.feOpen); return c.rerender(); }
    const id = d.feSend, text = (S.cmt[id] || "").trim();
    if (!text) return window.toast?.("先写留言");
    try { await post("/api/feedback", { op: "update", id, comment: text, agent: "你（舰桥）" }); S.cmt[id] = ""; window.toast?.("留言了"); load(c, true); }
    catch (err) { window.toast?.("没留上：" + err.message); }
  });
  root.addEventListener("input", (e) => {
    if (!c.active()) return;
    const t = e.target;
    if (t.id === "fe-title") S.title = t.value;
    else if (t.id === "fe-body") S.body = t.value;
    else if (t.dataset?.feCmt) S.cmt[t.dataset.feCmt] = t.value;
  });
  root.addEventListener("change", async (e) => {
    if (!c.active()) return;
    const t = e.target;
    if (t.id === "fe-comp") S.component = t.value;
    else if (t.id === "fe-sev") S.severity = t.value;
    else if (t.dataset?.feStatus) {
      try { await post("/api/feedback", { op: "update", id: t.dataset.feStatus, status: t.value, agent: "你（舰桥）" }); window.toast?.("状态改了"); load(c, true); }
      catch (err) { window.toast?.("没改成：" + err.message); }
    }
  });
  root.addEventListener("submit", async (e) => {
    if (!c.active() || e.target.id !== "fe-form") return;
    e.preventDefault();
    if (S.sending) return;
    if (!S.title.trim()) return window.toast?.("先写一句话标题");
    S.sending = true; c.rerender();
    try {
      const j = await post("/api/feedback", { op: "new", kind: S.kind, title: S.title, body: S.body, component: S.component, severity: S.kind === "bug" ? S.severity : "normal", agent: "你（舰桥）" });
      S.title = ""; S.body = ""; window.toast?.(j.dup ? `${j.id} 已经有人提过，记成又遇到一次` : `已提交 ${j.id}`);
    } catch (err) { window.toast?.("没提交上：" + err.message); }
    S.sending = false; load(c, true);
  });
}

export default { id: "feedback", load, render, mount };
