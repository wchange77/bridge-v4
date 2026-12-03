// 「角色」页（新结构，总计划 M8；老的是 static/roles.js）：anthropics/knowledge-work-plugins 按岗位的插件，每个带一组技能。
// GET /api/roles（索引 + 四台给 claude / codex 装了哪些）、POST /api/roles/install | uninstall {host, agent, role}。
import { html } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { T } from "../core/text.js";
import { part, pill, empty, action } from "../core/ui.js";

const S = { res: null, busy: false, doing: "", q: "", open: new Set() };
const AG = ["claude", "codex"];
let ctx = null;

async function load(c, force) {
  if (S.busy) return;
  S.busy = true;
  try { S.res = await get("/api/roles" + (force ? "?force=1" : "")); } catch (e) { S.res = { ok: false, error: "读取失败：" + e.message }; }
  S.busy = false; c.rerender();
}

const slots = () => Object.entries(S.res?.hosts || {}).flatMap(([h, st]) =>
  AG.filter((a) => st?.ok && st.agents?.[a]?.available).map((a) => ({ h, a, roles: st.agents[a].roles || {} })));

function card(r) {
  const sl = slots(), on = sl.filter((x) => x.roles[r.name]), open = S.open.has(r.name);
  const btns = sl.map((x) => {
    const has = !!x.roles[r.name], key = `${x.h}|${x.a}|${r.name}`;
    return action({ label: `${S.doing === key ? "…" : has ? "卸" : "装"} ${x.h}·${x.a}`, kind: has ? "quiet" : "", disabled: !!S.doing,
      data: { "ro-act": has ? "uninstall" : "install", "ro-host": x.h, "ro-agent": x.a, "ro-role": r.name } });
  });
  return html`<div class="card"><div><b>${r.title}</b> <span class="muted small">${r.name}${r.version ? " v" + r.version : ""}</span>
      ${r.partner ? pill("idle", "合作方") : ""} ${on.length ? pill("ok", "已装 " + on.map((x) => `${x.h}·${x.a}`).join("、")) : ""}</div>
    <p class="small ro-desc" title="${r.description}">${r.description}</p>
    <p class="muted small">${r.skills.length} 个技能 · ${r.commands.length} 个命令（不装）${r.connectors.length ? ` · 外部连接 ${r.connectors.length} 个（不接）` : ""}
      <button type="button" class="link" data-ro-open="${r.name}">${open ? "收起" : "看技能"}</button></p>
    ${open ? html`<ol class="md small">${r.skills.map((s) => html`<li><b>${s.name}</b> ${s.description}</li>`)}</ol>
      ${r.commands.length ? html`<p class="muted small">命令：${r.commands.map((c) => "/" + c.name).join("、")}</p>` : ""}
      ${r.connectors.length ? html`<p class="muted small">外部连接（不接）：${r.connectors.join("、")}</p>` : ""}` : ""}
    <div class="filters">${btns.length ? btns : html`<span class="muted small">四台都没有能装的 claude / codex</span>`}</div></div>`;
}

function list() {
  const ix = S.res?.index, q = S.q.trim().toLowerCase();
  if (!ix?.ok) return html`<div class="small crit">${ix?.error || "中枢上还没有角色库（kit-roles update）"}</div>`;
  const rs = ix.roles.filter((r) => !q || [r.name, r.title, r.description, ...r.skills.map((s) => s.name + " " + s.description)].join(" ").toLowerCase().includes(q));
  return rs.length ? html`<div class="grid2">${rs.map(card)}</div>` : empty("没有对得上的角色。");
}

function render() {
  const r = S.res;
  if (!r) return empty(S.busy ? T.loading : T.notLoaded);
  if (!r.ok) return html`<div class="small crit">${r.error}</div>`;
  const ix = r.index || {}, errs = Object.entries(r.hosts || {}).filter(([, st]) => !st?.ok);
  const head = html`<div class="filters"><input type="search" id="ro-q" placeholder="找角色或技能（如 code review、SQL、incident）" value="${S.q}" aria-label="找角色或技能">
      ${action({ label: "重新查四台", data: { "ro-reload": "1" } })}
      <span class="muted small">${ix.ok ? `${ix.roles.length} 个角色 · 来源 ${ix.source}@${ix.commit || "?"}${ix.updated ? `（${ix.updated.slice(0, 10)}）` : ""}` : ""}</span></div>
    ${errs.length ? html`<div class="small warn">没查到：${errs.map(([h, st]) => `${h}（${st?.error || "无返回"}）`).join("；")}</div>` : ""}`;
  return part("角色", { note: "", more: html`<p>「装」把技能拷进那台，「卸」只删这样装的。</p><p>外部连接和斜杠命令不装。</p>` },
    html`${head}<div id="ro-list">${list()}</div>`);
}

function mount(root, c) {
  ctx = c;
  root.addEventListener("input", (e) => {
    if (!c.active() || e.target.id !== "ro-q") return;
    S.q = e.target.value;
    const el = document.getElementById("ro-list");
    if (el) el.innerHTML = String(list());   // 只重画列表，不打断输入
  });
  root.addEventListener("click", async (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-ro-act],[data-ro-open],[data-ro-reload]");
    if (!b) return;
    const d = b.dataset;
    if (d.roOpen) { S.open.has(d.roOpen) ? S.open.delete(d.roOpen) : S.open.add(d.roOpen); return c.rerender(); }
    if ("roReload" in d) return load(c, true);
    const { roAct: act, roHost: host, roAgent: agent, roRole: role } = d;
    S.doing = `${host}|${agent}|${role}`; c.rerender();
    try {
      const j = await post("/api/roles/" + act, { host, agent, role });
      S.res = j;
      const x = j.result || {};
      window.toast?.(act === "install" ? `${host}·${agent} 装了 ${role}：${(x.installed || []).length} 个技能${x.skipped?.length ? `，${x.skipped.length} 个同名的没动` : ""}`
        : `${host}·${agent} 卸了 ${role}：${(x.removed || []).length} 个技能`);
    } catch (err) { window.toast?.((act === "install" ? "没装上：" : "没卸掉：") + err.message); }
    S.doing = ""; c.rerender();
  });
}

export default { id: "roles", load, render, mount };
