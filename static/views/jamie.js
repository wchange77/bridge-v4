import { html } from "../core/dom.js";
import { ago } from "../core/text.js";
import { empty, part, pill } from "../core/ui.js";

const PROJECT = "example-project";
const EVENT_LABELS = { handback: "交回", "mail-in": "来信", "mail-out": "回信" };
const DATE = new Intl.DateTimeFormat("zh-CN", { month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
function when(iso) {
  const at = Date.parse(iso);
  return Number.isFinite(at) ? html`<time datetime="${iso}" title="${iso}">${DATE.format(at)}</time>` : "";
}

function list(rows, message) {
  return rows.length ? html`<ul class="jamie-list" role="list">${rows}</ul>` : empty(message);
}

function shareStatus(d, share, repo) {
  const last = share?.collected_at;
  const stale = last && Date.now() / 1000 - last > 30 * 60;
  const errors = [...(share?.errors || []), ...(repo?.errors || []), d.errors?.["ubuntu（共享仓）"]].filter(Boolean);
  return part("取件状态", "", html`<div class="card">
    <div class="jamie-line"><b>上次取件 ${last ? ago(last) : "暂无记录"}</b>
      ${errors.length ? pill("crit", `有 ${errors.length} 条错误`) : last && repo ? pill("ok", "无错误") : ""}
      ${stale ? pill("warn", "取件已过期") : ""}
    </div>
    ${last && !repo ? html`<div class="small muted">暂无 ${PROJECT} 取件结果</div>` : ""}
    ${errors.map((error) => html`<div class="small">${error}</div>`)}
  </div>`);
}

function handbacks(branches) {
  const rows = branches.filter((b) => !b.name.endsWith("/mail")).sort((a, b) =>
    Number(Boolean(a.merged?.length)) - Number(Boolean(b.merged?.length)) || Date.parse(b.date) - Date.parse(a.date));
  return part("交回分支", "", list(rows.map((b) => html`<li>
    <div class="jamie-line"><b>${b.subject || b.name}</b>${b.merged?.length ? pill("ok", "已合并") : pill("warn", "未合并")}</div>
    <div class="jamie-line small muted"><code class="mono">${b.name}</code>${when(b.date)}</div>
    ${b.notes?.length ? html`<div class="small muted">交回说明 <code class="mono">${b.notes.join(" · ")}</code></div>` : ""}
    ${b.merged?.length ? html`<div class="small muted">已合进 <code class="mono">${b.merged.join("、")}</code></div>` : ""}
  </li>`), "暂无交回分支"));
}

function mailbox(title, messages) {
  const fileName = (path) => path.slice(path.lastIndexOf("/") + 1);
  const rows = messages.slice().sort((a, b) => fileName(b.path).localeCompare(fileName(a.path)));
  return part(title, "", list(rows.map((m) => html`<li><code class="mono">${m.path}</code></li>`), `暂无${title}`));
}

function pendingCards() {
  const cards = globalThis.BridgeShell?.cards();
  if (!cards?.ok) return empty("暂未读到审批卡");
  const rows = cards.open.filter((c) => c.ref?.startsWith("example-jamie"));
  return list(rows.map((c) => html`<li><b>${c.title}</b>
    ${c.reason ? html`<div class="small muted">${c.reason}</div>` : ""}
    ${c.rec ? html`<div class="small muted">推荐「${c.rec.label}」</div>` : ""}
  </li>`), "暂无相关待定卡");
}

function render(_ctx, d = {}) {
  const share = d.share?.ubuntu, repo = share?.repos?.[PROJECT];
  const events = (share?.events || []).filter((ev) => ev.repo === PROJECT).reverse();
  return html`${shareStatus(d, share, repo)}
    ${handbacks(repo?.branches || [])}
    <div class="grid2">${mailbox("来信", repo?.inbox || [])}${mailbox("回信", repo?.outbox || [])}</div>
    ${part("最近事件", "", list(events.map((ev) => html`<li>
      <div class="jamie-line"><b>${EVENT_LABELS[ev.kind] || ev.kind}</b><span>${ev.subject}</span></div>
      <div class="jamie-line small muted"><code class="mono">${ev.ref}</code>${when(ev.time)}</div>
    </li>`), "暂无取件事件"))}
    ${part("待你决定", "", pendingCards())}`;
}

export default { id: "jamie", load() {}, render, mount() {} };
