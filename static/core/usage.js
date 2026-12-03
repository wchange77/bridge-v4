// 舰桥前端新结构（总计划 M8）：办公室用量（/api/usage，见 usage.py）——办公室页顶上一行总量、协作室页的明细表。老的是 static/usage.js 的 UsageView（ui_shell 关着时照旧用它）。
// 只有数字；key 只有名字。速度口径同 agent-speed：输出 tokens ÷ 模型响应时长（含首字等待）。
// 切换按钮是 data-ug-per / data-ug-tab：页面的点击处理先问 usagePick(e.target)，认了就重画；「去协作室看明细」走全站的 [data-go]。
import { html, raw } from "./dom.js";
import { get } from "./api.js";
import { ago } from "./text.js";
import { empty } from "./ui.js";

const S = { res: null, at: 0, per: "today", tab: "by_agent" };
const PER = { today: "今天", week: "本周", month: "本月" };
const TAB = { by_agent: "按 agent", by_machine: "按机器", by_model: "按模型", by_key: "按 key" };
export const tk = (n) => (n >= 1e9 ? (n / 1e9).toFixed(2) + "B" : n >= 1e6 ? (n / 1e6).toFixed(1) + "M" : n >= 1e3 ? (n / 1e3).toFixed(1) + "k" : String(n || 0));
const tbl = (head, rows) => html`<div class="tbl-wrap"><table class="t"><thead><tr>${raw(head)}</tr></thead><tbody>${rows}</tbody></table></div>`;

export async function loadUsage() {   // 30 秒内取过就不再取
  if (Date.now() - S.at < 30000 && S.res) return S.res;
  try { S.res = await get("/api/usage"); S.at = Date.now(); } catch (e) { S.res = { ok: false, error: "读取失败：" + e.message }; }
  return S.res;
}

export function usageStrip() {   // 一行总量：办公室页顶上
  const r = S.res;
  if (!r?.ok) return "";
  return html`<div class="us-strip small">${Object.entries(PER).map(([k, n]) => { const x = r.periods[k]; return html`<span>${n} <b>${tk(x.input + x.output)}</b> tokens <span class="muted">（输出 ${tk(x.output)} · ${x.requests} 次）</span></span>`; })}
    </div>`;
}

export function usageHtml() {   // 协作室页「办公室用量与速度」那块：抵用金、按 agent / 机器 / 模型 / key、各 agent 速度
  const r = S.res;
  if (!r) return empty("读取中…");
  if (!r.ok) return empty(r.error);
  const x = r.periods[S.per], rows = x[S.tab] || [];
  const sw = (obj, cur, attr) => Object.entries(obj).map(([k, n]) => html`<button type="button" class="btn ${k === cur ? "primary" : ""}" ${raw(attr)}="${k}">${n}</button>`);
  const top = Math.max(1, ...rows.map((y) => y.input + y.output));
  const bg = r.budget?.keys ? Object.entries(r.budget.keys) : [];
  const day = (t) => (t ? new Date(t * 1000).toLocaleDateString("zh-CN") : "—");
  const digestLine = (d) => (!d ? "" : html`<p class="small">月底消化（${d.key || "—"} · ${d.model}）：${d.running ? `在跑：${d.step}` : d.due ? "到时候了，半小时内开跑"
    : `${day(d.runs_from)} 起、还剩 ≥ $${d.min_left_usd} 时，自动审查一遍公开仓`}${d.this_cycle ? html` · 本周期审了 ${(d.this_cycle.done || []).length} 个仓、估 $${d.this_cycle.spent_est}${d.this_cycle.stopped ? "（" + d.this_cycle.stopped + "）" : ""}${d.this_cycle.error ? html` · <span class="warn">${d.this_cycle.error}</span>` : ""}` : ""}</p>`);
  const days = (t) => Math.max(0, Math.ceil((t * 1000 - Date.now()) / 86400000));
  const budget = bg.length ? html`<details class="rm-more" open><summary>API 抵用金</summary>
    ${tbl(`<th>key</th><th>用途</th><th class="r">本周期已用</th><th class="r">剩余</th><th>到期</th><th class="r">调用</th><th></th>`, bg.map(([k, v]) => {
      const left = days(v.cycle_end), pct = Math.min(100, (v.spent_usd / Math.max(1, v.cap_usd)) * 100), idle = left <= 5 && v.left_usd > v.cap_usd * 0.3;
      return html`<tr><td class="mono">${k}</td><td class="small">${v.use}<div class="muted">${(v.groups || []).join(" · ")}</div></td>
        <td class="r">$${v.spent_usd.toFixed(2)} / $${v.cap_usd}</td><td class="r"><b>$${v.left_usd.toFixed(2)}</b></td>
        <td class="small ${idle ? "warn" : ""}">${left} 天后${v.renew_day ? "" : "（续费日没填，按每月 1 号）"}${idle ? " · 剩得多，月底消化会用掉" : ""}</td>
        <td class="r">${v.calls}</td><td><div class="meter ${pct >= 95 ? "crit" : ""}"><i style="width:${pct.toFixed(1)}%"></i></div></td></tr>`;
    }))}<p class="small muted">${r.budget.note || ""} · 到上限就停</p>${digestLine(r.digest)}</details>` : "";
  const speeds = r.speeds || [];
  return html`${budget}<div class="filters">${sw(PER, S.per, "data-ug-per")}<span class="muted">·</span>${sw(TAB, S.tab, "data-ug-tab")}</div>
    <p class="small">${PER[S.per]}：<b>${tk(x.input + x.output)}</b> tokens（输入 ${tk(x.input)} · 输出 ${tk(x.output)}）· ${x.requests} 次请求</p>
    ${rows.length ? tbl(html`<th>${TAB[S.tab].slice(1)}</th><th class="r">tokens</th><th class="r">输出</th><th class="r">次数</th><th></th>`, rows.map((y) => html`<tr><td>${y.name}</td>
      <td class="r">${tk(y.input + y.output)}</td><td class="r">${tk(y.output)}</td><td class="r">${y.requests}</td>
      <td><div class="meter"><i style="width:${(((y.input + y.output) / top) * 100).toFixed(1)}%"></i></div></td></tr>`)) : empty("这段时间没有用量。")}
    <details class="rm-more" open><summary>各 agent 速度（近 7 天，tok/s）</summary>${speeds.length ? tbl(`<th>机器 · agent</th><th>模型</th><th class="r">tok/s</th><th class="r">首字</th><th class="r">次数</th>`,
      speeds.map((s) => html`<tr><td><span class="host-chip">${s.machine}</span> ${s.agent}</td><td>${s.model}</td><td class="r"><b>${s.tps ?? "—"}</b></td>
        <td class="r">${s.ttft != null ? s.ttft + "s" : "—"}</td><td class="r">${s.requests}</td></tr>`)) : empty("还没有速度数据。")}</details>
    <p class="small muted">${r.note || ""} 更新：${Object.entries(r.updated || {}).map(([k, t]) => `${k} ${ago(t)}`).join(" · ")}</p>`;
}

export function usagePick(target) {   // 点了切换按钮：记下、回 true（调用方重画）
  const b = target?.closest?.("[data-ug-per],[data-ug-tab]");
  if (!b) return false;
  if (b.dataset.ugPer) S.per = b.dataset.ugPer;
  if (b.dataset.ugTab) S.tab = b.dataset.ugTab;
  return true;
}
