// 「计划」页（新结构，总计划 M8；老的是 app.js 的 viewRoadmap / cronPart）：agent-kit 的 docs/PLAN.md（编号条目带进度）和四台定时任务的时间轴。
// GET /api/plan、GET /api/cron[?force=1]、POST /api/cron/rerun {host, id}。
import { html, raw } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { T, ago } from "../core/text.js";
import { part, pill, empty, table, action, stats } from "../core/ui.js";
import { hostChip, md } from "../core/fmt.js";

const S = { plan: null, cron: null, busy: false };
const CRON_ST = { ok: ["ok", "成功"], fail: ["crit", "失败"], unknown: ["idle", "看不出"], run: ["run", "在跑"] };

async function load(c, force) {
  if (S.busy) return;
  S.busy = true;
  const [p, cr] = await Promise.all([get("/api/plan").catch((e) => ({ ok: false, error: "读取失败：" + e.message })),
    get("/api/cron" + (force ? "?force=1" : "")).catch((e) => ({ ok: false, error: "读取失败：" + e.message }))]);
  S.plan = p; S.cron = cr; S.busy = false; c.rerender();
}

function cron() {
  const c = S.cron;
  if (!c) return empty("正在问四台…");
  if (c.ok === false) return html`<div class="small warn">${c.error}</div>`;
  const now = c.now, span = 86400, pos = (t) => Math.max(0, Math.min(100, ((t - now + span) / (2 * span)) * 100));
  const dot = (t, cls, hollow) => t && Math.abs(t - now) <= span ? raw(`<i class="cr-dot ${hollow ? "cr-next" : cls}" title="${new Date(t * 1000).toLocaleString("zh-CN")}" style="left:calc(${pos(t).toFixed(1)}% - 4px)"></i>`) : "";   // 样子在 app.css .cr-*，这里只算位置
  const bar = (t) => html`<div class="cr-bar"><i class="cr-now"></i>
    ${dot(t.last, { ok: "ok", fail: "crit", run: "accent" }[t.status] || "idle")}${dot(t.next, "", true)}</div>`;
  const inT = (t) => (t ? (t > now ? `${Math.round((t - now) / 60) < 90 ? Math.round((t - now) / 60) + " 分钟后" : Math.round((t - now) / 3600) + " 小时后"}` : ago(t)) : "—");
  return html`<div class="filters">${action({ label: "重新问四台", data: { "rm-refresh": "1" } })}<span class="muted small">${c.at ? ago(c.at) + "取的" : ""}</span></div>
    ${Object.entries(c.hosts || {}).map(([h, r]) => html`<h3 class="small">${hostChip(h)} ${r.ok === false ? html`<span class="warn small">${r.error || ""}</span>` : `${(r.tasks || []).length} 个`}</h3>
      ${r.tasks?.length ? table({ cards: false, cols: [{ th: "结果" }, { th: "任务", wide: true }, { th: "时间表", cls: "small" }, { th: "上次 · 下次", cls: "small" }, { th: "−24h · 现在 · +24h" }, { th: "", act: true }],
        rows: [...r.tasks].sort((a, b) => (b.status === "fail") - (a.status === "fail") || (b.agent_kit - a.agent_kit)).map((t) => [pill(...(CRON_ST[t.status] || ["idle", t.status])),
          html`<span class="mono small">${t.name}</span>${t.why && t.status !== "ok" ? html`<div class="muted small">${t.why}</div>` : ""}`, html`<span class="mono">${t.schedule}</span>`,
          html`${inT(t.last)}<div class="muted">${inT(t.next)}</div>`, bar(t), t.rerun && t.status === "fail" ? action({ label: "重跑", data: { "rm-rerun": t.id, host: h } }) : ""]) }) : ""}`)}`;
}

function render() {
  const p = S.plan;
  if (!p) return empty(S.busy ? "正在读取计划…" : T.notLoaded);
  if (p.ok === false) return part("计划", "", empty(p.error));
  const secs = []; let cur = null, title = "";
  for (const l of p.md.split("\n")) {
    if (/^# /.test(l)) { title = l.slice(2); continue; }
    if (/^## /.test(l)) { cur = { h: l.slice(3), lines: [] }; secs.push(cur); continue; }
    (cur || (cur = { h: "", lines: [] }, secs.push(cur), cur)).lines.push(l);
  }
  const ids = [...p.md.matchAll(/^\|\s*([A-D]\d+)\s*\|/gm)].map((m) => m[1]);
  const st = (id) => p.progress[id]?.state || "todo";
  const tracks = ["A", "B", "C"].map((t) => { const all = ids.filter((x) => x[0] === t);
    return [raw(`${all.filter((x) => st(x) === "done").length}<small>/${all.length}</small>`), `${{ A: "舰桥", B: "基础设施", C: "项目" }[t]} · 进行中 ${all.filter((x) => st(x) === "doing").length}`]; });
  return html`${part("定时任务时间轴", { note: "四台的定时任务，前后各 24 小时。", more: html`<p>实心点是上次（绿成功、红失败），空心点是下次。</p><p>失败的能点「重跑」。</p>` }, cron())}
    ${stats([...tracks, [ids.filter((x) => st(x) === "doing").length, "项进行中（全部）"]])}
    <p class="muted small plan-at">${title} · 更新于 ${ago(p.mtime)}</p>
    ${secs.map((s) => part(s.h.replace(/^\d+\.\s*/, ""), "", md(s.lines, p.progress)))}`;
}

function mount(root, c) {
  root.addEventListener("click", async (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-rm-refresh],[data-rm-rerun]");
    if (!b) return;
    if ("rmRefresh" in b.dataset) { S.cron = null; c.rerender(); return load(c, true); }
    try { const r = await post("/api/cron/rerun", { host: b.dataset.host, id: b.dataset.rmRerun }); window.toast?.(`已重跑：${r.name || b.dataset.rmRerun}（${r.msg || ""}）`); }
    catch (err) { window.toast?.("没重跑成：" + err.message); }
    setTimeout(() => load(c, true), 5000);
  });
}

export default { id: "roadmap", load, render, mount };
