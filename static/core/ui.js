// 舰桥前端新结构（总计划 M4）：全站只有这一份的组件。都回 html`` 的结果（Raw），可以直接嵌进别的 html``。
// table()：宽屏是表格、窄屏（≤720px）一行一张卡（app.css 的 .tbl-wrap.cards）；动作列贴右不换行。action()：主 / 次 / 危险动作，危险的点两下。
import { html, raw, esc } from "./dom.js";

export const pill = (cls, txt) => html`<span class="pill ${cls}">${txt}</span>`;
export const empty = (txt) => html`<div class="empty">${txt}</div>`;
export const details = (summary, body) => html`<details><summary>${summary}</summary>${body}</details>`;
export const headNum = (v, hot = false) => html`<b class="${hot ? "hot" : ""}">${v}</b>`;   // 页眉数字行里的一个数（模块的 head(d) 用；hot = 标红）
export const stats = (list) => html`<div class="stats">${list.map(([v, l]) => html`<div class="stat"><b>${v}</b><span>${l}</span></div>`)}</div>`;

// 标题旁的「?」：规则、口径、注意事项收在这里，点开才看（说明本身只留一句）。页面定时重画后，点开着的照样开着。
const OPEN = new Set();
globalThis.document?.addEventListener?.("toggle", (e) => {   // toggle 不冒泡，捕获阶段在 document 上听
  const d = e.target;
  if (d?.classList?.contains("part-more")) d.open ? OPEN.add(d.dataset.k) : OPEN.delete(d.dataset.k);
}, true);
export function moreHtml(key, inner) {   // inner 是已经安全的 HTML；key 用块标题
  return inner ? `<details class="part-more" data-k="${esc(key)}"${OPEN.has(String(key)) ? " open" : ""}><summary title="说明" aria-label="${esc(key)}：说明">?</summary><div class="part-more-body">${inner}</div></details>` : "";
}

export function part(title, note, body, act = "", more = "") {   // 一块：标题、「?」、一句说明、右上角动作、内容
  if (note && note.constructor === Object) ({ note, more = "" } = note);   // 也可以写 part(标题, { note: 一句, more: 细节 }, 内容)
  return html`<div class="part"><div class="label"><h2>${title}</h2>${raw(moreHtml(String(title), more ? String(html`${more}`) : ""))}${note ? html`<p>${note}</p>` : ""}${act ? html`<div class="part-act">${act}</div>` : ""}</div><div class="body">${body}</div></div>`;
}

// cols：[{th, cls?, wide?（窄屏占满一行）, act?（动作列）}]；rows：每行一个数组（格子可以是文字或 html``）；rowAttr(i) 回这一行 <tr> 上的属性（已转义好的串）
export function table({ cols, rows, cards = true, rowAttr = null }) {
  const tdCls = (c) => [c.cls, c.wide && "wide", c.act && "act"].filter(Boolean).join(" ");
  return html`<div class="tbl-wrap${cards ? " cards" : ""}"><table class="t"><thead><tr>${cols.map((c) => html`<th class="${c.cls || ""}">${c.th}</th>`)}</tr></thead>
    <tbody>${rows.map((r, i) => html`<tr${raw(rowAttr ? " " + rowAttr(i) : "")}>${r.map((cell, j) => html`<td class="${tdCls(cols[j] || {})}">${cell}</td>`)}</tr>`)}</tbody></table></div>`;
}

// kind：""（普通）| "primary" | "quiet" | "danger"（描边，第一下）；armed=true 时变实心危险样式、文字换成 confirm
export function action({ label, kind = "", data = {}, armed = false, confirm = "", disabled = false, title = "" }) {
  const cls = armed ? "danger" : kind === "danger" ? "danger-line" : kind;
  const attrs = Object.entries(data).map(([k, v]) => ` data-${k}="${esc(v)}"`).join("") + (disabled ? " disabled" : "") + (title ? ` title="${esc(title)}"` : "");
  return html`<button type="button" class="btn ${cls}"${raw(attrs)}>${armed ? confirm || `确认：${label}` : label}</button>`;
}

// 点两下确认的状态：arm(key) 第一下记住、6 秒后自己忘掉；armed(key) 问现在是不是第二下
export function twoClick(onChange) {
  let cur = "", timer = 0;
  return {
    armed: (k) => cur === k,
    arm(k) { cur = k; clearTimeout(timer); timer = setTimeout(() => { if (cur === k) { cur = ""; onChange(); } }, 6000); onChange(); },
    clear() { cur = ""; clearTimeout(timer); },
  };
}

// ---------- 审批卡的推荐（用户 11-12："即使人处理也应该给出选项和推荐，人也可以选择一切按照推荐进行处理"） ----------
// 服务端每张打开的卡带 rec {key, label, why}（cards.py 的 recommend_with）。返回拼好的字符串（页面都是拼字符串的写法）。
export function cardOptions(c, attrs) {   // 选项按钮：推荐的是主按钮、带「推荐」；危险的红框；attrs(o) 回这个按钮的 data- 属性
  return (c.options || []).map((o) => {
    const rec = c.rec?.key === o.key;
    return `<button type="button" class="btn sm${rec ? " primary" : o.danger ? " danger-line" : ""}" ${attrs(o)}>${esc(o.label)}${rec ? `<span class="rec-tag">推荐</span>` : ""}</button>`;
  }).join("");
}
// agent 开的卡（kind ask，11-13）每个选项带一句说明：列在卡上，推荐的那项打 ★（同 app.js 的 flashOpts）
export const flashOpts = (c) => ((c.options || []).some((o) => o.desc)
  ? `<ul class="flash-opts small">${c.options.map((o) => `<li>${c.rec?.key === o.key ? "★ " : ""}<b>${esc(o.label)}</b>${o.desc ? `：${esc(o.desc)}` : ""}</li>`).join("")}</ul>` : "");
export const recLine = (c) => (c.rec ? `<p class="rec-why"><svg class="ic" aria-hidden="true"><use href="#i-sparkle"/></svg><span>推荐「${esc(c.rec.label)}」${c.rec.why ? `：${esc(c.rec.why)}` : ""}</span></p>` : "");
export function recPlan(cards) {   // 全部按推荐：要发的 items、张数、一句摘要（按推荐的选项计数，如「合并到 main 1 · 留着分支 2」）
  const list = (cards || []).filter((c) => c.rec), n = {};
  for (const c of list) n[c.rec.label] = (n[c.rec.label] || 0) + 1;
  return { items: list.map((c) => ({ id: c.id, choice: c.rec.key })), n: list.length, summary: Object.entries(n).map(([k, v]) => `${k} ${v}`).join(" · ") };
}

// ---------- 标签页（v10.1 照 shadcn 的 Tabs）：一排标签，一次只看一块。面板都画出来，不在当前的 hidden ----------
// list：[[id, 标签, 数字（"" = 不显示）, 数字标红, 面板 HTML], …]；cur：当前 id（不在列表里就用第一个）；p：data- 前缀（"ov" → data-ov-tab、id ov-tab-x / ov-pane-x）
export function tabsHtml(list, cur, p, label) {
  const ids = list.map((x) => x[0]), on = ids.includes(cur) ? cur : ids[0];
  const bar = list.map(([id, name, n, hot]) => `<button type="button" role="tab" id="${p}-tab-${id}" data-${p}-tab="${id}" aria-selected="${id === on}" aria-controls="${p}-pane-${id}">${esc(name)}`
    + `${n === "" || n == null ? "" : `<span class="n${hot ? " hot" : ""}">${n}</span>`}</button>`).join("");
  return `<div class="tabs-wrap" id="${p}-tabs"><div class="ui-tabs" role="tablist" aria-label="${esc(label)}">${bar}</div>`
    + list.map(([id, , , , body]) => `<div class="tab-pane" role="tabpanel" id="${p}-pane-${id}" aria-labelledby="${p}-tab-${id}"${id === on ? "" : " hidden"}>${body}</div>`).join("") + `</div>`;
}
